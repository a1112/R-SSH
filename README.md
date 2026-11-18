# R-SSH

R-SSH provides the `rssh` command and a Rust SSH transport library. Use it to
open a shell, run a remote command, transfer files or forward a TCP port.
The graphical terminal is maintained in [R-Term](https://github.com/a1112/R-Term).

## Build and install

Use the Rust toolchain pinned in `rust-toolchain.toml` and build from the repository root.

```sh
cargo build --release --locked
cargo install --locked --path crates/rssh-cli
rssh --help
```

The build produces `target/release/rssh` on Unix and `target/release/rssh.exe`
on Windows. Installation places the command in Cargo's bin directory.

## Connect and run commands

```sh
rssh user@server.example
rssh -p 2222 -i ~/.ssh/work_key user@server.example hostname
rssh --password user@server.example
rssh user@server.example sh -c 'cd /srv/app && pwd'
rssh user@server.example cat /srv/app/report.bin > report.bin
```

Direct `USER@HOST` sessions use the native Rust client. They authenticate with
the SSH agent by default. Select a private key with `-i` or password
authentication with `--password`. Passwords and encrypted key passphrases use a
hidden terminal prompt.

An interactive shell uses the local terminal size, forwards resize events and
passes control keys to the remote terminal. Commands and piped input use a
byte-transparent channel by default. Use `-t` to force a PTY or `-T` to disable
it. Without a PTY, stdout and stderr can be redirected independently. The CLI
returns the remote exit code. Connection errors and remote signals return 255.

Command arguments are sent as literal arguments to a POSIX remote shell,
including spaces, quotes and empty arguments. Pass shell expressions to
`sh -c` as shown above.

### Trust a server

Obtain the server's public host key from its administrator over a trusted
channel. Put the verified entry in `~/.ssh/known_hosts`, or select a file
with `--known-hosts FILE`. For example, a server on port 2222 uses the name
`[server.example]:2222` in this file. A native connection to an unknown or
changed host reports the offered SHA-256 fingerprint and exits before authentication.

## OpenSSH configuration, tunnels and transfers

Install the OpenSSH client tools (`ssh`, `scp` and `sftp`) on PATH for these
operations. On Windows these are part of the OpenSSH Client optional feature.

| Operation | Example |
| --- | --- |
| Connect to an alias from `~/.ssh/config` | `rssh staging` |
| Use OpenSSH settings for an explicit destination | `rssh ssh user@server.example` |
| Select a configuration file | `rssh -F ./ssh_config staging hostname` |
| Forward a local port to a remote service | `rssh -N -L 127.0.0.1:8080:localhost:80 staging` |
| Forward a remote port to a local service | `rssh -N -R 127.0.0.1:9000:localhost:9000 staging` |
| Open a local SOCKS proxy | `rssh -N -D 127.0.0.1:1080 staging` |
| Upload a directory | `rssh scp -r ./reports staging:incoming/` |
| Download a file on a custom SSH port | `rssh scp -P 2222 user@server.example:report.bin ./report.bin` |
| Open an interactive SFTP prompt | `rssh sftp staging` |
| Run an SFTP batch file | `rssh sftp -b commands.sftp staging` |

A bare alias, the `ssh` subcommand, `-F`, `-l` or a forwarding option selects
the system SSH client. It reads OpenSSH configuration, including identities,
host certificates and jump hosts. The native direct mode reads its known-hosts
file and the command-line settings. Both modes require a trusted host key.
With `--known-hosts FILE`, the selected file supplies the pins. Multiple
forwarding options may share a session. Add `-N` to run only the tunnels.

Transfer options follow the OpenSSH convention. `-P` specifies the port and
`-p` preserves file attributes. Modern scp uses SFTP by default. Use `-O`
when a server requires legacy SCP. Common settings go after the subcommand,
for example `rssh scp --known-hosts ./hosts -i ./work_key report.bin staging:incoming/`.

## Verify locally

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
```

The suite uses isolated loopback servers, generated keys and temporary transfer
directories. The OpenSSH CLI integration tests require the client tools on PATH.
The Linux workspace suite also starts a temporary `sshd`. On Unix, the following
command exercises the release binary against OpenSSH and a local pseudo-terminal,
including binary SCP and SFTP round trips. It requires Python 3, Bash, the
OpenSSH client tools and `sshd`.

```sh
python3 scripts/ci/openssh-cli.py target/release/rssh
```

The Rust workspace owns authentication, host verification, channel I/O and
direct and remote TCP forwarding. Repository provenance is in the
[split record](docs/formal-split.md).
