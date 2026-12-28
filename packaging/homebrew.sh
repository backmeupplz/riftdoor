#!/bin/sh
# Prints the Homebrew formula for a release from its SHA256SUMS. publish.sh puts it in backmeupplz/homebrew-tap as
# Formula/riftdoor.rb. Only for Macs: on Linux, sudo doesn't find what Homebrew installs.
#   packaging/homebrew.sh 0.1.1 SHA256SUMS
set -eu
url=https://github.com/backmeupplz/riftdoor/releases/download/v$1
arm=$(grep ' riftdoor-aarch64-apple-darwin.tar.gz$' "$2" | cut -d' ' -f1 | grep .)
intel=$(grep ' riftdoor-x86_64-apple-darwin.tar.gz$' "$2" | cut -d' ' -f1 | grep .)
cat <<RB
class Riftdoor < Formula
  desc "Post-quantum private network for all your devices"
  homepage "https://riftdoor.com"
  version "$1"
  license "MIT"

  depends_on :macos

  on_macos do
    on_arm do
      url "$url/riftdoor-aarch64-apple-darwin.tar.gz"
      sha256 "$arm"
    end
    on_intel do
      url "$url/riftdoor-x86_64-apple-darwin.tar.gz"
      sha256 "$intel"
    end
  end

  def install
    bin.install "riftdoor"
  end

  def caveats
    <<~EOS
      Join your network, then have Riftdoor run in the background:
        sudo riftdoor signup    (or: sudo riftdoor login)
        sudo riftdoor install
      It runs its own copy, so run the second one again after an update, and
      \`sudo riftdoor uninstall\` before you uninstall this.
    EOS
  end

  test do
    assert_equal "riftdoor #{version}", shell_output("#{bin}/riftdoor version").strip
  end
end
RB
