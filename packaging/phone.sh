#!/bin/sh
# Builds the library for phone apps (include/riftdoor.h) with the Rust that is installed.
#   packaging/phone.sh ios DIST       DIST/Riftdoor.xcframework, for iPhones, iPads, their simulators and Macs. Needs Xcode.
#   packaging/phone.sh android DIST   DIST/jniLibs/ABI/libriftdoor.so. Needs the NDK, in ANDROID_NDK_HOME.
set -eu
dist=$2
mkdir -p "$dist"
build() { # crate type, target
  rustup target add "$2" 2>/dev/null || true # a Rust that isn't rustup's brings its own
  cargo rustc --locked --release --lib --crate-type "$1" --target "$2"
}
case $1 in
ios)
  export IPHONEOS_DEPLOYMENT_TARGET=17.0 MACOSX_DEPLOYMENT_TARGET=14.0
  headers=$dist/include
  mkdir -p "$headers" && cp include/riftdoor.h "$headers"
  echo 'module CRiftdoor { header "riftdoor.h" export * }' >"$headers/module.modulemap"
  set --
  for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin; do
    build staticlib $t
    set -- "$@" -library "target/$t/release/libriftdoor.a" -headers "$headers"
  done
  rm -rf "$dist/Riftdoor.xcframework"
  xcodebuild -create-xcframework "$@" -output "$dist/Riftdoor.xcframework"
  ;;
android)
  for bin in "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin; do :; done
  for t in aarch64-linux-android:arm64-v8a armv7-linux-androideabi:armeabi-v7a x86_64-linux-android:x86_64; do
    abi=${t#*:} t=${t%:*}
    cc=$bin/$(echo "$t" | sed 's/^armv7-/armv7a-/')26-clang # Android 8
    name=$(echo "$t" | tr - _)
    export "CC_$name=$cc" "AR_$name=$bin/llvm-ar"
    name=$(echo "$name" | tr '[:lower:]' '[:upper:]')
    # Pages of 16 KB, which newer phones have and Google Play asks for.
    export "CARGO_TARGET_${name}_LINKER=$cc" \
      "CARGO_TARGET_${name}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-soname,libriftdoor.so"
    build cdylib "$t"
    mkdir -p "$dist/jniLibs/$abi" && cp "target/$t/release/libriftdoor.so" "$dist/jniLibs/$abi/"
  done
  ls -l "$dist"/jniLibs/*/*.so
  ;;
esac
