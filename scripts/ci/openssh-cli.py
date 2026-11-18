"""Exercise the built CLI against a temporary loopback OpenSSH daemon on Unix."""

import contextlib
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time


@contextlib.contextmanager
def server(directory):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    launcher = Path(__file__).with_name("openssh-sshd.sh")
    with (directory / "daemon.log").open("w+") as log:
        daemon = subprocess.Popen(["bash", launcher, directory, str(port)], stderr=log)
        try:
            deadline = time.monotonic() + 15
            while daemon.poll() is None and time.monotonic() < deadline:
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.3) as conn:
                        if conn.makefile("rb").readline().startswith(b"SSH-"):
                            break
                except OSError:
                    time.sleep(0.05)
            else:
                log.seek(0)
                raise RuntimeError(f"sshd startup failed: {log.read()}")
            user = (directory / "user").read_text().strip()
            yield [
                "--known-hosts", directory / "known_hosts", "-p", str(port),
                "-i", directory / "client_key", f"{user}@127.0.0.1",
            ]
        finally:
            if daemon.poll() is None:
                daemon.terminate()
            daemon.wait(timeout=5)


def resize(fd, rows, columns):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))


def read_until(fd, marker):
    deadline = time.monotonic() + 10
    output = bytearray()
    while marker not in output:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise AssertionError(f"missing {marker!r}, received {output!r}")
        chunk = os.read(fd, 4096)
        if not chunk:
            raise AssertionError(f"terminal closed before {marker!r}")
        output.extend(chunk)
    return output


def check_terminal(binary, connection, terminate=False):
    master, slave = pty.openpty()
    with os.fdopen(master, "r+b", buffering=0), os.fdopen(slave, "r+b", buffering=0):
        resize(slave, 37, 91)
        original = termios.tcgetattr(slave)
        script = (
            "stty raw -echo && printf 'ready:%s\\n' \"$(stty size)\"; "
            "byte=$(dd bs=1 count=1 2>/dev/null | od -An -tu1 | tr -d '[:space:]'); "
            "i=0; while [ \"$(stty size)\" != '41 105' ] && [ $i -lt 80 ]; do "
            "sleep .05; i=$((i+1)); done; "
            "printf 'received:%d size:%s\\n' \"$byte\" \"$(stty size)\"; exit 23"
        )
        child = subprocess.Popen(
            [binary, "-t", *connection, "sh", "-c", script], stdin=slave, stdout=slave, stderr=slave,
        )
        try:
            read_until(master, b"ready:37 91")
            assert not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON)
            if terminate:
                child.terminate()
                assert child.wait(timeout=5) == -signal.SIGTERM
            else:
                resize(slave, 41, 105)
                os.write(master, b"\x03")
                read_until(master, b"received:3 size:41 105")
                assert child.wait(timeout=5) == 23
            assert termios.tcgetattr(slave) == original, "local terminal modes were not restored"
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)


def check_agent(binary, directory, connection):
    sock = directory / "agent.sock"
    env = dict(os.environ, SSH_AUTH_SOCK=str(sock))
    agent = subprocess.Popen(["ssh-agent", "-D", "-a", sock], stdout=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 5
        while not sock.exists():
            if agent.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("isolated ssh-agent did not start")
            time.sleep(0.025)
        identity = connection.index("-i")
        subprocess.run(["ssh-add", "-q", connection[identity + 1]], env=env, check=True, timeout=5)
        via_agent = connection[:identity] + connection[identity + 2:]
        result = subprocess.run([binary, *via_agent, "printf", "agent-ok"], env=env,
                                capture_output=True, check=True, timeout=10)
        assert result.stdout == b"agent-ok"
    finally:
        agent.terminate()
        agent.wait(timeout=5)


def check_encrypted_key(binary, directory, connection):
    key = directory / "encrypted_rsa"
    # This throwaway credential and key exist only in the disposable fixture.
    secret = "fixture-passphrase"
    subprocess.run(["ssh-keygen", "-q", "-t", "rsa", "-b", "2048", "-N", secret, "-f", key],
                   check=True, timeout=15)
    with (directory / "authorized_keys").open("ab") as authorized:
        authorized.write(key.with_suffix(".pub").read_bytes())
    args = connection.copy()
    args[args.index("-i") + 1] = key
    master, slave = pty.openpty()
    with os.fdopen(master, "r+b", buffering=0), os.fdopen(slave, "r+b", buffering=0):
        child = subprocess.Popen([binary, *args, "printf", "rsa-ok"], stdin=slave, stdout=slave,
                                 stderr=slave, start_new_session=True,
                                 preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
        try:
            read_until(master, b"Key passphrase for ")
            deadline = time.monotonic() + 3
            while termios.tcgetattr(slave)[3] & termios.ECHO:
                if time.monotonic() > deadline:
                    raise AssertionError("passphrase prompt did not disable echo")
                time.sleep(0.01)
            os.write(master, secret.encode() + b"\n")
            assert secret.encode() not in read_until(master, b"rsa-ok")
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)


def check_transfers(binary, directory, connection, payload):
    config = directory / "empty_config"
    config.touch()
    options = ["-F", config, *connection[:-1]]
    options[options.index("-p")] = "-P"
    destination = connection[-1]
    remote = directory / "remote files"
    remote.mkdir()
    (directory / "source.bin").write_bytes(payload)

    def transfer(tool, *arguments, batch=None):
        result = subprocess.run([binary, tool, *options, *arguments], cwd=directory,
                                input=batch, capture_output=True, timeout=20)
        assert result.returncode == 0, result.stderr

    transfer("scp", "source.bin", f"{destination}:{remote}/from-scp.bin")
    path = str(remote).replace("\\", "\\\\").replace('"', '\\"')
    batch = f'get "{path}/from-scp.bin" downloaded.bin\nput downloaded.bin "{path}/from-sftp.bin"\n'
    transfer("sftp", "-b", "-", destination, batch=batch.encode())
    transfer("scp", f"{destination}:{remote}/from-sftp.bin", "roundtrip.bin")
    assert (directory / "downloaded.bin").read_bytes() == payload
    assert (directory / "roundtrip.bin").read_bytes() == payload


def main(binary):
    with tempfile.TemporaryDirectory(prefix="rssh cli ") as temp:
        directory = Path(temp)
        with server(directory) as connection:
            payload = bytes(range(256)) * 4096
            pipeline = subprocess.run(
                [binary, *connection, "sh", "-c", "cat; printf diagnostic >&2; exit 39"],
                input=payload, capture_output=True, timeout=20, check=False,
            )
            assert pipeline.returncode == 39, pipeline.stderr
            assert pipeline.stdout == payload and pipeline.stderr == b"diagnostic"
            check_transfers(binary, directory, connection, payload)
            check_agent(binary, directory, connection)
            check_encrypted_key(binary, directory, connection)
            check_terminal(binary, connection)
            check_terminal(binary, connection, terminate=True)
    print("OpenSSH binary pipeline, SCP/SFTP transfers, agent, encrypted RSA key, PTY input, resize and terminal restoration passed")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
