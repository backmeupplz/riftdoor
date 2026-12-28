#!/bin/sh
# Builds the library for phone apps (include/riftdoor.h) with the Rust that is installed.
#   packaging/phone.sh ios DIST       DIST/Riftdoor.xcframework, for iPhones, iPads, their simulators and Macs. Needs Xcode
#                                     and rustup's Rust.
#   packaging/phone.sh android        android/build/jniLibs/ABI/libriftdoor.so, with android/src/main/jni in it. Needs the
#                                     NDK, in ANDROID_NDK_HOME.
set -eu
cd "$(dirname "$0")/.."
build() { # crate type, target
  rustup target add "$2" 2>/dev/null || true # a Rust that isn't rustup's brings its own
  cargo rustc --locked --release --lib --crate-type "$1" --target "$2"
}
case $1 in
ios)
  dist=$2
  export IPHONEOS_DEPLOYMENT_TARGET=17.0 MACOSX_DEPLOYMENT_TARGET=15.0 # as in apple/Riftdoor.xcodeproj
  headers=$dist/include
  mkdir -p "$headers" && cp include/riftdoor.h "$headers"
  echo 'module CRiftdoor { header "riftdoor.h" export * }' >"$headers/module.modulemap"
  set --
  for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin; do
    build staticlib $t
    [ $t = x86_64-apple-darwin ] || set -- "$@" -library "$dist/$t/libriftdoor.a" -headers "$headers"
    mkdir -p "$dist/$t" && cp "target/$t/release/libriftdoor.a" "$dist/$t/"
  done
  # One library for both kinds of Mac.
  lipo -create "$dist"/*-apple-darwin/libriftdoor.a -output "$dist/libriftdoor.a"
  mv "$dist/libriftdoor.a" "$dist/aarch64-apple-darwin/"
  rm -rf "$dist/Riftdoor.xcframework"
  xcodebuild -create-xcframework "$@" -output "$dist/Riftdoor.xcframework"
  ;;
android)
  for bin in "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin; do :; done
  # The same file wherever it's built, so that F-Droid can check ours: no folder of this machine is named in it.
  cargo=${CARGO_HOME:-$HOME/.cargo} rust=/rustc/$(rustc -vV | sed -n 's/^commit-hash: //p')
  export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$cargo=cargo --remap-path-prefix=$(rustc --print sysroot)/lib/rustlib/src/rust=$rust"
  for t in aarch64-linux-android:arm64-v8a armv7-linux-androideabi:armeabi-v7a x86_64-linux-android:x86_64; do
    abi=${t#*:} t=${t%:*}
    cc=$bin/$(echo "$t" | sed 's/^armv7-/armv7a-/')26-clang # Android 8
    name=$(echo "$t" | tr - _)
    export "CC_$name=$cc" "AR_$name=$bin/llvm-ar" "CFLAGS_$name=-ffile-prefix-map=$PWD=. -ffile-prefix-map=$cargo=cargo"
    name=$(echo "$name" | tr '[:lower:]' '[:upper:]')
    export "CARGO_TARGET_${name}_LINKER=$cc" # for boringtun, which is a library of its own too
    build staticlib "$t"
    lib=android/build/jniLibs/$abi
    mkdir -p "$lib"
    # Only what JNIEXPORT marks is seen from outside. Pages of 16 KB, which newer phones have and Google Play asks for.
    "$cc" -shared -Os -Wall -Wextra -Werror -fvisibility=hidden -Iinclude -o "$lib/libriftdoor.so" android/src/main/jni/riftdoor.c \
      "target/$t/release/libriftdoor.a" -lm -Wl,--no-undefined,--gc-sections,--exclude-libs,ALL,-s,-z,max-page-size=16384,-soname,libriftdoor.so
  done
  ls -l android/build/jniLibs/*/*.so
  ;;
esac
