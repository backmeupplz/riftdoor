#!/bin/sh
# Signs a release after CI has built it, on a maintainer's machine, so that the release key is never where a workflow, a
# dependency or a pull request could get at it. Everything that publishes a release waits for this signature. The Android
# app is signed first, by a key of its own, which every update of an installed app needs. That takes a JDK and Android's
# build tools, in ANDROID_HOME. packaging/publish.sh comes next. GitHub's copy, which that needs, waits 100 minutes from
# the tag: after that, run the mirror's "Mirror release" workflow again.
#   RELEASE_SIGNING_KEY=<base64 of the OpenSSH private key> ANDROID_KEYSTORE=<base64 of the PKCS12 file> \
#   ANDROID_PASSWORD=<of that file> packaging/sign.sh v0.3.1
set -eu
: "$RELEASE_SIGNING_KEY" "$ANDROID_KEYSTORE" "$ANDROID_PASSWORD"
for tools in "$ANDROID_HOME"/build-tools/*/; do :; done
tag=$1 repo=backmeupplz/riftdoor
cd "$(dirname "$0")/.."
fail() { echo "$*, so nothing was signed" >&2; exit 1; }
git fetch -q origin main
git fetch -q origin "refs/tags/$tag:refs/tags/$tag"
git merge-base --is-ancestor "$tag^{commit}" origin/main || fail "$tag isn't on main"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
from="https://git.borodutch.com/$repo/releases/download/$tag"
! curl -fsSL -o /dev/null "$from/SHA256SUMS.sig" 2>/dev/null || fail "$tag is signed already"
i=0
until curl -fsSL -o "$tmp/unsigned" "$from/SHA256SUMS.unsigned" 2>/dev/null; do
  i=$((i + 1))
  [ $i -lt 120 ] || fail "CI didn't build $tag"
  sleep 30
done
sum() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
# The names become paths here before anything vouches for them, and the packages' have the version.
for f in $(cut -d' ' -f3 "$tmp/unsigned"); do
  case $f in
    */*) fail "SHA256SUMS.unsigned has a path in it" ;;
    riftdoor-*.tar.gz | "riftdoor-${tag#v}-"*.deb | "riftdoor-${tag#v}-"*.rpm | riftdoor-unsigned.apk | riftdoor-unsigned.aab)
      curl -fsSL --retry 3 -o "$tmp/$f" "$from/$f" ;;
    *) fail "SHA256SUMS.unsigned has a file that isn't $tag's: $f" ;;
  esac
done
(cd "$tmp" && sum -c unsigned) || fail "the files don't match what CI built"
# Each archive holds the version it says it does. The ones for other machines are searched for it.
for f in "$tmp"/riftdoor-*.tar.gz; do
  tar -xzOf "$f" | LC_ALL=C grep -qaF "${tag#v}" || fail "$(basename "$f") isn't $tag"
done
"$tools/aapt2" dump badging "$tmp/riftdoor-unsigned.apk" | grep -qF "versionName='${tag#v}'" || fail "riftdoor.apk isn't $tag"
(umask 077 && printf %s "$ANDROID_KEYSTORE" | base64 -d > "$tmp/android.p12")
# Nothing in the file moves but the signature, so that F-Droid can put it on its own build. Android 8 doesn't need v1's.
"$tools/apksigner" sign --ks "$tmp/android.p12" --ks-pass env:ANDROID_PASSWORD --v1-signing-enabled false --v4-signing-enabled false \
  --alignment-preserved true --out "$tmp/riftdoor.apk" "$tmp/riftdoor-unsigned.apk"
"$tools/apksigner" verify --print-certs "$tmp/riftdoor.apk" | grep -q 'SHA-256 digest: 0793cd96079bf2b678f7c5e4da1ff142556c5bf49179c307ee7485a772efa38d$' ||
  fail "that isn't the key that installed apps know"
jarsigner -keystore "$tmp/android.p12" -storepass:env ANDROID_PASSWORD -signedjar "$tmp/riftdoor.aab" "$tmp/riftdoor-unsigned.aab" riftdoor >/dev/null
(cd "$tmp" && sum riftdoor-*.tar.gz riftdoor-*.deb riftdoor-*.rpm riftdoor.apk riftdoor.aab > SHA256SUMS)
(umask 077 && printf %s "$RELEASE_SIGNING_KEY" | base64 -d > "$tmp/key")
ssh-keygen -Y sign -q -f "$tmp/key" -n riftdoor-release "$tmp/SHA256SUMS"
echo "release@riftdoor.com $(sed -n "s/^key='\(.*\)'$/\1/p" docs/install)" > "$tmp/signers"
ssh-keygen -Y verify -f "$tmp/signers" -I release@riftdoor.com -n riftdoor-release -s "$tmp/SHA256SUMS.sig" < "$tmp/SHA256SUMS"
curl -fsSL "$from/SHA256SUMS.unsigned" | cmp - "$tmp/unsigned" || fail "CI replaced the files meanwhile"
# The signature last: until it's there, this can run again.
for f in riftdoor.apk riftdoor.aab SHA256SUMS SHA256SUMS.sig; do
  tea release assets delete --confirm --repo "$repo" "$tag" $f >/dev/null 2>&1 || true # from a run that didn't finish
  tea release assets create --repo "$repo" "$tag" "$tmp/$f"
done
tea release assets delete --confirm --repo "$repo" "$tag" riftdoor-unsigned.apk riftdoor-unsigned.aab SHA256SUMS.unsigned ||
  echo "$tag is signed, but delete its *unsigned* files by hand" >&2
