#!/bin/sh
# The real binary in containers: two homes behind their own NATs, a server on the "internet" between them, and a machine
# with a public address as the exit. Checks the interface, names, a direct path through both NATs, the relay when UDP is
# blocked, and an exit without leaks.
#
#   tests/e2e.sh path/to/linux/riftdoor     needs Docker; every container and network is named rde2e-* and removed
#                                           (KEEP=1 leaves them for a look around, and FORCE=1 removes those)
set -eu
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
[ -f "$bin" ] || { echo "$bin isn't a file" >&2; exit 1; } # Docker would make a folder of it
image=rde2e-image
fail() {
  echo "FAILED: $*" >&2
  for n in a b x; do echo "--- $n"; docker exec "rde2e-$n" sh -c 'riftdoor status; tail -5 /log; ip rule; ip route' 2>&1 | head -40; done >&2
  exit 1
}
clean() {
  docker rm -f rde2e-server rde2e-nata rde2e-natb rde2e-a rde2e-b rde2e-x rde2e-web rde2e-stock >/dev/null 2>&1 || true
  docker network rm rde2e-net rde2e-homea rde2e-homeb >/dev/null 2>&1 || true
}
[ -n "${FORCE:-}" ] || [ -z "$(docker ps -q -f name=rde2e-)" ] || { echo "another run is using the rde2e- containers (FORCE=1 removes them)" >&2; exit 1; }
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
    -v "$bin:/usr/local/bin/riftdoor:ro" -e RIFTDOOR_INSECURE=1 "${4:-$image}" sleep 3600 >/dev/null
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

serve() { docker exec -d rde2e-server sh -c 'cd /tmp && RIFTDOOR_ADDR=0.0.0.0:80 riftdoor serve >/log 2>&1'; sleep 1; }
serve
join() { in_ "$1" "echo correct-horse-battery | riftdoor $2 me@example.com --server http://203.0.113.10 --name $1" >/dev/null; }
join a signup
join b login
join x login
in_ x "riftdoor offer-exit on"
up() { docker exec -d "rde2e-$1" sh -c 'riftdoor up >>/log 2>&1'; }
for n in a b x; do up $n; done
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
try 15 "a and b go direct through both NATs" a "ping -c1 -W1 b.rift; riftdoor status | grep '^b .*direct'"
in_ a "ping -c20 -i0.05 -W1 b.rift" | grep -q " 0% packet loss" || fail "packets lost on the direct path"

in_ nata "iptables -I FORWARD -p udp -j DROP"
try 30 "with UDP blocked, they go through the server" a "ping -c1 -W1 b.rift && riftdoor status | grep '^b .*relay'"
in_ a "ping -c20 -i0.05 -W1 b.rift" | grep -q " 0% packet loss" || fail "packets lost on the relay"
in_ nata "iptables -D FORWARD -p udp -j DROP"

# A local network can hand out routes for anything (DHCP option 121), our own addresses included.
bip=$(in_ a "getent hosts b.rift | cut -d' ' -f1")
in_ a "ip route add $bip/32 via 192.168.71.254"
in_ a "ping -c3 -i0.2 -W1 $bip" >/dev/null || fail "the local network took over b's address"
in_ a "ip route del $bip/32"
echo "ok: the local network can't take over a device's address"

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

in_ a "ip route add 203.0.113.80/32 via 192.168.71.254"
in_ web "true >/icmp"
in_ a "ping -c3 -i0.2 -W1 203.0.113.80" >/dev/null || fail "a narrower route broke the exit"
in_ web "! grep -q '203.0.113.71 >' /icmp" || fail "a narrower route, as DHCP can hand out, led around the exit"
in_ a "ip route del 203.0.113.80/32"
echo "ok: routes from the local network don't lead around the exit"

# The exit's neighbours may answer a, but not reach it.
aip=$(in_ x "getent hosts a.rift | cut -d' ' -f1")
docker exec -d rde2e-a sh -c 'while true; do echo hello | nc -l -p 7000; done'
sleep 1
in_ x "nc -w2 $aip 7000 </dev/null | grep -q hello" || fail "x can't reach a"
in_ web "ip route add 10.213.0.0/16 via 203.0.113.20; ! nc -w2 $aip 7000 </dev/null 2>/dev/null | grep -q hello" || fail "a neighbour of the exit reached a"
echo "ok: neighbours of the exit can't come in through it"

shut() { in_ a "! ping -c2 -W1 203.0.113.80" >/dev/null || fail "traffic went out in the open $*"; }
again() { try 25 "the exit works again $*" a "ping -c1 -W1 203.0.113.80"; }
in_ a "ip rule del pref 5107; ip route flush table 213; echo nameserver 192.168.71.254 >/etc/resolv.conf"
try 15 "what another program undid is put back" a "ip rule | grep -q ^5107 && ip route show table 213 | grep -q 'default dev rift0' && grep -q 9.9.9.9 /etc/resolv.conf"
again "after that"
in_ x "iptables -F; iptables -t nat -F; ip rule del pref 5099; ip route flush table 213"
try 15 "so is what protects a device's addresses" x "iptables -S INPUT | grep -c rift0 | grep -q 2 && iptables -S FORWARD | grep -c rift0 | grep -q 3 && iptables -t nat -S | grep -q rift0 && ip rule | grep -q ^5099 && ip route show table 213 | grep -q '^10.213.0.0/16 dev rift0'"
again "after that too"
in_ a "pkill riftdoor" && sleep 1
shut "when Riftdoor stopped"
in_ a "! ip route get $bip" >/dev/null 2>&1 || fail "with Riftdoor stopped, what is meant for b goes to the local network"
up a
again "after a stop"
in_ a "pkill -9 riftdoor" && sleep 1
shut "when Riftdoor crashed"
in_ server "pkill riftdoor"
up a && sleep 4
shut "when Riftdoor started without its server"
in_ a "riftdoor status | grep -q 'WARNING: the exit is away'" || fail "status doesn't say that the exit is away"
serve
again "after a crash, and a while without the server"
in_ x "pkill riftdoor" && sleep 3
shut "when the exit died"
in_ b "echo not-the-password | riftdoor remove a" >/dev/null 2>&1 && fail "removed a without the password"
in_ b "echo correct-horse-battery | riftdoor remove a" >/dev/null || fail "couldn't remove a"
sleep 2
shut "when another device removed this one"
echo "ok: with an exit chosen, traffic goes through it or waits"
in_ a "riftdoor exit off"
try 5 "off again" a "ping -c1 -W1 203.0.113.80 && ! ip rule | grep -q 5101 && ! grep -q 9.9.9.9 /etc/resolv.conf"

# Without iproute2, which exits need, everything else works and nobody is told that an exit does.
up x
box stock rde2e-net 203.0.113.30 alpine:3.23
join stock login
up stock
try 20 "stock Alpine reaches b" stock "ping -c1 -W1 b.rift"
! in_ stock "riftdoor exit x" >/dev/null 2>&1 || fail "stock Alpine claims to use an exit"
in_ stock "riftdoor status | grep -q 'WARNING: the exit can.t be used.*iproute2'" || fail "status doesn't say why the exit can't be used"
in_ stock "riftdoor exit off"
echo "ok: an exit that can't be used says so"

# Changing the password changes the network key as well. x is off meanwhile, and catches up later.
in_ x "pkill riftdoor"
in_ b "printf 'correct-horse-battery\ncorrect-horse-battery\n' | riftdoor password" >/dev/null 2>&1 && fail "took the old password as the new one"
in_ b "printf 'correct-horse-battery\nanother-long-password\n' | riftdoor password" >/dev/null || fail "couldn't change the password"
try 20 "stock has the new network key" stock "ping -c1 -W1 b.rift"
up x
try 20 "x was away when it changed, and b reaches it" b "ping -c1 -W1 x.rift"
try 5 "both show the same network" x "riftdoor status | grep -qx '$(in_ b "riftdoor status | grep ^network")'"
in_ b "! riftdoor status | grep -q '^a '" || fail "b still lists a"
in_ a "pkill riftdoor; riftdoor logout && echo another-long-password | riftdoor login me@example.com --server http://203.0.113.10 --name a" >/dev/null
up a
try 20 "a signed in again with the new password" a "ping -c1 -W1 b.rift"

# WireGuard's session is over after three quiet minutes, and the next packet waits for a new one.
sleep 200
in_ stock "ping -c5 -W2 -s1000 b.rift" >/dev/null || fail "nothing gets through after a quiet while"
in_ stock "pgrep riftdoor" >/dev/null || fail "Riftdoor crashed after a quiet while"
echo "ok: a large packet after a quiet while"

in_ a "pkill riftdoor" && sleep 1
in_ a "! grep -q rift /etc/hosts && ! ip link show rift0 2>/dev/null && ! ip rule | grep -q 'lookup 213' && ! iptables -S | grep -q rift0" || fail "something was left behind"
echo "ok: stopping puts everything back"
echo "all passed"
