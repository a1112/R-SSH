use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use lexopt::Arg::{Long, Short, Value};
use rssh_ssh::{SshAuthMethod, SshSessionStartup};

pub const HELP: &str = "\
rssh [OPTIONS] [USER@]HOST [COMMAND [ARG ...]]
rssh ssh [OPTIONS] [USER@]HOST [COMMAND [ARG ...]]
rssh scp [OPTIONS] SOURCE ... TARGET
rssh sftp [OPTIONS] [USER@]HOST[:PATH]

  -p PORT           SSH port (scp and sftp use -P PORT)
  -i FILE           Authenticate with a private key
  --password        Prompt for a password at the terminal
  --known-hosts FILE  Verify the host against this file
  --command-line LINE  Send one command line to the remote shell as written
  -t, -T            Force or disable a remote PTY
  -F FILE           Read an OpenSSH client configuration
  -l USER           Select a login user with OpenSSH
  -L SPEC, -R SPEC  Local or remote port forwarding (repeatable)
  -D [BIND:]PORT    Dynamic SOCKS forwarding
  -N                Keep the connection open without a remote command
  -r                Copy directories recursively with scp or sftp
  -O                Use the legacy SCP protocol with scp
  -b FILE           Read sftp batch commands (use - for stdin)
  -h, --help        Show this help
  --version         Print the version

Explicit USER@HOST sessions use the native SSH client. Bare aliases, the ssh
subcommand, -F and forwarding use system OpenSSH. File transfers use scp or
sftp from PATH. Unknown or changed host keys are rejected. Command arguments
are literal POSIX argv. Use --command-line for a Windows remote shell or
to send shell syntax directly.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Ssh,
    Scp,
    Sftp,
}

impl Tool {
    pub fn program(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Scp => "scp",
            Self::Sftp => "sftp",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pty {
    #[default]
    Auto,
    Force,
    Disable,
}

#[derive(Debug, Default)]
pub struct Options {
    pub tool: Tool,
    pub system: bool,
    pub port: Option<u16>,
    pub known_hosts: Option<PathBuf>,
    pub auth: Option<SshAuthMethod>,
    pub pty: Pty,
    pub no_shell: bool,
    command_line: Option<String>,
    pub tool_args: Vec<OsString>,
    pub operands: Vec<OsString>,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter().peekable();
    let mut options = Options::default();
    match args.peek().and_then(|s| s.to_str()) {
        Some("ssh") => options.system = true,
        Some("scp") => options.tool = Tool::Scp,
        Some("sftp") => options.tool = Tool::Sftp,
        _ => {}
    }
    if options.system || options.tool != Tool::Ssh {
        args.next();
    }
    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("help") | Short('h') => {
                println!("{HELP}");
                return Ok(None);
            }
            Long("version") => {
                println!("rssh {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            Long("known-hosts") => options.known_hosts = Some(value(&mut parser)?.into()),
            Long("command-line") if options.tool == Tool::Ssh => {
                let line = value(&mut parser)?
                    .into_string()
                    .map_err(|_| "remote command must be valid UTF-8")?;
                if line.trim().is_empty() {
                    return Err("SSH remote command cannot be empty".into());
                }
                options.command_line = Some(line);
            }
            Short('p') if options.tool == Tool::Ssh => {
                options.port = Some(port(&value(&mut parser)?)?);
            }
            Short('P') if options.tool != Tool::Ssh => {
                options.port = Some(port(&value(&mut parser)?)?);
            }
            Short('i') | Long("password") => {
                if options.auth.is_some() {
                    return Err("select only one authentication method".into());
                }
                options.auth = Some(if matches!(arg, Short('i')) {
                    SshAuthMethod::private_key(value(&mut parser)?, None::<String>)
                        .map_err(|e| e.to_string())?
                } else {
                    SshAuthMethod::PasswordPrompt
                });
            }
            Short('t') if options.tool == Tool::Ssh => options.pty = Pty::Force,
            Short('T') if options.tool == Tool::Ssh => options.pty = Pty::Disable,
            Short('N') if options.tool == Tool::Ssh => {
                options.system = true;
                options.no_shell = true;
            }
            Short(flag)
                if flag == 'F'
                    || (options.tool == Tool::Ssh && matches!(flag, 'L' | 'R' | 'D' | 'l'))
                    || (options.tool == Tool::Sftp && flag == 'b') =>
            {
                options.system = true;
                options
                    .tool_args
                    .extend([format!("-{flag}").into(), value(&mut parser)?]);
            }
            Short(flag @ ('r' | 'p')) if options.tool != Tool::Ssh => {
                options.tool_args.push(format!("-{flag}").into());
            }
            Short('O') if options.tool == Tool::Scp => options.tool_args.push("-O".into()),
            Value(first) => {
                options.operands.push(first);
                options
                    .operands
                    .extend(parser.raw_args().map_err(|e| e.to_string())?);
                break;
            }
            other => return Err(other.unexpected().to_string()),
        }
    }
    options.validate()?;
    Ok(Some(options))
}

fn value(parser: &mut lexopt::Parser) -> Result<OsString, String> {
    let value = parser.value().map_err(|e| e.to_string())?;
    if value.is_empty() {
        return Err("option value cannot be empty".into());
    }
    Ok(value)
}

fn port(value: &OsStr) -> Result<u16, String> {
    value
        .to_str()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| "port must be between 1 and 65535".into())
}

impl Options {
    fn validate(&mut self) -> Result<(), String> {
        match self.tool {
            Tool::Ssh => {
                let destination = self.destination()?;
                if destination.is_empty()
                    || destination.starts_with('-')
                    || destination.chars().any(char::is_control)
                {
                    return Err("invalid SSH destination".into());
                }
                if let Some((user, host)) = destination.rsplit_once('@') {
                    if user.is_empty() || host.is_empty() {
                        return Err("empty user or host".into());
                    }
                } else {
                    self.system = true;
                }
                if self.no_shell && (self.operands.len() > 1 || self.command_line.is_some()) {
                    return Err("-N cannot be combined with a remote command".into());
                }
                if self.operands.len() > 1 && self.command_line.is_some() {
                    return Err(
                        "--command-line cannot be combined with positional command arguments"
                            .into(),
                    );
                }
            }
            Tool::Scp if self.operands.len() < 2 => {
                return Err("scp requires source and target paths".into());
            }
            Tool::Sftp if self.operands.len() != 1 => {
                return Err("sftp requires one destination".into());
            }
            _ => {}
        }
        Ok(())
    }

    pub fn destination(&self) -> Result<&str, String> {
        self.operands
            .first()
            .ok_or("missing destination (see rssh --help)")?
            .to_str()
            .ok_or_else(|| "SSH destination must be valid UTF-8".into())
    }

    pub fn startup(&self) -> Result<SshSessionStartup, String> {
        if self.no_shell {
            return Ok(SshSessionStartup::NoShell);
        }
        if let Some(line) = &self.command_line {
            return SshSessionStartup::command_line(line.clone()).map_err(|e| e.to_string());
        }
        if self.operands.len() == 1 {
            return Ok(SshSessionStartup::Shell);
        }
        SshSessionStartup::command(self.remote_command()?).map_err(|e| e.to_string())
    }

    fn remote_command(&self) -> Result<Vec<String>, String> {
        self.operands
            .iter()
            .skip(1)
            .map(|s| {
                s.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "remote command must be valid UTF-8".into())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(OsString::from))?.ok_or_else(|| "no operation".into())
    }

    #[test]
    fn rejects_invalid_or_ambiguous_requests() {
        for args in [
            &["-p", "0", "u@h"][..],
            &["-p", "65536", "u@h"],
            &["--password", "-i", "key", "u@h"],
            &["-o", "StrictHostKeyChecking=no", "u@h"],
            &["@host"],
            &["user@"],
            &["-N", "u@h", "cmd"],
            &["-N", "--command-line", "dir", "u@h"],
            &["--command-line", "dir", "u@h", "cmd"],
            &["--command-line", " ", "u@h"],
            &["scp", "--command-line", "dir", "file", "u@h:"],
            &["scp", "-r", "file"],
            &["sftp", "host", "extra"],
        ] {
            assert!(options(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn accepts_attached_values_and_clustered_flags_before_the_destination() {
        let tunnel = options(&["-NTL127.0.0.1:8000:localhost:80", "-p2222", "staging"]).unwrap();
        assert!(tunnel.no_shell && tunnel.system);
        assert_eq!(tunnel.pty, Pty::Disable);
        assert_eq!(tunnel.port, Some(2222));
        assert_eq!(tunnel.tool_args, ["-L", "127.0.0.1:8000:localhost:80"]);
        let literal = options(&["--known-hosts=hosts", "--", "u@h", "--", "-NT"]).unwrap();
        assert_eq!(literal.remote_command().unwrap(), ["--", "-NT"]);
    }

    #[test]
    fn preserves_literal_command_arguments_and_selects_transport() {
        let direct = options(&[
            "-p", "2222", "-i", "key", "u@h", "printf", "%s", "-N", "a b",
        ])
        .unwrap();
        assert!(!direct.system);
        assert_eq!(direct.port, Some(2222));
        assert!(matches!(
            direct.auth,
            Some(SshAuthMethod::PrivateKey { .. })
        ));
        assert_eq!(
            direct.remote_command().unwrap(),
            ["printf", "%s", "-N", "a b"]
        );
        assert!(options(&["alias"]).unwrap().system);
        for args in [
            &["ssh", "u@h"][..],
            &["-L", "4000:localhost:80", "u@h"],
            &["-F", "config", "u@h"],
        ] {
            assert!(options(args).unwrap().system);
        }
    }
}
