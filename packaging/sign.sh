#!/bin/sh
# Signs a release after CI has built it, on a maintainer's machine, so that the release key is never where a workflow, a
# dependency or a pull request could get at it. Everything that publishes a release waits for this signature.
# packaging/publish.sh comes next. GitHub's copy, which that needs, waits 100 minutes from the tag: after that, run the
# mirror's "Mirror release" workflow again.
#   RELEASE_SIGNING_KEY=<base64 of the OpenSSH private key> packaging/sign.sh v0.1.1
set -eu
tag=$1 repo=backmeupplz/riftdoor
cd "$(dirname "$0")/.."
fail() { echo "$*, so nothing was signed" >&2; exit 1; }
git fetch -q origin main
git fetch -q origin "refs/tags/$tag:refs/tags/$tag"
git merge-base --is-ancestor "$tag^{commit}" origin/main || fail "$tag isn't on main"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
from="https://git.borodutch.com/$repo/releases/download/$tag"
i=0
until curl -fsSL -o "$tmp/SHA256SUMS" "$from/SHA256SUMS" 2>/dev/null; do
  i=$((i + 1))
  [ $i -lt 120 ] || fail "CI didn't build $tag"
  sleep 30
done
# The names become paths here before anything vouches for them, and the packages' have the version.
for f in $(cut -d' ' -f3 "$tmp/SHA256SUMS"); do
  case $f in
    */*) fail "SHA256SUMS has a path in it" ;;
    riftdoor-*.tar.gz | "riftdoor-${tag#v}-"*.deb | "riftdoor-${tag#v}-"*.rpm) curl -fsSL --retry 3 -o "$tmp/$f" "$from/$f" ;;
    *) fail "SHA256SUMS has a file that isn't $tag's: $f" ;;
  esac
done
(cd "$tmp" && if command -v sha256sum >/dev/null; then sha256sum -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS; fi) || fail "the files don't match SHA256SUMS"
# Each archive holds the version it says it does. The ones for other machines are searched for it.
for f in "$tmp"/riftdoor-*.tar.gz; do
  tar -xzOf "$f" | LC_ALL=C grep -qaF "${tag#v}" || fail "$(basename "$f") isn't $tag"
done
(umask 077 && printf %s "$RELEASE_SIGNING_KEY" | base64 -d > "$tmp/key")
ssh-keygen -Y sign -q -f "$tmp/key" -n riftdoor-release "$tmp/SHA256SUMS"
echo "release@riftdoor.com $(sed -n "s/^key='\(.*\)'$/\1/p" docs/install)" > "$tmp/signers"
ssh-keygen -Y verify -f "$tmp/signers" -I release@riftdoor.com -n riftdoor-release -s "$tmp/SHA256SUMS.sig" < "$tmp/SHA256SUMS"
curl -fsSL "$from/SHA256SUMS" | cmp - "$tmp/SHA256SUMS" || fail "CI replaced the files meanwhile"
tea release assets create --repo "$repo" "$tag" "$tmp/SHA256SUMS.sig"
