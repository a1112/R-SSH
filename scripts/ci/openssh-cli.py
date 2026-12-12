"""Exercise the built CLI against a temporary loopback OpenSSH daemon on Unix."""

import contextlib
import fcntl
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time

from openssh_client import run_checks


def stop_process(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)


@contextlib.contextmanager
def server(directory):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    launcher = Path(__file__).with_name("openssh-sshd.sh")
    with (directory / "daemon.log").open("w+") as log:
        daemon = subprocess.Popen(
            ["bash", launcher, directory, str(port), "--loopback-forwarding"], stderr=log,
        )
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
            yield port, user
        finally:
            stop_process(daemon)


def check_rsa_host_pin(binary, directory, port, user):
    rsa_public = directory / "host_rsa_key.pub"
    endpoint = f"[127.0.0.1]:{port} ".encode("ascii")
    pin = endpoint + rsa_public.read_bytes()
    pins = directory / "rsa known hosts"
    pins.write_bytes(pin)
    hashed_pins = directory / "rsa hashed known hosts"
    hashed_pins.write_bytes(pin)
    subprocess.run(["ssh-keygen", "-H", "-f", hashed_pins], capture_output=True, check=True, timeout=5)
    hashed_pin = hashed_pins.read_bytes()
    assert hashed_pin.startswith(b"|1|")
    config = directory / "rsa client config"
    config.write_text("BatchMode yes\nIdentityAgent none\n", encoding="ascii")
    options = ["-T", "-p", str(port)]
    command = [f"{user}@127.0.0.1", "printf", "rsa-pinned"]
    for mode, prefix, store, contents in (
        ("delegated", ["ssh", "-F", config], pins, pin),
        ("native", [], pins, pin),
        ("native with a hashed endpoint", [], hashed_pins, hashed_pin),
    ):
        result = subprocess.run(
            [binary, *prefix, *options, "--known-hosts", store, "-i", directory / "client_key", *command],
            stdin=subprocess.DEVNULL, capture_output=True, timeout=10,
        )
        assert result.returncode == 0 and result.stdout == b"rsa-pinned", (
            f"{mode} RSA pin exit {result.returncode}, stdout={result.stdout!r}, stderr={result.stderr!r}"
        )
        assert store.read_bytes() == contents
        print(f"PASS {mode} RSA pin on an Ed25519/RSA server (exit 0)", flush=True)

    wrong = directory / "unrelated_rsa_key"
    subprocess.run(["ssh-keygen", "-q", "-t", "rsa", "-b", "2048", "-N", "", "-f", wrong],
                   check=True, timeout=15)
    fingerprint = subprocess.run(["ssh-keygen", "-l", "-E", "sha256", "-f", rsa_public],
                                 capture_output=True, check=True, timeout=5).stdout.split()[1]
    for label, contents in (("wrong", endpoint + wrong.with_suffix(".pub").read_bytes()),
                            ("revoked", pin + b"@revoked " + pin)):
        pins.write_bytes(contents)
        result = subprocess.run([binary, *options, "--known-hosts", pins, "--password", *command],
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        assert result.returncode == 255 and not result.stdout, (label, result)
        assert b"Changed host key" in result.stderr and b"(ssh-rsa " + fingerprint in result.stderr, (
            label, result.stderr
        )
        assert b"Password for " not in result.stderr and pins.read_bytes() == contents
        print(f"PASS native rejected the {label} RSA pin before authentication (exit 255)", flush=True)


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


@contextlib.contextmanager
def terminal_child(command):
    master, slave = pty.openpty()
    with os.fdopen(master, "r+b", buffering=0), os.fdopen(slave, "r+b", buffering=0):
        resize(slave, 37, 91)
        original = termios.tcgetattr(slave)
        child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave)
        try:
            yield child, master, slave, original
        finally:
            stop_process(child)


def check_restored_terminal(master, slave, original):
    # The local line also clears the pending-input flag set by macOS.
    local_line = b"local-echo"
    os.write(master, local_line)
    read_until(master, local_line)
    assert not select.select([slave], [], [], 0)[0], "local input was no longer line-buffered"
    os.write(master, b"\n")
    assert select.select([slave], [], [], 2)[0], "local line was not delivered"
    assert os.read(slave, len(local_line) + 1) == local_line + b"\n"
    restored = termios.tcgetattr(slave)
    assert restored == original, (
        f"local terminal modes were not restored (before={original!r}, after={restored!r})"
    )


def check_interactive_shell(binary, connection):
    with terminal_child([binary, *connection]) as (child, master, slave, original):
        deadline = time.monotonic() + 10
        while termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON):
            assert child.poll() is None and time.monotonic() < deadline, "interactive raw mode not active"
            time.sleep(0.01)
        os.write(master, b"test -t 0 && test -t 1 && printf 'rssh-interactive-ok\\n' && exit 0; exit 88\n")
        read_until(master, b"rssh-interactive-ok\r\n")
        assert child.wait(timeout=5) == 0
        check_restored_terminal(master, slave, original)
    print("PASS interactive shell with a local TTY restored echo, line input and termios (exit 0)",
          flush=True)


def check_terminal_without_remote_pty(binary, connection):
    script = ("test ! -t 0 && test ! -t 1 || exit 88; printf 'pipe-ready\\n'; "
              "IFS= read -r line && test \"$line\" = 'fixture input' && exit 0; exit 89")
    with terminal_child([binary, "-T", *connection, "sh", "-c", script]) as (child, master, slave, original):
        read_until(master, b"pipe-ready")
        assert termios.tcgetattr(slave) == original, "-T changed the local terminal modes"
        os.write(master, b"fixture input\n")
        assert child.wait(timeout=5) == 0
        assert termios.tcgetattr(slave) == original, "-T changed the local terminal modes at exit"
    print("PASS -T with a local TTY kept canonical input and termios (exit 0)", flush=True)


def check_terminal(binary, connection, terminate=False):
    script = (
        "stty raw -echo && printf 'ready:%s\\n' \"$(stty size)\"; "
        "byte=$(dd bs=1 count=1 2>/dev/null | od -An -tu1 | tr -d '[:space:]'); "
        "i=0; while [ \"$(stty size)\" != '41 105' ] && [ $i -lt 80 ]; do "
        "sleep .05; i=$((i+1)); done; "
        "printf 'received:%d size:%s\\n' \"$byte\" \"$(stty size)\"; exit 23"
    )
    with terminal_child([binary, "-t", *connection, "sh", "-c", script]) as (child, master, slave, original):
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
        check_restored_terminal(master, slave, original)
    outcome = "SIGTERM" if terminate else "resize and Ctrl+C (exit 23)"
    print(f"PASS forced PTY restored local echo, line input and termios after {outcome}", flush=True)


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
        stop_process(agent)


def check_default_key(binary, directory, port, user):
    home = directory / "isolated home"
    ssh = home / ".ssh"
    ssh.mkdir(parents=True)
    shutil.copyfile(directory / "known_hosts", ssh / "known_hosts")
    shutil.copyfile(directory / "client_key", ssh / "id_ed25519")
    (ssh / "id_ed25519").chmod(0o600)
    env = dict(os.environ, HOME=str(home), SSH_AUTH_SOCK=str(directory / "no-agent"))
    result = subprocess.run(
        [binary, "-p", str(port), f"{user}@127.0.0.1", "printf", "default-key"],
        env=env, capture_output=True, check=True, timeout=10,
    )
    assert result.stdout == b"default-key"
    print("PASS default private key and host pin from an isolated home with no agent", flush=True)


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
            stop_process(child)


def main(binary):
    with tempfile.TemporaryDirectory(prefix="rssh cli ") as temp:
        directory = Path(temp)
        with server(directory) as (port, user):
            check_rsa_host_pin(binary, directory, port, user)
            run_checks(binary, "127.0.0.1", port, user, directory / "client_key", directory / "host_key.pub")
            connection = [
                "--known-hosts", directory / "known_hosts", "-p", str(port),
                "-i", directory / "client_key", f"{user}@127.0.0.1",
            ]
            check_agent(binary, directory, connection)
            check_default_key(binary, directory, port, user)
            check_encrypted_key(binary, directory, connection)
            check_interactive_shell(binary, connection)
            check_terminal_without_remote_pty(binary, connection)
            check_terminal(binary, connection)
            check_terminal(binary, connection, terminate=True)
    print("PASS Unix agent and encrypted RSA key")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
