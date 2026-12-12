mod openssh;
mod options;
mod terminal;

use std::{
    io::{self, IsTerminal, Read},
    path::PathBuf,
    sync::mpsc::{self, SyncSender, TrySendError},
    time::Duration,
};

use options::{Options, Pty, Tool};
use rssh_ssh::{
    HostKeyChallenge, HostKeyDecision, RusshChannelOpener, RusshHostKeyPolicy, SecretPrompt,
    SecretPromptKind, SshAuthMethod, SshConnectRequest, SshInputEvent, SshSessionConfig,
    SshSessionStartup, run_split_shell_with_stdio, ssh_input_event_channel,
};
use rssh_types::TerminalSize;

const DEFAULT_IDENTITIES: [&str; 3] = ["id_ed25519", "id_ecdsa", "id_rsa"];

fn ssh_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .map(|home| home.join(".ssh"))
}

fn read_stdin(sender: &SyncSender<SshInputEvent>) {
    let mut input = io::stdin().lock();
    let mut bytes = [0; 8192];
    loop {
        let event = match input.read(&mut bytes) {
            Ok(0) => SshInputEvent::Eof,
            Ok(n) => SshInputEvent::Data(bytes[..n].to_vec()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => SshInputEvent::Error(e.to_string()),
        };
        let done = matches!(event, SshInputEvent::Eof | SshInputEvent::Error(_));
        if sender.send(event).is_err() || done {
            break;
        }
    }
}

fn send_resizes(
    sender: &SyncSender<SshInputEvent>,
    mut previous: TerminalSize,
    stop: &mpsc::Receiver<()>,
) {
    while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(Duration::from_millis(100)) {
        if let Some(size) = terminal::size()
            && size != previous
        {
            match sender.try_send(SshInputEvent::Resize(size)) {
                Ok(()) => previous = size,
                Err(TrySendError::Disconnected(_)) => break,
                Err(TrySendError::Full(_)) => {}
            }
        }
    }
}

fn run_native(options: Options) -> Result<u8, String> {
    let startup = options.startup()?;
    let stdin_tty = io::stdin().is_terminal();
    let pty = match options.pty {
        Pty::Auto => matches!(startup, SshSessionStartup::Shell) && stdin_tty,
        Pty::Force => true,
        Pty::Disable => false,
    };
    let size = terminal::size().unwrap_or(TerminalSize::new(80, 24));
    let (user, host) = options
        .destination()?
        .rsplit_once('@')
        .ok_or("missing SSH username")?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let config = SshSessionConfig::try_new(host, options.port.unwrap_or(22), user, size)
        .map_err(|e| e.to_string())?;
    let request = SshConnectRequest::new(config, options.auth.unwrap_or(SshAuthMethod::Agent))
        .with_startup(startup);
    let ssh_directory = ssh_directory();
    let known_hosts = options
        .known_hosts
        .or_else(|| ssh_directory.as_ref().map(|path| path.join("known_hosts")))
        .ok_or("home unavailable; supply --known-hosts")?;
    let identities = ssh_directory
        .into_iter()
        .flat_map(|directory| DEFAULT_IDENTITIES.map(|name| directory.join(name)))
        .collect();
    let opener = RusshChannelOpener::default()
        .with_known_hosts_path(&known_hosts)
        .with_agent_identity_fallback(identities)
        .with_host_key_policy(RusshHostKeyPolicy::Prompt)
        .with_host_key_verifier(|challenge: HostKeyChallenge| async move {
            eprintln!(
                "rssh: {:?} host key for {}:{} ({} {}). Check the fingerprint with the server administrator.",
                challenge.status, challenge.host, challenge.port, challenge.algorithm, challenge.fingerprint
            );
            HostKeyDecision::Reject
        })
        .with_secret_provider(|prompt: SecretPrompt| async move {
            let label = match prompt.kind {
                SecretPromptKind::Password => "Password",
                SecretPromptKind::PrivateKeyPassphrase => "Key passphrase",
            };
            match rpassword::prompt_password(format!("{label} for {}: ", prompt.username)) {
                Ok(secret) => Some(secret),
                Err(error) => {
                    eprintln!("rssh: could not read the terminal prompt: {error}");
                    None
                }
            }
        });
    let term = std::env::var("TERM")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "xterm-256color".into());
    let channel = opener
        .open_channel_with_pty(request, pty.then_some(term.as_str()))
        .map_err(|e| e.to_string())?;
    let (reader, writer) = channel.into_read_writer();
    let _raw = (pty && stdin_tty)
        .then(terminal::RawMode::enter)
        .transpose()
        .map_err(|e| format!("terminal raw mode: {e}"))?;
    let (sender, receiver) = ssh_input_event_channel(32);
    let input_sender = sender.clone();
    // A remote command can exit while the console or a pipe is still open.
    // The CLI process owns this blocking reader until exit.
    std::thread::spawn(move || read_stdin(&input_sender));
    let outcome = std::thread::scope(|scope| {
        let (stop, stopped) = mpsc::channel();
        if pty && stdin_tty {
            scope.spawn(move || send_resizes(&sender, size, &stopped));
        }
        let result = run_split_shell_with_stdio(
            Box::new(reader),
            Box::new(writer),
            receiver,
            &mut io::stdout().lock(),
            Some(&mut io::stderr().lock()),
        );
        drop(stop);
        result
    })
    .map_err(|e| e.to_string())?;
    if outcome.result.exit_signal.is_some() {
        return Ok(255);
    }
    Ok(outcome
        .result
        .exit_status
        .and_then(|status| u8::try_from(status).ok())
        .unwrap_or(255))
}

fn main() -> std::process::ExitCode {
    let result = options::parse(std::env::args_os().skip(1)).and_then(|opt| match opt {
        None => Ok(0),
        Some(options) if options.system || options.tool != Tool::Ssh => openssh::run(&options),
        Some(options) => run_native(options),
    });
    match result {
        Ok(code) => std::process::ExitCode::from(code),
        Err(error) => {
            eprintln!("rssh: {error}");
            std::process::ExitCode::from(255)
        }
    }
}
