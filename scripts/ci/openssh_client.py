"""Exercise a release client against a disposable POSIX OpenSSH endpoint."""

import argparse
import base64
import contextlib
import hashlib
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time


LOOPBACK = "127.0.0.1"
COMMAND_TIMEOUT = 25
FORWARD_TIMEOUT = 12
PAYLOAD = bytes(range(256)) * 4096


class Client:
    def __init__(self, binary, directory, host, port, user, identity, host_key):
        self.binary = binary
        self.directory = directory
        self.destination = f"{user}@{host}"
        self.port = str(port)
        self.identity = identity
        self.endpoint = host.lower() if port == 22 else f"[{host.lower()}]:{port}"
        self.config = directory / "client config"
        self.config.write_bytes(
            b"BatchMode yes\nConnectTimeout 8\nIdentityAgent none\n"
            b"HostKeyAlgorithms ssh-ed25519\nLogLevel INFO\n"
        )
        self.pins = directory / "known hosts"
        self.pins.write_bytes(self.pin(host_key))
        blob = base64.b64decode(host_key[1], validate=True)
        digest = base64.b64encode(hashlib.sha256(blob).digest()).rstrip(b"=")
        self.fingerprint = b"SHA256:" + digest

    def pin(self, host_key):
        return b" ".join((self.endpoint.encode("ascii"), *host_key)) + b"\n"

    def command(self, tool, flags=(), operands=(), *, pins=None, password=False):
        args = [self.binary]
        if tool != "native":
            args.extend((tool, "-F", self.config))
        args.extend(("--known-hosts", pins if pins is not None else self.pins))
        args.extend(("-P" if tool in ("scp", "sftp") else "-p", self.port))
        args.extend(("--password",) if password else ("-i", self.identity))
        args.extend(flags)
        if tool != "scp":
            args.append(self.destination)
        args.extend(operands)
        return args

    @contextlib.contextmanager
    def process(self, command, **stdio):
        env = dict(os.environ, LC_ALL="C")
        with subprocess.Popen(command, cwd=self.directory, env=env, **stdio) as child:
            try:
                yield child
            finally:
                if child.poll() is None:
                    try:
                        if os.name == "nt":
                            # rssh waits for its OpenSSH child on Windows.
                            stopped = subprocess.run(
                                ["taskkill.exe", "/PID", str(child.pid), "/T", "/F"],
                                capture_output=True, timeout=5,
                            )
                            require(stopped.returncode == 0 or child.poll() is not None,
                                    f"Could not stop SSH process tree {child.pid}: {stopped.stderr!r}")
                        else:
                            child.terminate()
                        child.wait(timeout=5)
                    finally:
                        if child.poll() is None:
                            child.kill()
                            child.wait(timeout=5)

    def run(self, label, tool, *, data=b"", expect=0, **options):
        command = self.command(tool, **options)
        with self.process(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as child:
            try:
                stdout, stderr = child.communicate(data, timeout=COMMAND_TIMEOUT)
            except subprocess.TimeoutExpired as error:
                raise AssertionError(f"{label} exceeded {COMMAND_TIMEOUT} seconds") from error
            require(child.returncode == expect,
                    f"{label} exited {child.returncode}, expected {expect}; stderr={stderr!r}")
            return stdout, stderr


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def public_key(path):
    fields = path.read_bytes().split()
    require(len(fields) >= 2 and fields[0] == b"ssh-ed25519",
            "Supply the verified Ed25519 host public key as an OpenSSH .pub file")
    return tuple(fields[:2])


def check_shell(client):
    pipeline = "test ! -t 0 && test ! -t 1 && test ! -t 2 || exit 88; cat; printf diagnostic >&2; exit 39"
    for mode, flags in (("automatic", ()), ("-T", ("-T",))):
        stdout, stderr = client.run(f"{mode} binary pipeline", "native", flags=flags,
                                    data=PAYLOAD, expect=39, operands=("sh", "-c", pipeline))
        require(stdout == PAYLOAD and stderr == b"diagnostic", f"{mode} pipeline changed output")
    print("PASS no local TTY, automatic and -T kept binary pipes and exit 39", flush=True)

    line = "printf '%s' \"two words\" && printf '%s' '|done'; exit 31"
    for tool in ("native", "ssh"):
        stdout, stderr = client.run(f"{tool} verbatim command line", tool,
                                    flags=("--command-line", line), expect=31)
        require(stdout == b"two words|done" and not stderr,
                f"{tool} changed remote shell syntax: {stdout!r} {stderr!r}")
    print("PASS native and delegated command line preserved shell syntax and exit 31", flush=True)

    piped_shell = b"test ! -t 0 && test ! -t 1 || exit 88\nprintf 'rssh-piped-shell\\n'; exit 29\n"
    stdout, _ = client.run("automatic shell with pipes", "native", data=piped_shell, expect=29)
    require(stdout == b"rssh-piped-shell\n", f"Automatic shell returned {stdout[-500:]!r}")
    print("PASS automatic shell with redirected local input and output stayed in pipe mode (exit 29)",
          flush=True)
    # Start a fresh line after any terminal control sequences from the login shell.
    script = b"if test -t 0 && test -t 1; then printf '\\nrssh-shell-ok\\n'; exit 23; fi; exit 88\n"
    for tool in ("native", "ssh"):
        stdout, _ = client.run(f"{tool} PTY shell", tool, flags=("-t",), data=script, expect=23)
        require(b"rssh-shell-ok" in stdout.splitlines(),
                f"{tool} shell did not emit the PTY marker; output ends with {stdout[-500:]!r}")
    print("PASS native and delegated forced PTY shells with redirected local input and output", flush=True)


def check_host_keys(client):
    wrong_key = client.directory / "wrong key"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", wrong_key],
                   check=True, timeout=COMMAND_TIMEOUT)
    changed_pin = client.pin(public_key(wrong_key.with_suffix(".pub")))
    for status, contents, delegated_marker in (
        ("Unknown", b"", b"no ed25519 host key is known"),
        ("Changed", changed_pin, b"remote host identification has changed"),
    ):
        pins = client.directory / f"{status.lower()} hosts"
        pins.write_bytes(contents)
        for tool in ("native", "ssh"):
            label = f"{tool} {status.lower()} host key"
            stdout, stderr = client.run(
                label, tool, flags=("-T",), operands=("printf", "must-not-run"),
                pins=pins, password=(tool == "native"), expect=255,
            )
            require(not stdout and pins.read_bytes() == contents,
                    f"{label} ran a command or changed the pins")
            if tool == "native":
                require(f"{status} host key".encode() in stderr and client.fingerprint in stderr
                        and b"Password for " not in stderr, f"{label} returned {stderr!r}")
            else:
                require(delegated_marker in stderr.lower(), f"{label} returned {stderr!r}")
    print(f"PASS unknown and changed host key rejection, fingerprint {client.fingerprint.decode()}",
          flush=True)


def check_transfers(client):
    created, _ = client.run("create remote scratch directory", "native", flags=("-T",),
                            operands=("mktemp", "-d", "/tmp/rssh-acceptance.XXXXXXXXXX"))
    remote = created.strip().decode("ascii")
    require(re.fullmatch(r"/tmp/rssh-acceptance\.[A-Za-z0-9]{10}", remote),
            f"Unexpected fixture directory {remote!r}")
    transfer_failed = False
    try:
        remote_files = f"{remote}/remote files"
        client.run("mkdir", "native", flags=("-T",), operands=("mkdir", remote_files))
        source = "test payload.bin"
        (client.directory / source).write_bytes(PAYLOAD)
        scp_file = f"{client.destination}:{remote_files}/scp.bin"
        client.run("SCP upload", "scp", operands=(source, scp_file))
        client.run("SCP download", "scp", operands=(scp_file, "scp copy.bin"))
        batch = (f'get "{remote_files}/scp.bin" "from server.bin"\n'
                 f'put "from server.bin" "{remote_files}/sftp.bin"\n'
                 f'get "{remote_files}/sftp.bin" "sftp copy.bin"\n').encode("ascii")
        client.run("SFTP download, upload and readback", "sftp", flags=("-b", "-"), data=batch)
        for name in ("scp copy.bin", "from server.bin", "sftp copy.bin"):
            require((client.directory / name).read_bytes() == PAYLOAD, f"Transfer changed {name}")
    except BaseException:
        transfer_failed = True
        raise
    finally:
        try:
            client.run("remove remote scratch directory", "native", flags=("-T",),
                       operands=("rm", "-rf", "--", remote))
        except Exception as error:
            if not transfer_failed:
                raise
            print(f"FAIL cleanup also failed for {remote} ({error})", file=sys.stderr, flush=True)
    print(f"PASS SCP and SFTP upload/download, SHA256 {hashlib.sha256(PAYLOAD).hexdigest()}", flush=True)


@contextlib.contextmanager
def tunnel(client, name, *forward):
    log = client.directory / f"{name}.log"
    command = client.command("ssh", flags=("-T", "-N", *forward))
    with log.open("wb") as stderr, client.process(command, stdin=subprocess.DEVNULL,
                                                  stdout=subprocess.DEVNULL, stderr=stderr) as ssh:
        try:
            yield ssh, log
        except (AssertionError, OSError) as error:
            raise AssertionError(f"{name} tunnel failed ({error}); OpenSSH stderr={log.read_bytes()!r}") from error


def wait_for_forward(ssh, ready):
    deadline = time.monotonic() + FORWARD_TIMEOUT
    while ssh.poll() is None and time.monotonic() < deadline:
        value = ready()
        if value is not None:
            return value
        time.sleep(0.05)
    raise AssertionError(f"Listener not ready after up to {FORWARD_TIMEOUT} seconds; exit {ssh.poll()}")


def allocated_port(log):
    match = re.search(rb"Allocated port (\d+) for remote forward", log.read_bytes())
    return int(match[1]) if match else None


def connect(port):
    try:
        return socket.create_connection((LOOPBACK, port), timeout=0.25)
    except (ConnectionRefusedError, TimeoutError):
        return None


def exact(stream, count):
    received = bytearray()
    while len(received) < count:
        chunk = stream.recv(count - len(received))
        require(chunk, "Forwarded stream closed early")
        received.extend(chunk)
    return bytes(received)


def exchange(stream, target):
    payload = secrets.token_bytes(256)
    stream.settimeout(FORWARD_TIMEOUT)
    stream.sendall(payload)
    peer, _ = target.accept()
    with peer:
        peer.settimeout(FORWARD_TIMEOUT)
        require(exact(peer, len(payload)) == payload, "Forwarding changed the request")
        peer.sendall(payload[::-1])
        require(exact(stream, len(payload)) == payload[::-1], "Forwarding changed the reply")


def check_forwards(client):
    with socket.create_server((LOOPBACK, 0)) as target:
        target.settimeout(FORWARD_TIMEOUT)
        target_address = f"{LOOPBACK}:{target.getsockname()[1]}"
        with tunnel(client, "remote", "-R", f"{LOOPBACK}:0:{target_address}") as (reverse, log):
            remote_port = wait_for_forward(reverse, lambda: allocated_port(log))
            with socket.create_server((LOOPBACK, 0)) as local, socket.create_server((LOOPBACK, 0)) as socks:
                local_port, socks_port = local.getsockname()[1], socks.getsockname()[1]
            remote_address = f"{LOOPBACK}:{remote_port}"
            with tunnel(client, "local and SOCKS", "-L", f"{LOOPBACK}:{local_port}:{remote_address}",
                        "-D", f"{LOOPBACK}:{socks_port}") as (forward, _):
                # Both paths reach the caller's target via the server-side -R listener.
                with wait_for_forward(forward, lambda: connect(local_port)) as stream:
                    exchange(stream, target)
                with wait_for_forward(forward, lambda: connect(socks_port)) as stream:
                    stream.settimeout(FORWARD_TIMEOUT)
                    stream.sendall(b"\x05\x01\x00")
                    require(exact(stream, 2) == b"\x05\x00", "SOCKS5 negotiation failed")
                    stream.sendall(b"\x05\x01\x00\x01" + socket.inet_aton(LOOPBACK)
                                   + remote_port.to_bytes(2, "big"))
                    reply = exact(stream, 10)
                    require(reply[:4] == b"\x05\x00\x00\x01", f"SOCKS5 connect returned {reply!r}")
                    exchange(stream, target)
    print("PASS local (-L) and SOCKS5 (-D) through remote (-R) loopback, bytes in both directions",
          flush=True)


def run_checks(binary, host, port, user, identity, host_key):
    for tool in ("ssh", "scp", "sftp", "ssh-keygen"):
        require(shutil.which(tool), f"Required OpenSSH tool {tool} was not found on PATH")
    version = subprocess.run(["ssh", "-V"], capture_output=True, check=True, timeout=COMMAND_TIMEOUT)
    banner = (version.stdout + version.stderr).decode(errors="replace").strip()
    require("openssh" in banner.lower(), f"The ssh version banner did not identify OpenSSH ({banner})")
    print(f"{platform.platform()} | {banner}", flush=True)
    print(f"rssh SHA256 {hashlib.sha256(binary.read_bytes()).hexdigest()}", flush=True)
    with tempfile.TemporaryDirectory(prefix="rssh client ") as temp:
        client = Client(binary, Path(temp), host, port, user, identity, public_key(host_key))
        check_shell(client)
        check_host_keys(client)
        check_transfers(client)
        check_forwards(client)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--host", required=True, help="test server DNS name or IPv4 address")
    parser.add_argument("--port", required=True, type=int)
    parser.add_argument("--user", required=True, help="disposable POSIX account")
    parser.add_argument("--identity", required=True, type=Path, help="disposable client private key")
    parser.add_argument("--host-key", required=True, type=Path, help="verified Ed25519 host public key")
    args = parser.parse_args()
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", args.host) or not 1 <= args.port <= 65535:
        parser.error("Supply a DNS name or IPv4 address and a port from 1 through 65535")
    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9._-]*", args.user):
        parser.error("Supply a POSIX account name")
    try:
        run_checks(args.binary.resolve(strict=True), args.host, args.port, args.user,
                   args.identity.resolve(strict=True), args.host_key.resolve(strict=True))
    except (AssertionError, OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"FAIL {error}\n")


if __name__ == "__main__":
    main()
