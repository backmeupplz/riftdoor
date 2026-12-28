#!/bin/sh
# Waits up to 100 minutes for a release to be signed (sign.sh), and downloads its SHA256SUMS here if that was with the
# release key (docs/install) and for this tag, and then the files in it that match PATTERN.
#   packaging/signed.sh https://github.com/backmeupplz/riftdoor/releases/download/v0.1.1 [PATTERN]
set -eu
i=0
until curl -fsSL -o SHA256SUMS.sig "$1/SHA256SUMS.sig" 2>/dev/null; do
  i=$((i + 1))
  [ $i -lt 200 ] || { echo "there's no signed release at $1" >&2; exit 1; }
  [ $i -gt 1 ] || echo "waiting for the signed release at $1" >&2
  sleep 30
done
curl -fsSL --retry 3 -o SHA256SUMS "$1/SHA256SUMS"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "release@riftdoor.com $(sed -n "s/^key='\(.*\)'$/\1/p" "$(dirname "$0")/../docs/install")" > "$tmp/signers"
ssh-keygen -Y verify -f "$tmp/signers" -I release@riftdoor.com -n riftdoor-release -s SHA256SUMS.sig < SHA256SUMS
# An older release's files are signed too, but the packages have their version in the name.
grep -qF " riftdoor-${1##*/v}-amd64.deb" SHA256SUMS || { echo "these are the files of another release than ${1##*/}" >&2; exit 1; }
[ $# -gt 1 ] || exit 0
grep -E "$2" SHA256SUMS > "$tmp/wanted"
for f in $(cut -d' ' -f3 "$tmp/wanted"); do curl -fsSL --retry 3 -O "$1/$f"; done
shasum -a 256 -c "$tmp/wanted"
