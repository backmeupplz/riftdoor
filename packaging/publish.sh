#!/usr/bin/env bash
# Puts a signed release into the package managers. Run it after sign.sh, on a maintainer's machine too: whoever has these
# keys decides what people install. Safe to run again, and an older release never replaces a newer one.
#   FJ_TOKEN=... AUR_SSH_PRIVATE_KEY=... packaging/publish.sh v0.1.2
#
#   apt, dnf  the registries of backmeupplz on git.borodutch.com. FJ_TOKEN needs write:package there. They are in a
#             distribution and a group of their own, called riftdoor, since apt refuses one distribution set up twice with
#             two keyrings, as it would be for someone who also has another project's packages from there.
#   Homebrew  Formula/riftdoor.rb in backmeupplz/homebrew-tap, pushed with your own git login
#   Scoop     bucket/riftdoor.json in backmeupplz/scoop-bucket, pushed the same way
#   AUR       riftdoor-bin, once it has built, installed and run in a container (needs Docker)
# Homebrew, Scoop and the AUR download from GitHub, so they wait for the mirror's workflow. Nix builds from flake.nix, which needs
# nothing at a release.
set -euo pipefail
: "$FJ_TOKEN" "$AUR_SSH_PRIVATE_KEY"
tag=$1 version=${1#v} forge=https://git.borodutch.com
here=$(cd "$(dirname "$0")" && pwd)
export GIT_AUTHOR_NAME=Riftdoor GIT_AUTHOR_EMAIL=support@borodutch.com GIT_COMMITTER_NAME=Riftdoor GIT_COMMITTER_EMAIL=support@borodutch.com
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir dist github pkg

(cd dist && "$here/signed.sh" "$forge/backmeupplz/riftdoor/releases/download/$tag" '[.](deb|rpm)$')
put() { # file path
  code=$(curl -sS --retry 3 -o /dev/null -w '%{http_code}' -H @- -T "$1" "$forge/api/packages/backmeupplz/$2" <<< "Authorization: token $FJ_TOKEN")
  case $code in
    201) echo "uploaded $1" ;;
    409) echo "$1 is there already" ;;
    *) echo "uploading $1 got HTTP $code" >&2; return 1 ;;
  esac
}
for f in dist/*.deb; do put "$f" debian/pool/riftdoor/main/upload; done
for f in dist/*.rpm; do put "$f" rpm/riftdoor/upload; done

(cd github && "$here/signed.sh" "https://github.com/backmeupplz/riftdoor/releases/download/$tag")
push() { # repository, its branch, the version it has, files
  if [ "$(printf '%s\n' "$3" "$version" | sort -V | tail -n 1)" != "$version" ]; then echo "$1 has $3 already"; return; fi
  git -C "$1" add "${@:4}"
  if git -C "$1" diff --cached --quiet; then echo "$1 has $version already"; return; fi
  git -C "$1" commit -q -m "riftdoor $version"
  git -C "$1" push -q origin "HEAD:$2"
  echo "$1 has $version now"
}
git clone -q --depth 1 "$forge/backmeupplz/homebrew-tap.git" tap
old=$(sed -n 's/^  version "\(.*\)"$/\1/p' tap/Formula/riftdoor.rb 2>/dev/null || true)
"$here/homebrew.sh" "$version" github/SHA256SUMS > tap/Formula/riftdoor.rb
push tap main "$old" Formula/riftdoor.rb
git clone -q --depth 1 "$forge/backmeupplz/scoop-bucket.git" bucket
old=$(sed -n 's/^    "version": "\(.*\)",$/\1/p' bucket/bucket/riftdoor.json 2>/dev/null || true)
"$here/scoop.sh" "$version" github/SHA256SUMS > bucket/bucket/riftdoor.json
push bucket main "$old" bucket/riftdoor.json

"$here/aur/pkgbuild.sh" "$version" github/SHA256SUMS > pkg/PKGBUILD
docker run --rm --platform linux/amd64 -e "VERSION=$version" -v "$work/pkg/PKGBUILD:/PKGBUILD:ro" \
  archlinux:latest@sha256:ff915a70e9b20e35d4bd0b596df4d5955ad252c3df03b9fcc8f71890ea5ae334 sh -euc '
    { pacman -Syu --disable-sandbox --noconfirm --needed base-devel
      useradd -m builder && cd /home/builder
      install -o builder -m 644 /PKGBUILD PKGBUILD
      su builder -c "makepkg --noconfirm --nodeps"
      pacman -U --noconfirm ./*.pkg.tar.zst
      [ "$(riftdoor version)" = "riftdoor $VERSION" ]; } >&2
    su builder -c "makepkg --printsrcinfo"' > pkg/.SRCINFO
printf '%s\n' "$AUR_SSH_PRIVATE_KEY" > key
echo 'aur.archlinux.org ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEuBKrPzbawxA/k2g6NcyV5jmqwJ2s+zpgZGZ7tpLIcN' > known_hosts
export GIT_SSH_COMMAND="ssh -i '$work/key' -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile='$work/known_hosts'"
git clone -q ssh://aur@aur.archlinux.org/riftdoor-bin.git aur
old=$(sed -n 's/^pkgver=//p' aur/PKGBUILD 2>/dev/null || true) # none in a new package
cp pkg/PKGBUILD pkg/.SRCINFO aur/
push aur master "$old" PKGBUILD .SRCINFO
