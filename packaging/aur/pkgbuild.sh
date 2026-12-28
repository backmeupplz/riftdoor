#!/bin/sh
# Prints the PKGBUILD of the AUR package riftdoor-bin for a release, from its SHA256SUMS:
#   packaging/aur/pkgbuild.sh 0.1.1 SHA256SUMS
set -eu
sum() { grep " riftdoor-$version-$1.deb\$" "$sums" | cut -d' ' -f1 | grep .; }
version=$1 sums=$2
amd64=$(sum amd64)
arm64=$(sum arm64)
armhf=$(sum armhf)
sed "s/@VERSION@/$version/; s/@amd64@/$amd64/; s/@arm64@/$arm64/; s/@armhf@/$armhf/" "$(dirname "$0")/PKGBUILD"
