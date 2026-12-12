use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use rssh_test_support::{
    ChildGuard, ChildOutput, OpenSshClientTool, TempHome, probe_openssh_tools_from_environment,
    ssh::{HermeticSshServer, LoopbackEchoServer},
};

const DEADLINE: Duration = Duration::from_secs(15);

fn run(command: Command) -> ChildOutput {
    ChildGuard::spawn(command, DEADLINE)
        .unwrap()
        .wait()
        .unwrap()
}

#[track_caller]
fn success(command: Command) -> ChildOutput {
    let output = run(command);
    assert!(
        output.status.success(),
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn config(server: &HermeticSshServer, directory: &Path) -> PathBuf {
    // A Windows OpenSSH client checks the private key's ACL.
    #[cfg(windows)]
    {
        let mut acl = Command::new("icacls.exe");
        acl.arg(server.agent().identity_path())
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg(format!("{}:(R)", std::env::var("USERNAME").unwrap()));
        success(acl);
    }
    let config = directory.join("client config");
    let identity = server
        .agent()
        .identity_path()
        .to_str()
        .unwrap()
        .replace('\\', "/");
    fs::write(&config, format!(
        "Host fixture\n HostName 127.0.0.1\n Port {}\n User fixture-user\n IdentityFile \"{identity}\"\n IdentitiesOnly yes\n IdentityAgent none\n BatchMode yes\n StrictHostKeyChecking no\n",
        server.address().port(),
    )).unwrap();
    config
}

fn invocation(tool: Option<&str>, config: &Path, known_hosts: &Path, directory: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rssh"));
    if let Some(tool) = tool {
        cmd.arg(tool);
    }
    cmd.arg("--known-hosts")
        .arg(known_hosts)
        .arg("-F")
        .arg(config)
        .current_dir(directory);
    cmd
}

#[test]
fn alias_exec_and_file_transfers_use_the_verified_host_and_preserve_bytes() {
    if !probe_openssh_tools_from_environment(&[OpenSshClientTool::Scp, OpenSshClientTool::Sftp])
        .unwrap()
    {
        return;
    }
    let remote_line = r#"if exist "%SystemRoot%" (echo rssh-win) & exit /b 23"#;
    let server = HermeticSshServer::builder()
        .command(
            "'check' 'two words' 'can'\"'\"'t'",
            rssh_test_support::ssh::CommandResponse::status(b"ok", b"diagnostic", 23),
        )
        .command(
            remote_line,
            rssh_test_support::ssh::CommandResponse::status(b"rssh-win\r\n", [], 23),
        )
        .start(DEADLINE)
        .unwrap();
    let home = TempHome::new().unwrap();
    let root = home.path();
    let config = config(&server, root);
    let hosts = root.join("known hosts 100% ${LITERAL}");
    fs::copy(server.known_hosts_path(), &hosts).unwrap();
    let cmd = |tool| invocation(tool, &config, &hosts, root);
    let mut exec = cmd(None);
    exec.args(["fixture", "check", "two words", "can't"]);
    let output = run(exec);
    assert_eq!(
        output.status.code(),
        Some(23),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"ok");
    assert_eq!(output.stderr, b"diagnostic");

    let mut script = cmd(Some("ssh"));
    script.args(["--command-line", remote_line, "fixture"]);
    let output = run(script);
    assert_eq!(
        output.status.code(),
        Some(23),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"rssh-win\r\n");

    let payload = (0..=255).cycle().take(180_000).collect::<Vec<u8>>();
    fs::create_dir(root.join("source dir")).unwrap();
    fs::write(root.join("source dir/payload.bin"), &payload).unwrap();
    let mut put = cmd(Some("scp"));
    put.args(["-r", "source dir", "fixture:uploaded"]);
    success(put);
    assert_eq!(
        fs::read(server.sftp().path().join("uploaded/payload.bin")).unwrap(),
        payload
    );

    let mut get = cmd(Some("scp"));
    get.args(["fixture:uploaded/payload.bin", "from scp.bin"]);
    success(get);
    assert_eq!(fs::read(root.join("from scp.bin")).unwrap(), payload);

    let mut legacy = cmd(Some("scp"));
    legacy.args(["-O", "from scp.bin", "fixture:legacy.bin"]);
    success(legacy);
    assert_eq!(
        fs::read(server.sftp().path().join("legacy.bin")).unwrap(),
        payload
    );

    fs::write(
        root.join("batch"),
        "put \"from scp.bin\" back.bin\nget back.bin \"from sftp.bin\"\n",
    )
    .unwrap();
    let mut batch = cmd(Some("sftp"));
    batch.args(["-b", "batch", "fixture"]);
    success(batch);
    assert_eq!(fs::read(root.join("from sftp.bin")).unwrap(), payload);

    // Even a permissive config must not override the explicit known-hosts file.
    fs::write(&hosts, "").unwrap();
    let mut denied = cmd(Some("scp"));
    denied.args(["from scp.bin", "fixture:denied.bin"]);
    assert!(!run(denied).status.success());
    assert!(!server.sftp().path().join("denied.bin").exists());
    assert!(fs::read(hosts).unwrap().is_empty());
    server.stop(DEADLINE).unwrap();
}

fn connect(address: SocketAddr) -> TcpStream {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_millis(200)) {
            Ok(stream) => {
                stream.set_read_timeout(Some(DEADLINE)).unwrap();
                stream.set_write_timeout(Some(DEADLINE)).unwrap();
                return stream;
            }
            Err(e) => {
                assert!(Instant::now() < deadline, "listener {address}: {e}");
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn echo(mut stream: TcpStream) {
    stream.write_all(b"forwarded").unwrap();
    let mut data = [0; 9];
    stream.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"forwarded");
}

#[test]
fn a_forward_only_session_bridges_local_remote_and_socks_connections() {
    if !probe_openssh_tools_from_environment(&[]).unwrap() {
        return;
    }
    let server = HermeticSshServer::start(DEADLINE).unwrap();
    let target = LoopbackEchoServer::start(DEADLINE).unwrap();
    let home = TempHome::new().unwrap();
    let config = config(&server, home.path());
    let listeners = [0; 3].map(|_| TcpListener::bind(("127.0.0.1", 0)).unwrap());
    let [local, remote, socks] = listeners.each_ref().map(|l| l.local_addr().unwrap());
    let mut command = invocation(None, &config, server.known_hosts_path(), home.path());
    command
        .arg("-L")
        .arg(format!("{local}:{}", target.address()))
        .arg("-R")
        .arg(format!("{remote}:{}", target.address()))
        .arg("-D")
        .arg(socks.to_string())
        .args(["-N", "fixture"]);
    drop(listeners);
    let session = ChildGuard::spawn(command, DEADLINE * 2).unwrap();
    echo(connect(local));
    echo(connect(remote));
    let mut client = connect(socks);
    client.write_all(&[5, 1, 0]).unwrap();
    let mut method = [0; 2];
    client.read_exact(&mut method).unwrap();
    assert_eq!(method, [5, 0]);
    let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
    request.extend(target.address().port().to_be_bytes());
    client.write_all(&request).unwrap();
    let mut reply = [0; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(&reply[..4], &[5, 0, 0, 1]);
    echo(client);
    server.stop(DEADLINE).unwrap();
    session.wait().unwrap();
    target.stop(DEADLINE).unwrap();
}
