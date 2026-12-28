#!/bin/sh
# Makes DIST/riftdoor-VERSION-ARCH.deb and .rpm from each DIST/riftdoor-TARGET.tar.gz of a Linux TARGET, with nfpm, on an
# x86-64 or ARM64 Linux machine. The version is Cargo.toml's.
#   packaging/packages.sh dist x86_64-unknown-linux-musl aarch64-unknown-linux-musl
set -eu
dist=$(cd "$1" && pwd); shift
here=$(cd "$(dirname "$0")" && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/../Cargo.toml" | head -1)
export VERSION
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
case $(uname -m) in
  x86_64) nfpm=x86_64 sum=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15 ;;
  aarch64) nfpm=arm64 sum=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde ;;
esac
curl -fsSL --retry 3 -o "$work/nfpm.tar.gz" "https://github.com/goreleaser/nfpm/releases/download/v2.49.2/nfpm_2.49.2_Linux_$nfpm.tar.gz"
echo "$sum  $work/nfpm.tar.gz" | sha256sum -c - >&2
tar -xzf "$work/nfpm.tar.gz" -C "$work" nfpm
cp "$here/nfpm.yaml" "$here/riftdoor.service" "$here/postinstall.sh" "$here/preremove.sh" "$here/../LICENSE" "$work"
cd "$work"
for t in "$@"; do
  case $t in
    x86_64-*linux*) ARCH=amd64 deb=amd64 rpm=x86_64 ;;
    aarch64-*linux*) ARCH=arm64 deb=arm64 rpm=aarch64 ;;
    armv7-*linux*) ARCH=arm7 deb=armhf rpm= ;; # no RPM distribution is left for it
    *) continue ;;
  esac
  export ARCH
  tar -xzf "$dist/riftdoor-$t.tar.gz" riftdoor
  ./nfpm package -p deb -t "$dist/riftdoor-$VERSION-$deb.deb"
  [ -z "$rpm" ] || ./nfpm package -p rpm -t "$dist/riftdoor-$VERSION-$rpm.rpm"
done
