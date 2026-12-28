#!/bin/sh
# Runs the app in a simulator against a real server and devices: apple/test.sh UDID [FOLDER FOR SCREENSHOTS]
# Needs apple/build/Riftdoor.xcframework (packaging/phone.sh ios apple/build).
set -eu
cd "$(dirname "$0")/.."
. apple/network.sh
xcrun simctl bootstatus "$1" -b >/dev/null
xcrun simctl uninstall "$1" com.borodutch.riftdoor # and whoever was signed in
xcrun simctl spawn "$1" defaults write com.apple.WebUI AutoFillPasswords -bool NO # or the system fills in ones of its own
TEST_RUNNER_SERVER=$url TEST_RUNNER_MAIL=$log TEST_RUNNER_SHOTS=${2:-} xcodebuild -project apple/Riftdoor.xcodeproj -scheme Riftdoor \
  -destination "id=$1" -derivedDataPath apple/build/dd test
