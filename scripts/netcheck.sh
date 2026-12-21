#!/usr/bin/env bash
# Start the terminal headless and assert on what it contacts by itself.
# Run inside the container. Usage: netcheck.sh [VAR=value...]
#   NETCHECK_ALLOW   space-separated allowed hostnames or ip:port pairs
#   NETCHECK_SECONDS how long to observe (default 90)
#   ZISCHT_BIN         binary to run (default /target/release/$TERMINAL_BIN_NAME, see names.sh)
# Exit 0 only if no hostname was looked up and no off-machine address was
# contacted, apart from the allowlist.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/names.sh"
out="${ZISCHT_OUT:-/work/build}"
seconds="${NETCHECK_SECONDS:-90}"
mkdir -p "$out"
allow=" ${NETCHECK_ALLOW:-} "
for arg in "$@"; do
    case "$arg" in
        NETCHECK_ALLOW=*) allow=" ${arg#NETCHECK_ALLOW=} " ;;
        NETCHECK_SECONDS=*) seconds="${arg#NETCHECK_SECONDS=}" ;;
    esac
done

dns_log="$out/dns.log"
connect_log="$out/connect.log"
sudo rm -f "$dns_log" "$connect_log"

# Every name resolves to loopback and every query is logged, so a lookup is
# recorded even though nothing can leave the machine by name.
sudo pkill dnsmasq 2>/dev/null
sudo dnsmasq --listen-address=127.0.0.1 --bind-interfaces --no-resolv --no-hosts \
    --address='/#/127.0.0.1' --log-queries --log-facility="$dns_log" \
    --pid-file=/tmp/netcheck-dnsmasq.pid --user=root || { echo "dnsmasq failed to start" >&2; exit 2; }
sudo cp /etc/resolv.conf /tmp/resolv.conf.orig
echo "nameserver 127.0.0.1" | sudo tee /etc/resolv.conf >/dev/null

# --seccomp-bpf: only the traced calls stop the process; without it every
# syscall of every thread stops in ptrace, which made the shell's start take
# 30 s and more instead of a few seconds.
ZISCHT_WRAP="strace -f --seccomp-bpf -qq -e trace=connect,sendto,sendmsg -o $connect_log" \
    "$root/scripts/run-headless.sh" "$seconds" "$@"
alive=$?

sudo cp /tmp/resolv.conf.orig /etc/resolv.conf
sudo pkill dnsmasq 2>/dev/null
sudo chmod a+r "$dns_log" 2>/dev/null

if [[ ! -s "$connect_log" ]]; then
    echo "netcheck: strace produced no output; the check did not observe anything" >&2
    exit 2
fi

mapfile -t names < <(grep -oE 'query\[[A-Z]+\] [^ ]+' "$dns_log" 2>/dev/null | awk '{print $2}' | sort -u)
mapfile -t addrs < <(
    grep -oE 'sin_port=htons\([0-9]+\), sin_addr=inet_addr\("[0-9.]+"\)|sin6_port=htons\([0-9]+\),[^}]*inet_pton\(AF_INET6, "[0-9a-fA-F:.]+"' "$connect_log" \
    | sed -E 's/.*htons\(([0-9]+)\).*"([^"]+)".*/\2:\1/' \
    | grep -vE '^(127\.[0-9.]+|::1|0\.0\.0\.0|::|::ffff:127\.[0-9.]+):' | sort -u)

bad_names=()
for n in "${names[@]}"; do [[ "$allow" == *" $n "* ]] || bad_names+=("$n"); done
bad_addrs=()
for a in "${addrs[@]}"; do [[ "$allow" == *" $a "* || "$allow" == *" ${a%:*} "* ]] || bad_addrs+=("$a"); done

echo "== hostnames looked up (${#names[@]}), not allowed: ${#bad_names[@]}"
printf '  %s\n' "${bad_names[@]:-}" | grep -v '^  $'
echo "== off-machine addresses contacted (${#addrs[@]}), not allowed: ${#bad_addrs[@]}"
printf '  %s\n' "${bad_addrs[@]:-}" | grep -v '^  $'
[[ $alive -eq 0 ]] || echo "note: the app had exited before the observation window ended"

[[ ${#bad_names[@]} -eq 0 && ${#bad_addrs[@]} -eq 0 ]]
