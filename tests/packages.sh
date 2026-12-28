#!/bin/sh
# The .deb and .rpm (packaging/packages.sh) and the AUR package in containers, the first two with systemd: installing,
# running as a service, updating and removing.
#   tests/packages.sh path/to/dist     needs Docker, and the packages for this machine's processor; every container is
#                                      named rdpkg-* and removed
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
dist=$(cd "$1" && pwd)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -1)
case $(uname -m) in x86_64) deb=amd64 rpm=x86_64 ;; *) deb=arm64 rpm=aarch64 ;; esac
clean() { docker rm -f rdpkg-debian rdpkg-fedora >/dev/null 2>&1 || true; }
trap clean EXIT
clean

box() { # name image setup install reinstall remove
  echo "--- $1"
  docker run -d --name "rdpkg-$1" --privileged --cgroupns private --tmpfs /run --tmpfs /tmp -v "$dist:/dist:ro" -e container=docker \
    "$2" sh -c "$3 && exec /lib/systemd/systemd" >/dev/null
  docker exec -i "rdpkg-$1" env INSTALL="$4" REINSTALL="$5" REMOVE="$6" VERSION="$version" sh -eu <<'IN'
export RIFTDOOR_INSECURE=1
until systemctl is-system-running 2>/dev/null | grep -qE 'running|degraded'; do sleep 1; done
fail() { echo "FAILED: $*" >&2; systemctl status riftdoor >&2; journalctl -u riftdoor | tail >&2; exit 1; }
up() { for i in $(seq 20); do riftdoor status 2>/dev/null | grep -q 'this device' && return; sleep 1; done; fail "$1"; }
$INSTALL >/tmp/log 2>&1 || { cat /tmp/log; exit 1; }
[ "$(riftdoor version)" = "riftdoor $VERSION" ]
if systemctl -q is-enabled riftdoor 2>/dev/null; then fail "it's on before anyone signed in"; fi
(cd /tmp && RIFTDOOR_ADDR=127.0.0.1:80 setsid riftdoor serve >/dev/null 2>&1 &)
sleep 1
echo correct-horse-battery | riftdoor signup me@example.com --server http://127.0.0.1 --name box >/dev/null
cp /usr/bin/riftdoor /usr/local/bin/
/usr/local/bin/riftdoor install
up "a copy outside the package"
grep -q /usr/local/bin/riftdoor /etc/systemd/system/riftdoor.service
rm /usr/local/bin/riftdoor
/usr/bin/riftdoor install
up "the package's service"
[ ! -e /etc/systemd/system/riftdoor.service ] || fail "the other copy's unit is still there"
pid=$(systemctl show -P MainPID riftdoor)
[ "$(readlink "/proc/$pid/exe")" = /usr/bin/riftdoor ]
$REINSTALL >/tmp/log 2>&1 || { cat /tmp/log; exit 1; }
systemctl -q is-active riftdoor || fail "an update stopped it"
systemctl -q is-enabled riftdoor || fail "an update turned it off"
[ "$(systemctl show -P MainPID riftdoor)" != "$pid" ] || fail "the old version still runs after an update"
up "after an update"
/usr/bin/riftdoor uninstall
if systemctl -q is-active riftdoor || systemctl -q is-enabled riftdoor; then fail "uninstall left it on"; fi
/usr/bin/riftdoor install
up "again"
sed -i 's/"exit": null/"exit": ['"$(seq -s, 32)"']/' /var/lib/riftdoor/state.json # the key of no device, so nothing gets out
for i in $(seq 20); do ip rule | grep -q ^5107 && break; sleep 1; done
ip rule | grep -q ^5107 || fail "the packaged service can't block traffic"
$REMOVE >/tmp/log 2>&1 || { cat /tmp/log; exit 1; }
if systemctl -q is-active riftdoor; then fail "it still runs after the package is gone"; fi
if ip rule | grep -qE '^(5099|5107):'; then fail "traffic is still blocked after the package is gone"; fi
for f in /etc/systemd/system/multi-user.target.wants/riftdoor.service /usr/bin/riftdoor; do
  if [ -e "$f" ] || [ -L "$f" ]; then fail "removing it left $f"; fi
done
echo "ok: installs, runs, updates and goes away"
IN
}
f=/dist/riftdoor-$version
box debian debian:13 "apt-get update -qq && apt-get install -y -qq systemd" "apt-get install -y $f-$deb.deb" "apt-get install -y --reinstall $f-$deb.deb" "apt-get remove -y riftdoor"
box fedora fedora:latest "dnf install -y -q systemd iproute" "dnf install -y $f-$rpm.rpm" "dnf reinstall -y $f-$rpm.rpm" "dnf remove -y riftdoor"

echo "--- arch"
sum=$(sha256sum "$dist/riftdoor-$version-amd64.deb" | cut -d' ' -f1)
docker run --rm --platform linux/amd64 -v "$dist:/dist:ro" -v "$root:/src:ro" archlinux:latest sh -euc "
  pacman -Syu --disable-sandbox --noconfirm --needed base-devel namcap >/dev/null 2>&1
  useradd -m builder && cd /home/builder
  for a in amd64 arm64 armhf; do echo '$sum  riftdoor-$version-'\$a.deb; done > sums
  /src/packaging/aur/pkgbuild.sh $version sums > PKGBUILD
  cp /dist/riftdoor-$version-amd64.deb . && chown -R builder .
  su builder -c 'makepkg --noconfirm --nodeps' >/dev/null
  pacman -U --noconfirm ./*.pkg.tar.zst >/dev/null
  [ \"\$(riftdoor version)\" = 'riftdoor $version' ]
  namcap PKGBUILD ./*.pkg.tar.zst | tee log
  if grep ' E: ' log; then exit 1; fi
  pacman -Ql riftdoor-bin | grep -v '/\$'"
echo "all passed"
