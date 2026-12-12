# Windows client acceptance

Run these checks from a Windows machine with Python 3, the release `rssh.exe`
for the machine's architecture, and `ssh`, `scp`, `sftp` and `ssh-keygen` from
the OpenSSH client on PATH. Use a local Windows Terminal or console for the
interactive checks.

Use a reachable test OpenSSH server on a POSIX system and a dedicated account
with a working interactive shell, SFTP, and permission to create a private
directory under `/tmp`. The fixture requests a server-assigned remote port.
The test account can use `AllowTcpForwarding yes`, `GatewayPorts no`,
`PermitOpen 127.0.0.1:*` and `PermitListen 127.0.0.1:*` on the test server.
Use a disposable unencrypted client key with a private ACL on Windows. Obtain
the server's Ed25519 host public key (`.pub`) from its operator over a trusted
channel.

## Automated checks

The Windows CI job exercises the release executable with the Windows OpenSSH
client and an isolated SSH peer. Run the same suite locally from the checkout.

```powershell
cargo test --release --locked -p rssh-cli --tests -j 2
```

Open PowerShell in the checkout. Set the test endpoint, account and key paths
before running the example. Use `cargo build --release --locked` if you are
building the executable on Windows.

```powershell
$Client = (Resolve-Path .\target\release\rssh.exe).Path
$Server = 'rssh-test.example'
$Port = 2222
$User = 'rssh-test'
$Identity = 'C:\path\to\disposable_client_key'
$HostKey = 'C:\path\to\verified_ssh_host_ed25519_key.pub'

Get-Command ssh,scp,sftp,ssh-keygen | Select-Object Name,Source
py -3 .\scripts\ci\openssh_client.py $Client --host $Server --port $Port `
  --user $User --identity $Identity --host-key $HostKey 2>&1 |
  Tee-Object -FilePath .\target\rssh-windows-acceptance.log
if ($LASTEXITCODE -ne 0) { throw 'R-SSH acceptance failed' }
```

The script records the OS, OpenSSH version and executable SHA-256. The checks
exercise native and delegated PTY shell requests, binary I/O and exit status,
verbatim remote command lines, SCP and SFTP byte equality, and bidirectional
traffic through `-L`, `-R` and `-D`. Both SSH paths must reject unknown and
changed keys. The native warnings must contain the offered fingerprint and
appear before a password prompt. The fixture uses temporary pin files and
removes its remote transfer directory.

## Child process polling regression

Run the process tests from the checkout on Windows with the pinned Rust
toolchain. The polling fixture starts a copy of the test executable and
releases it through a temporary file.

```powershell
cargo test --locked -p rssh-test-support --lib process::tests -- --test-threads=1
```

## Interactive console

Use the same variables in a Windows Terminal window. Start each client with
the temporary pins below. At each remote prompt run `stty size`, resize the
Windows Terminal window, and run `stty size` again. Run `sleep 30` and press
Ctrl+C. Confirm the shell prompt returns, then enter `exit 23`. Verify that
PowerShell displays exit status 23 and that local typing and echo work. Repeat
the native session with `exit 0` and record the exit code and local echo again.

```powershell
$Work = Join-Path ([IO.Path]::GetTempPath()) "rssh-console-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $Work | Out-Null
try {
    $Pins = Join-Path $Work 'known_hosts'
    $Config = Join-Path $Work 'ssh_config'
    $Key = ((Get-Content -LiteralPath $HostKey -TotalCount 1).Trim() -split '\s+')[0..1] -join ' '
    $Endpoint = if ($Port -eq 22) { $Server } else { "[${Server}]:$Port" }
    "$Endpoint $Key" | Set-Content -LiteralPath $Pins -Encoding Ascii
    'IdentityAgent none' | Set-Content -LiteralPath $Config -Encoding Ascii
    & $Client --known-hosts $Pins -p $Port -i $Identity "$User@$Server"
    "Native exit $LASTEXITCODE"
    & $Client ssh -F $Config --known-hosts $Pins -p $Port -i $Identity "$User@$Server"
    "Delegated exit $LASTEXITCODE"
} finally {
    Remove-Item -LiteralPath $Work -Recurse -Force
}
```

Save the automated log with the two before/after terminal dimensions, the
Ctrl+C outcomes and the two exit codes.

## Windows OpenSSH server

Set `$Server`, `$Port`, `$User` and `$Identity` for the Windows test server and
account. Set `$Pins` to a known-hosts file containing that server's verified
host key. Use the line for the server's configured shell and confirm the
hostname and exit status 23. Add `ssh` immediately after `$Client` to check
the delegated mode as well.

```powershell
# cmd.exe on the SSH server
& $Client --known-hosts $Pins -p $Port -i $Identity --command-line 'echo %COMPUTERNAME% & exit /b 23' "$User@$Server"
$LASTEXITCODE
# PowerShell on the SSH server
& $Client --known-hosts $Pins -p $Port -i $Identity --command-line 'Write-Output $env:COMPUTERNAME; exit 23' "$User@$Server"
$LASTEXITCODE
```

## Ed25519 and RSA on the same server

Use a test server that offers both Ed25519 and RSA/SHA-2 host-key algorithms.
Obtain its verified RSA host public key from the operator. Repeat the temporary
pin setup above using just the RSA public key and run `printf rsa-pinned` through
both `rssh` and `rssh ssh`. Both should print `rsa-pinned` and exit 0. Replace the
temporary pin with a different RSA public key for the same endpoint, then repeat
the native connection using `--password` in place of `-i FILE`. Expect exit 255 and
the server's RSA SHA-256 fingerprint before any password prompt. Repeat with
the verified RSA pin and an `@revoked` entry for that same key.
