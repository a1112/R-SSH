use std::{io, process::Command};

use rssh_ssh::{SshAuthMethod, SshSessionStartup, encode_posix_remote_command};

use crate::options::{Options, Pty, Tool};

pub fn run(options: &Options) -> Result<u8, String> {
    let program = options.tool.program();
    let mut command = Command::new(program);
    command.args([
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "VerifyHostKeyDNS=no",
        "-o",
        "NoHostAuthenticationForLocalhost=no",
        "-o",
        "ControlPath=none",
    ]);
    if let Some(path) = &options.known_hosts {
        // OpenSSH expands this token after parsing the config argument. Spaces,
        // quotes and percent signs in the actual path remain part of one name.
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        command.env("RSSH_KNOWN_HOSTS_FILE", path).args([
            "-o",
            "UserKnownHostsFile=${RSSH_KNOWN_HOSTS_FILE}",
            "-o",
            "GlobalKnownHostsFile=none",
            "-o",
            "KnownHostsCommand=none",
        ]);
    }
    if let Some(port) = options.port {
        command
            .arg(if options.tool == Tool::Ssh {
                "-p"
            } else {
                "-P"
            })
            .arg(port.to_string());
    }
    match &options.auth {
        Some(SshAuthMethod::PrivateKey { path, .. }) => {
            command.arg("-i").arg(path).args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "PreferredAuthentications=publickey",
            ]);
        }
        Some(SshAuthMethod::PasswordPrompt) => {
            command.args([
                "-o",
                "PreferredAuthentications=password,keyboard-interactive",
            ]);
        }
        _ => {}
    }
    command.args(&options.tool_args);
    if options.tool == Tool::Ssh {
        command.args(["-o", "ExitOnForwardFailure=yes"]);
        match options.pty {
            Pty::Force => {
                command.arg("-tt");
            }
            Pty::Disable => {
                command.arg("-T");
            }
            Pty::Auto => {}
        }
        if options.no_shell {
            command.arg("-N");
        }
        command.arg("--").arg(options.destination()?);
        match options.startup()? {
            SshSessionStartup::Command(arguments) => {
                command.arg(encode_posix_remote_command(&arguments));
            }
            SshSessionStartup::CommandLine(line) => {
                command.arg(line);
            }
            SshSessionStartup::Shell | SshSessionStartup::NoShell => {}
        }
    } else {
        command.arg("--").args(&options.operands);
    }
    execute(&mut command).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            format!(
                "could not find {program} on PATH; install the OpenSSH client for this operation"
            )
        } else {
            format!("could not run {program}: {e}")
        }
    })
}

#[cfg(unix)]
fn execute(command: &mut Command) -> io::Result<u8> {
    use std::os::unix::process::CommandExt;
    Err(command.exec())
}

#[cfg(windows)]
fn execute(command: &mut Command) -> io::Result<u8> {
    Ok(command
        .status()?
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(255))
}
