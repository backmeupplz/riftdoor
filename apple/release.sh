#!/bin/sh
# The iPhone, iPad and Mac app, signed in Apple's cloud with an App Store Connect API key. It runs on a maintainer's Mac, so
# CI has no key. Needs Xcode and rustup's Rust.
#   apple/release.sh           development builds for the team's registered devices: apple/build/release/ios/Riftdoor.ipa and
#                              apple/build/release/mac/Riftdoor.app
#   apple/release.sh upload    uploads both to App Store Connect, for TestFlight and App Review. From main only.
# The version is Cargo.toml's and the build number is the number of commits, which only grows on main.
set -eu
cd "$(dirname "$0")/.."
key_id=${ASC_KEY_ID:-3FT23S9NSM}
issuer=${ASC_ISSUER_ID:-a18f42ff-6c44-410c-badf-50b11de8dbb8}
key=${ASC_KEY_PATH:-$HOME/.appstoreconnect/private_keys/AuthKey_$key_id.p8}
team=ACWP4F58HZ
id=com.borodutch.riftdoor
method=debugging destination=export
if [ "${1:-}" = upload ]; then
  method=app-store-connect destination=upload
  git fetch -q origin main && git merge-base --is-ancestor HEAD origin/main && [ -z "$(git status --porcelain)" ] ||
    { echo "upload builds only a clean checkout of what's on main" >&2; exit 1; }
fi
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
build=$(git rev-list --count HEAD)
out=$PWD/apple/build/release
rm -rf "$out"
mkdir -p "$out/home"
packaging/phone.sh ios apple/build

# An empty home folder has no keychain, so Xcode signs in the cloud. And it takes every variable for a build setting.
x() { env -i HOME="$out/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="${TMPDIR:-/tmp}" xcodebuild -quiet "$@"; }
# Signed by nobody in particular, only to say which entitlements the real signature is to have.
sign() { # bundle, its id, entitlements, key of the id in them, options
  entitlements=$out/$2.$3
  cp "apple/$3" "$entitlements"
  /usr/libexec/PlistBuddy -c "Add :$4 string $team.$2" -c "Add :com.apple.developer.team-identifier string $team" "$entitlements"
  codesign -f -s - ${5:-} --entitlements "$entitlements" "$1"
}
for os in ios mac; do
  archive=$out/$os.xcarchive app=$out/$os.xcarchive/Products/Applications/Riftdoor.app
  case $os in
  ios) platform=iOS entitled=iOS.entitlements tunnel=iOS.entitlements name=application-identifier options= plugins=$app/PlugIns ;;
  mac) platform=macOS entitled=Mac.entitlements tunnel=MacTunnel.entitlements name=com.apple.application-identifier options="-o runtime" plugins=$app/Contents/PlugIns ;;
  esac
  x archive -project apple/Riftdoor.xcodeproj -scheme Riftdoor -destination "generic/platform=$platform" -archivePath "$archive" \
    -derivedDataPath "$out/dd" CODE_SIGNING_ALLOWED=NO MARKETING_VERSION="$version" CURRENT_PROJECT_VERSION="$build"
  sign "$plugins/Tunnel.appex" $id.tunnel $tunnel $name "$options"
  sign "$app" $id $entitled $name "$options"
  plutil -create xml1 "$out/export.plist"
  for kv in "method $method" "destination $destination" "teamID $team" "signingStyle automatic"; do
    plutil -insert "${kv% *}" -string "${kv#* }" "$out/export.plist"
  done
  plutil -insert manageAppVersionAndBuildNumber -bool NO "$out/export.plist"
  x -exportArchive -archivePath "$archive" -exportOptionsPlist "$out/export.plist" -exportPath "$out/$os" \
    -allowProvisioningUpdates -authenticationKeyPath "$key" -authenticationKeyID "$key_id" -authenticationKeyIssuerID "$issuer"
done
echo "Riftdoor $version ($build): $out"
