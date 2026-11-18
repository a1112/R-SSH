use rssh_test_support::{
    ChildGuard,
    ssh::{CommandResponse, HermeticSshServer, SshEvent},
};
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
