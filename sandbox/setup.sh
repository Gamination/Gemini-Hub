#!/bin/sh
# Turns a fresh Debian into the sandbox VM. Run once, as root, from this folder.
# Afterwards restart the distro: wsl --terminate gemini-sandbox
set -eu
here=$(dirname "$0")

export DEBIAN_FRONTEND=noninteractive
# Time out and retry hung mirrors; IPv4 only, as WSL NAT has no working IPv6 route.
apt="apt-get -o Acquire::Retries=5 -o Acquire::https::Timeout=30 -o Acquire::ForceIPv4=true"
$apt update
$apt install -y --no-install-recommends bubblewrap ca-certificates curl git nftables python3

# A user id no other distro is likely to use, because the firewall matches on it.
id agent >/dev/null 2>&1 || useradd --create-home --shell /bin/bash --uid 47000 agent
if [ "$(id -u agent)" != 47000 ]; then
  usermod --uid 47000 agent
  groupmod --gid 47000 agent
  chown -R agent:agent /home/agent
fi
install -d -o agent -g agent -m 700 /srv/agents
chown -R agent:agent /srv/agents
install -m 755 "$here/sbx-firewall" /usr/local/sbin/sbx-firewall
install -m 755 "$here/sbx" /usr/local/bin/sbx
install -m 755 "$here/test.sh" /usr/local/bin/sbx-test

# Cut the VM off from Windows: no drives, no launching .exe files.
cat >/etc/wsl.conf <<'EOF'
[automount]
enabled=false
mountFsTab=false

[interop]
enabled=false
appendWindowsPath=false

[user]
default=agent

[boot]
command=/usr/local/sbin/sbx-firewall
EOF
