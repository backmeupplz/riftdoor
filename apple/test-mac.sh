#!/bin/sh
# Runs the Mac app and its real tunnel against a real server and devices: apple/test-mac.sh VM [SCREENSHOT.png]
# macOS starts only a tunnel that Apple's certificate vouches for, so this takes the app that apple/release.sh has built, and
# CI can't do it. And it cuts the internet connection of the Mac it runs on, hence a virtual machine: a running one of
# tart's with Xcode, somebody logged in, no System Integrity Protection, and the boot argument amfi_get_out_of_my_way=1,
# or it would have to be one of the team's registered devices.
set -eu
cd "$(dirname "$0")/.."
vm=$1 stage=$(mktemp -d) products=apple/build/dd/Build/Products
trap 'rm -r "$stage"' EXIT
xcodebuild -quiet -project apple/Riftdoor.xcodeproj -scheme Riftdoor -destination "platform=macOS,arch=arm64" -derivedDataPath apple/build/dd \
  build-for-testing CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY=- CODE_SIGN_ENTITLEMENTS=
mkdir "$stage/Debug"
ditto $products/Debug/Tests-Runner.app "$stage/Debug/Tests-Runner.app"
codesign -f -s - "$stage/Debug/Tests-Runner.app" # out of the sandbox, to run ping
ditto apple/build/release/mac/Riftdoor.app "$stage/Debug/Riftdoor.app"
cp $products/*macosx*.xctestrun "$stage/tests.xctestrun"
cp "$(cargo test --locked --test network --no-run --message-format=json | sed -n 's/.*"executable":"\([^"]*network-[^"]*\)".*/\1/p')" "$stage/network"
tar cz -C "$stage" . | tart exec -i "$vm" sh -c 'rm -rf ~/riftdoor-test && mkdir ~/riftdoor-test && tar xz -C ~/riftdoor-test'
tart exec -i "$vm" sh <<'END'
cd ~/riftdoor-test
pkill -x Riftdoor
rm -rf ~/"Library/Group Containers/ACWP4F58HZ.com.borodutch.riftdoor/riftdoor" # whoever a failed run left signed in
./network --ignored --nocapture --exact a_network_for_apps >network.log 2>&1 &
trap "kill $!" EXIT
until url=$(sed -n 's/^ready: //p' network.log) && [ -n "$url" ]; do sleep 1; done
TEST_RUNNER_SERVER=$url TEST_RUNNER_SHOTS=$PWD xcodebuild -destination platform=macOS,arch=arm64 -xctestrun tests.xctestrun test-without-building
END
[ -z "${2:-}" ] || tart exec "$vm" sh -c 'cat ~/riftdoor-test/mac.png' >"$2"
