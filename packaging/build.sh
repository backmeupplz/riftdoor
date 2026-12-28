#!/bin/sh
# Builds riftdoor for each TARGET on an x86-64 Linux machine and packs DIST/riftdoor-TARGET.tar.gz, the .deb and .rpm of
# the Linux ones (packages.sh), and SHA256SUMS. The target "android" is the app, as DIST/riftdoor-unsigned.apk and .aab:
# it takes a JDK and Android's SDK and NDK. zig is the C compiler and linker for the others. rustup, zig and
# cargo-zigbuild are pinned by checksum here, Rust by RUST.
#   RUST=1.100.1 packaging/build.sh dist x86_64-unknown-linux-musl aarch64-apple-darwin
set -eu
dist=$1; shift
tools=$(mktemp -d)
trap 'rm -rf "$tools"' EXIT
get() { curl -fsSL --retry 3 -o "$tools/$1" "$3"; echo "$2  $tools/$1" | sha256sum -c -; }
get rustup-init dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13 https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-unknown-linux-gnu/rustup-init
get zig.tar.xz 3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a https://ziglang.org/download/0.17.1/zig-x86_64-linux-0.17.1.tar.xz
get zigbuild.tar.xz f9cc0d0a3d055ff276f097bf5fe0c879c674f27f1bd815fced4bdb0937264cb8 https://github.com/rust-cross/cargo-zigbuild/releases/download/v0.25.0/cargo-zigbuild-x86_64-unknown-linux-musl.tar.xz
export CARGO_HOME="$tools/cargo" RUSTUP_HOME="$tools/rustup" PATH="$tools/cargo/bin:$tools/zig:$PATH"
chmod +x "$tools/rustup-init"
"$tools/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$RUST"
mkdir "$tools/zig"
tar -xJf "$tools/zig.tar.xz" -C "$tools/zig" --strip-components 1
tar -xJf "$tools/zigbuild.tar.xz" -C "$tools/cargo/bin" --strip-components 1 cargo-zigbuild-x86_64-unknown-linux-musl/cargo-zigbuild
mkdir -p "$dist"
for t in "$@"; do
  if [ "$t" = android ]; then
    packaging/phone.sh android
    android/gradlew -p android --no-daemon assembleRelease bundleRelease
    cp android/build/outputs/apk/release/riftdoor-release-unsigned.apk "$dist/riftdoor-unsigned.apk"
    cp android/build/outputs/bundle/release/riftdoor-release.aab "$dist/riftdoor-unsigned.aab"
    [ "$(unzip -l "$dist/riftdoor-unsigned.apk" | grep -c 'lib/.*/libriftdoor.so')" = 3 ]
    continue
  fi
  rustup target add "$t"
  # Stripped by the linker: stripping a Mac binary afterwards would break the signature Apple's chips insist on.
  bin=riftdoor flags="-C link-arg=-s"
  case $t in *-windows-*) bin=riftdoor.exe ;; esac
  case $t in *-gnullvm) flags="$flags -C link-arg=-lunwind" ;; esac # zig's, which Rust expects its own linker to bring
  CARGO_PROFILE_RELEASE_STRIP=none RUSTFLAGS="$flags" cargo zigbuild --locked --release --target "$t"
  tar -czf "$dist/riftdoor-$t.tar.gz" -C "target/$t/release" $bin
  ls -l "target/$t/release/$bin"
done
"$(dirname "$0")/packages.sh" "$dist" "$@"
(cd "$dist" && sha256sum riftdoor-* > SHA256SUMS && cat SHA256SUMS)
# The packages hold what was built for Linux, and it runs.
for d in amd64:x86_64-unknown-linux-musl arm64:aarch64-unknown-linux-musl armhf:armv7-unknown-linux-musleabihf; do
  case " $* " in *" ${d#*:} "*) ;; *) continue ;; esac
  dpkg-deb --fsys-tarfile "$dist"/riftdoor-*-"${d%%:*}.deb" | tar -xO ./usr/bin/riftdoor | cmp - "target/${d#*:}/release/riftdoor"
done
case " $* " in *" x86_64-unknown-linux-musl "*) target/x86_64-unknown-linux-musl/release/riftdoor version ;; esac
