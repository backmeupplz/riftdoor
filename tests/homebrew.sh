#!/bin/sh
# The Homebrew formula and the background service on a Mac, from a built riftdoor. Needs Homebrew and sudo without a
# password, and changes the Mac it runs on: for CI.
#   tests/homebrew.sh target/debug/riftdoor
set -eu
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
dist=$(mktemp -d)
for t in aarch64 x86_64; do tar -czf "$dist/riftdoor-$t-apple-darwin.tar.gz" -C "$(dirname "$1")" riftdoor; done
(cd "$dist" && shasum -a 256 riftdoor-* > SHA256SUMS)
brew tap-new --no-git riftdoor/test >/dev/null
formula=$(brew --repository riftdoor/test)/Formula/riftdoor.rb
packaging/homebrew.sh "$version" "$dist/SHA256SUMS" > "$formula"
brew style "$formula"
sed -i '' "s|https://github.com/.*/v$version/|file://$dist/|" "$formula"
brew install riftdoor/test/riftdoor
brew test riftdoor/test/riftdoor

own=/private/var/db/riftdoor/riftdoor
RIFTDOOR_DB=$dist/db RIFTDOOR_ADDR=127.0.0.1:8080 riftdoor serve &
server=$!
trap 'kill $server' EXIT
sleep 1
echo correct-horse-battery | sudo RIFTDOOR_INSECURE=1 riftdoor signup me@example.com --server http://127.0.0.1:8080 --name mac
fail() { echo "FAILED: $*" >&2; sudo launchctl print system/com.riftdoor >&2; tail /var/log/riftdoor.log >&2; exit 1; }
pid() { sudo launchctl print system/com.riftdoor 2>/dev/null | sed -n 's/^[[:space:]]*pid = //p'; }
up() {
  for _ in $(seq 20); do
    if [ -n "$(pid)" ] && riftdoor status 2>/dev/null | grep -q 'this device'; then return; fi
    sleep 1
  done
  fail "$1"
}
sudo riftdoor install
up "it doesn't run"
[ "$(stat -f '%Su %Lp' $own)" = "root 755" ] || fail "the service's copy isn't only root's"
old=$(pid)
[ "$(ps -o comm= -p "$old")" = $own ] || fail "the service runs another copy"
brew uninstall riftdoor
[ "$(pid)" = "$old" ] || fail "it went with Homebrew's copy"
brew install riftdoor/test/riftdoor >/dev/null
sudo riftdoor install
up "it doesn't run after an update"
[ "$(pid)" != "$old" ] || fail "the old version still runs after an update"
sudo riftdoor uninstall
[ -z "$(pid)" ] || fail "it still runs after uninstall"
if [ -e $own ] || [ -e /Library/LaunchDaemons/com.riftdoor.plist ]; then fail "uninstall left something"; fi
echo "all passed"
