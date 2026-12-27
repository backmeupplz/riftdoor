#!/bin/sh
# The real binary in containers: two homes behind their own NATs, a server on the "internet" between them, and a machine
# with a public address as the exit. Checks the interface, names, a direct path through both NATs, the relay when UDP is
# blocked, and an exit without leaks.
#
#   tests/e2e.sh path/to/linux/riftdoor     needs Docker; every container and network is named rde2e-* and removed
#                                           (KEEP=1 leaves them for a look around, and the next run removes them)
set -eu
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
image=rde2e-image
fail() {
  echo "FAILED: $*" >&2
  for n in a b x; do echo "--- $n"; docker exec "rde2e-$n" sh -c 'riftdoor status; tail -5 /log; ip rule; ip route' 2>&1 | head -40; done >&2
  exit 1
}
clean() {
  docker rm -f rde2e-server rde2e-nata rde2e-natb rde2e-a rde2e-b rde2e-x rde2e-web >/dev/null 2>&1 || true
  docker network rm rde2e-net rde2e-homea rde2e-homeb >/dev/null 2>&1 || true
}
[ -n "${KEEP:-}" ] || trap clean EXIT
clean
docker build -q -t $image - >/dev/null <<'E'
FROM alpine:3.23
RUN apk add --no-cache iproute2 iptables tcpdump curl
E

docker network create --subnet 203.0.113.0/24 rde2e-net >/dev/null # the internet
docker network create --subnet 192.168.71.0/24 rde2e-homea >/dev/null
docker network create --subnet 192.168.72.0/24 rde2e-homeb >/dev/null
box() { # name network ip
  docker run -d --name "rde2e-$1" --network "$2" --ip "$3" --cap-add NET_ADMIN --device /dev/net/tun \
    --sysctl net.ipv4.conf.all.src_valid_mark=1 --sysctl net.ipv4.ip_forward=1 \
    -v "$bin:/usr/local/bin/riftdoor:ro" -e RIFTDOOR_INSECURE=1 $image sleep 3600 >/dev/null
}
in_() { in=$1; shift; docker exec "rde2e-$in" sh -c "$*"; }
box server rde2e-net 203.0.113.10
box web rde2e-net 203.0.113.80
box x rde2e-net 203.0.113.20
box nata rde2e-net 203.0.113.71
box natb rde2e-net 203.0.113.72
docker network connect --ip 192.168.71.254 rde2e-homea rde2e-nata
docker network connect --ip 192.168.72.254 rde2e-homeb rde2e-natb
box a rde2e-homea 192.168.71.2
box b rde2e-homeb 192.168.72.2
for h in 1 2; do
  n=$([ $h = 1 ] && echo a || echo b)
  # A home router: hides the home behind its address, and lets in only what answers.
  in_ nat$n "iptables -t nat -A POSTROUTING -s 192.168.7$h.0/24 ! -d 192.168.7$h.0/24 -j MASQUERADE
    iptables -A INPUT -s 203.0.113.0/24 -m conntrack --ctstate NEW -j DROP
    iptables -P FORWARD DROP
    iptables -A FORWARD -s 192.168.7$h.0/24 -j ACCEPT
    iptables -A FORWARD -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
  in_ $n "ip route replace default via 192.168.7$h.254"
done

docker exec -d rde2e-server sh -c 'cd /tmp && RIFTDOOR_ADDR=0.0.0.0:80 riftdoor serve >/log 2>&1'
sleep 1
join() { in_ "$1" "echo correct-horse-battery | riftdoor $2 me@example.com --server http://203.0.113.10 --name $1" >/dev/null; }
join a signup
join b login
join x login
in_ x "riftdoor offer-exit on"
for n in a b x; do docker exec -d "rde2e-$n" sh -c 'riftdoor up >/log 2>&1'; done
try() { # seconds what box command: until it works
  t=$1 what=$2 n=$3; shift 3
  while ! in_ "$n" "$*" >/dev/null 2>&1; do
    t=$((t - 1))
    [ $t -gt 0 ] || fail "$what"
    sleep 1
  done
  echo "ok: $what"
}

try 20 "a finds b by name" a "getent hosts b.rift"
try 10 "a reaches b" a "ping -c1 -W1 b.rift"
try 15 "a and b go direct through both NATs" a "ping -c1 -W1 b.rift; riftdoor status | grep '^b .*direct 203.0.113.72'"
in_ a "ping -c20 -i0.05 -W1 b.rift" | grep -q " 0% packet loss" || fail "packets lost on the direct path"

in_ nata "iptables -I FORWARD -p udp -j DROP"
try 30 "with UDP blocked, they go through the server" a "ping -c1 -W1 b.rift && riftdoor status | grep '^b .*relay'"
in_ a "ping -c20 -i0.05 -W1 b.rift" | grep -q " 0% packet loss" || fail "packets lost on the relay"
in_ nata "iptables -D FORWARD -p udp -j DROP"

# Everything a sends to the internet must come from x, and nothing but tunnels may leave a's home.
docker exec -d rde2e-web sh -c 'tcpdump -lni any icmp >/icmp 2>/dev/null'
docker exec -d rde2e-nata sh -c 'tcpdump -lni any -s0 src host 192.168.71.2 and not host 203.0.113.10 and not udp >/leaks 2>/dev/null'
sleep 1
in_ a "riftdoor exit x"
try 15 "a uses the exit" a "ip rule | grep -q 5101 && ping -c1 -W1 203.0.113.80"
in_ web "true >/icmp"; in_ nata "true >/leaks"
in_ a "ping -c5 -i0.2 -W1 203.0.113.80" | grep -q " 0% packet loss" || fail "packets lost through the exit"
in_ a "nslookup -timeout=1 example.com" >/dev/null 2>&1 || true
sleep 1
in_ web "grep -q 'IP 203.0.113.20 > 203.0.113.80: ICMP echo request' /icmp" || fail "the exit's address isn't what the internet sees"
in_ web "! grep -q '203.0.113.71 >' /icmp" || fail "a's own address got out"
in_ nata "! grep -q . /leaks" || { in_ nata "cat /leaks"; fail "traffic left a's home outside the tunnel"; }
in_ a "grep -q 9.9.9.9 /etc/resolv.conf" || fail "DNS still goes to the local network's resolver"
echo "ok: the internet sees only the exit, and nothing leaks"
in_ x "pkill riftdoor" && sleep 3
in_ a "! ping -c1 -W1 203.0.113.80" >/dev/null || fail "traffic went out in the open when the exit died"
echo "ok: with the exit gone, traffic waits"
in_ a "riftdoor exit off"
try 5 "off again" a "ping -c1 -W1 203.0.113.80 && ! ip rule | grep -q 5101 && ! grep -q 9.9.9.9 /etc/resolv.conf"

in_ a "pkill riftdoor" && sleep 1
in_ a "! grep -q rift /etc/hosts && ! ip link show rift0 2>/dev/null" || fail "something was left behind"
echo "ok: stopping puts everything back"
echo "all passed"
