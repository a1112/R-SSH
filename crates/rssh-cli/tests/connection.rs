use rssh_test_support::{
    ChildGuard, TempHome,
    ssh::{CommandResponse, HermeticSshServer, SshEvent},
};
use std::fs;
use std::process::Command;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(10);

fn command(server: &HermeticSshServer) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rssh"));
    command
        .arg("--known-hosts")
        .arg(server.known_hosts_path())
        .arg("-p")
        .arg(server.address().port().to_string())
        .arg("-i")
        .arg(server.agent().identity_path())
        .arg("fixture-user@127.0.0.1")
        .arg("trial-status");
    command
}

#[test]
fn native_cli_returns_remote_output_and_exit_status() {
    let server = HermeticSshServer::builder()
        .command(
            "'trial-status'",
            CommandResponse::status(b"ssh-only-trial\0\r\n", vec![0xff; 17_000], 42),
        )
        .start(DEADLINE)
        .unwrap();
    let output = ChildGuard::spawn(command(&server), DEADLINE)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"ssh-only-trial\0\r\n");
    assert_eq!(output.stderr, vec![0xff; 17_000]);
    assert!(
        !server
            .events()
            .iter()
            .any(|e| matches!(e, SshEvent::Pty { .. }))
    );
    server.stop(DEADLINE).unwrap();
}

#[test]
fn native_cli_uses_a_default_key_when_the_agent_is_unavailable() {
    let server = HermeticSshServer::builder()
        .command(
            "'trial-status'",
            CommandResponse::status(b"default-key", [], 0),
        )
        .start(DEADLINE)
        .unwrap();
    let home = TempHome::new().unwrap();
    let ssh = home.path().join(".ssh");
    fs::create_dir(&ssh).unwrap();
    fs::copy(server.known_hosts_path(), ssh.join("known_hosts")).unwrap();
    fs::copy(server.agent().identity_path(), ssh.join("id_ed25519")).unwrap();
    let connect = |explicit_key: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rssh"));
        home.apply_to(&mut command);
        command
            .env("SSH_AUTH_SOCK", home.path().join("no-agent"))
            .arg("-p")
            .arg(server.address().port().to_string());
        if explicit_key {
            command.arg("-i").arg(ssh.join("missing"));
        }
        command.args(["fixture-user@127.0.0.1", "trial-status"]);
        ChildGuard::spawn(command, DEADLINE)
            .unwrap()
            .wait()
            .unwrap()
    };
    let explicit = connect(true);
    assert_eq!(explicit.status.code(), Some(255));
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("private-key inspection failed"));
    assert!(
        !server
            .events()
            .iter()
            .any(|e| matches!(e, SshEvent::PublicKeyAuth { .. }))
    );
    let automatic = connect(false);
    assert!(
        automatic.status.success(),
        "{}",
        String::from_utf8_lossy(&automatic.stderr)
    );
    assert_eq!(automatic.stdout, b"default-key");
    server.stop(DEADLINE).unwrap();
}

#[test]
fn native_cli_preserves_literal_command_arguments() {
    let server = HermeticSshServer::builder()
        .command(
            r#"'trial-status' '' 'two words' '中'"'"''"'"'文' '-N'"#,
            CommandResponse::status(b"literal argv", [], 23),
        )
        .start(DEADLINE)
        .unwrap();
    let mut client = command(&server);
    client.args(["", "two words", "中''文", "-N"]);
    let output = ChildGuard::spawn(client, DEADLINE).unwrap().wait().unwrap();
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    assert_eq!(output.stdout, b"literal argv");
    assert!(output.stderr.is_empty());
    server.stop(DEADLINE).unwrap();
}

#[test]
fn native_cli_sends_a_verbatim_command_line_and_returns_the_exit_code() {
    let remote = r#"if exist "%SystemRoot%" (echo rssh-win) & exit /b 23"#;
    let server = HermeticSshServer::builder()
        .command(remote, CommandResponse::status(b"rssh-win\r\n", [], 23))
        .start(DEADLINE)
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rssh"));
    command
        .arg("--known-hosts")
        .arg(server.known_hosts_path())
        .arg("-p")
        .arg(server.address().port().to_string())
        .arg("-i")
        .arg(server.agent().identity_path())
        .args(["--command-line", remote, "fixture-user@127.0.0.1"]);
    let output = ChildGuard::spawn(command, DEADLINE)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(output.status.code(), Some(23));
    assert_eq!(output.stdout, b"rssh-win\r\n");
    server.stop(DEADLINE).unwrap();
}

#[test]
fn native_cli_rejects_an_unknown_host_key() {
    let server = HermeticSshServer::start(DEADLINE).unwrap();
    std::fs::write(server.known_hosts_path(), b"").unwrap();
    let output = ChildGuard::spawn(command(&server), DEADLINE)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(output.status.code(), Some(255));
    assert!(output.stdout.is_empty());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("Unknown host key") && message.contains("SHA256:"));
    assert!(
        !server
            .events()
            .iter()
            .any(|e| matches!(e, SshEvent::PublicKeyAuth { .. }))
    );
    server.stop(DEADLINE).unwrap();
}

#[test]
fn native_cli_reports_a_refused_exec_request() {
    let server = HermeticSshServer::start(DEADLINE).unwrap();
    let output = ChildGuard::spawn(command(&server), DEADLINE)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(output.status.code(), Some(255));
    assert!(String::from_utf8_lossy(&output.stderr).contains("rejected the exec request"));
    server.stop(DEADLINE).unwrap();
}
