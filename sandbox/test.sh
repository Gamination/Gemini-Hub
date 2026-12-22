#!/bin/sh
# Isolation checks. Run as the agent user: sbx-test
fail=0
check() { # name, command that must succeed
  name=$1
  shift
  if "$@" >/dev/null 2>&1; then echo "PASS $name"; else echo "FAIL $name"; fail=1; fi
}
inside() { sbx g98 sh -c "$1"; }

sbx g99 sh -c 'echo secret > mine'
check "own folder keeps files" sbx g99 grep -q secret mine
check "other agent's folder is invisible" inside '! ls /srv/agents 2>/dev/null && ! test -e mine'
check "system is read-only" inside '! touch /usr/x'
check "not root" inside 'test "$(id -u)" != 0'
check "no Windows drives in sandbox" inside '! test -e /mnt/c'
check "no Windows drives in VM" sh -c '! test -e /mnt/c/Windows'
# The WSLInterop entry in binfmt_misc is shared by the whole VM, so check the setting.
# tools/test.py tries to run a real Windows program.
check "Windows launching is off" sh -c '! command -v cmd.exe && grep -A1 "^.interop" /etc/wsl.conf | grep -qx enabled=false'
check "environment is cleared" inside 'test -z "${WSL_DISTRO_NAME:-}${WSLENV:-}"'
check "bad agent name refused" sh -c '! sbx ../x true'
check "network works" inside 'curl -sSf -m 20 https://deb.debian.org'
# Listen on this VM's own private address, then try to connect to it.
private='import socket as s
u=s.socket(s.AF_INET,s.SOCK_DGRAM); u.connect(("1.1.1.1",53)); ip=u.getsockname()[0]
def reach(host):
    l=s.socket(); l.bind((host,0)); l.listen()
    try: s.create_connection(l.getsockname(),3); return True
    except OSError: return False
assert reach("127.0.0.1") and not reach(ip)'
check "private addresses blocked" sbx g98 python3 -c "$private"
check "firewall loaded, marker is root's" sh -c 'test "$(stat -c %U:%a /run/sbx-firewall)" = root:644 && ! touch /run/x'
check "network can be cut" sh -c '! SBX_NET=off sbx g98 curl -sS -m 10 https://deb.debian.org'
rm -rf /srv/agents/g98 /srv/agents/g99
exit $fail
