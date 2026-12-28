#!/bin/sh
# Prints the Scoop manifest for a release from its SHA256SUMS. publish.sh puts it in backmeupplz/scoop-bucket as
# bucket/riftdoor.json.
#   packaging/scoop.sh 0.1.3 SHA256SUMS
set -eu
url=https://github.com/backmeupplz/riftdoor/releases/download/v$1
x64=$(grep ' riftdoor-x86_64-pc-windows-gnu.tar.gz$' "$2" | cut -d' ' -f1 | grep .)
arm=$(grep ' riftdoor-aarch64-pc-windows-gnullvm.tar.gz$' "$2" | cut -d' ' -f1 | grep .)
cat <<JSON
{
    "version": "$1",
    "description": "Post-quantum private network for all your devices",
    "homepage": "https://riftdoor.com",
    "license": "MIT",
    "notes": [
        "Join your network, then have Riftdoor run in the background, in a terminal opened as administrator:",
        "  riftdoor signup    (or: riftdoor login)",
        "  riftdoor install",
        "It runs its own copy, so run the second one again after an update, and 'riftdoor uninstall' before you uninstall this."
    ],
    "architecture": {
        "64bit": {
            "url": "$url/riftdoor-x86_64-pc-windows-gnu.tar.gz",
            "hash": "$x64"
        },
        "arm64": {
            "url": "$url/riftdoor-aarch64-pc-windows-gnullvm.tar.gz",
            "hash": "$arm"
        }
    },
    "bin": "riftdoor.exe"
}
JSON
