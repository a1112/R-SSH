#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 STATE_DIR PORT [--loopback-forwarding]" >&2
  exit 64
}

[[ $# -eq 2 || ( $# -eq 3 && $3 == --loopback-forwarding ) ]] || usage
STATE_DIR=$1
PORT=$2
[[ -n $STATE_DIR && $STATE_DIR != *$'\r'* && $STATE_DIR != *$'\n'* ]] || usage
[[ $PORT =~ ^[0-9]+$ ]] && ((PORT > 0 && PORT < 65536)) || usage

umask 077
mkdir -p "$STATE_DIR"
STATE_DIR=$(cd -P "$STATE_DIR" && pwd)
[[ -n $STATE_DIR && $STATE_DIR != *$'\r'* && $STATE_DIR != *$'\n'* ]] || usage

for entry in host_key host_key.pub host_rsa_key host_rsa_key.pub client_key client_key.pub \
  authorized_keys user known_hosts sshd_config sshd.pid; do
  if [[ -e "$STATE_DIR/$entry" || -L "$STATE_DIR/$entry" ]]; then
    printf 'fixture state already contains %s\n' "$entry" >&2
    exit 73
  fi
done

SSHD=$(command -v sshd) || {
  echo "required tool not found: sshd" >&2
  exit 69
}
SSH_KEYGEN=$(command -v ssh-keygen) || {
  echo "required tool not found: ssh-keygen" >&2
  exit 69
}
USER_NAME=$(id -un)

# Only one launcher may initialize this disposable directory.
FIXTURE_HOME="$STATE_DIR/.rssh-sshd-fixture"
if ! mkdir "$FIXTURE_HOME"; then
  echo 'could not reserve the disposable fixture directory' >&2
  exit 73
fi

quote_sshd_value() {
  local value=$1
  value=${value//\\/\\\\}
  value=${value//\"/\\\"}
  printf '"%s"' "$value"
}

HOST_KEY_CONFIG=$(quote_sshd_value "$STATE_DIR/host_key")
RSA_HOST_KEY_CONFIG=$(quote_sshd_value "$STATE_DIR/host_rsa_key")
PID_FILE_CONFIG=$(quote_sshd_value "$STATE_DIR/sshd.pid")
AUTHORIZED_KEYS_CONFIG=$(quote_sshd_value "$STATE_DIR/authorized_keys")

cleanup() {
  rm -f "$STATE_DIR/sshd.pid"
}
trap cleanup EXIT INT TERM

"$SSH_KEYGEN" -q -t ed25519 -N '' -f "$STATE_DIR/host_key"
"$SSH_KEYGEN" -q -t rsa -b 2048 -N '' -f "$STATE_DIR/host_rsa_key"
"$SSH_KEYGEN" -q -t ed25519 -N '' -f "$STATE_DIR/client_key"
cp "$STATE_DIR/client_key.pub" "$STATE_DIR/authorized_keys"
printf '%s\n' "$USER_NAME" >"$STATE_DIR/user"
printf '[127.0.0.1]:%s %s\n' "$PORT" "$(cat "$STATE_DIR/host_key.pub")" \
  >"$STATE_DIR/known_hosts"

cat >"$STATE_DIR/sshd_config" <<EOF
Port $PORT
ListenAddress 127.0.0.1
AddressFamily inet
HostKey $HOST_KEY_CONFIG
HostKey $RSA_HOST_KEY_CONFIG
HostKeyAlgorithms ssh-ed25519,rsa-sha2-512,rsa-sha2-256
PidFile $PID_FILE_CONFIG
AuthorizedKeysFile $AUTHORIZED_KEYS_CONFIG
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
ChallengeResponseAuthentication no
UsePAM no
PermitRootLogin prohibit-password
AllowUsers $USER_NAME
PermitUserRC no
PermitUserEnvironment no
X11Forwarding no
PermitTunnel no
Subsystem sftp internal-sftp
LogLevel ERROR
EOF

if [[ ${3-} == --loopback-forwarding ]]; then
  cat >>"$STATE_DIR/sshd_config" <<'EOF'
DisableForwarding no
AllowTcpForwarding yes
GatewayPorts no
PermitOpen 127.0.0.1:*
PermitListen 127.0.0.1:*
AllowAgentForwarding no
AllowStreamLocalForwarding no
EOF
  # Interactive shells keep their startup files and history inside the fixture.
  printf 'SetEnv %s %s %s\n' "$(quote_sshd_value "HOME=$FIXTURE_HOME")" \
    "$(quote_sshd_value "ZDOTDIR=$FIXTURE_HOME")" \
    "$(quote_sshd_value "HISTFILE=$FIXTURE_HOME/history")" >>"$STATE_DIR/sshd_config"
else
  echo 'DisableForwarding yes' >>"$STATE_DIR/sshd_config"
fi

"$SSHD" -t -f "$STATE_DIR/sshd_config"
# OpenSSH releases differ in the case used to print configuration keywords.
EFFECTIVE_CONFIG=$("$SSHD" -T -f "$STATE_DIR/sshd_config" \
  -C "user=$USER_NAME,host=localhost,addr=127.0.0.1" | LC_ALL=C tr '[:upper:]' '[:lower:]')
grep -qx 'permituserrc no' <<<"$EFFECTIVE_CONFIG"
grep -qx 'passwordauthentication no' <<<"$EFFECTIVE_CONFIG"
grep -qx 'kbdinteractiveauthentication no' <<<"$EFFECTIVE_CONFIG"
if [[ ${3-} == --loopback-forwarding ]]; then
  grep -qx 'disableforwarding no' <<<"$EFFECTIVE_CONFIG"
  grep -qx 'allowtcpforwarding yes' <<<"$EFFECTIVE_CONFIG"
  grep -qx 'gatewayports no' <<<"$EFFECTIVE_CONFIG"
  grep -Fxq 'permitopen 127.0.0.1:*' <<<"$EFFECTIVE_CONFIG"
  grep -Fxq 'permitlisten 127.0.0.1:*' <<<"$EFFECTIVE_CONFIG"
else
  grep -qx 'disableforwarding yes' <<<"$EFFECTIVE_CONFIG"
fi

# The shell intentionally leaves no daemon child behind: the guarded process
# becomes sshd itself, so killing and waiting for the guard also reaps sshd.
trap - EXIT INT TERM
exec "$SSHD" -D -e -f "$STATE_DIR/sshd_config"
