#!/bin/sh
# Builds the Rust core (crates/ffi) for the iOS app: PatinaKit/Frameworks/PatinaCoreFFI.xcframework
# (iPhone, the simulator on Apple silicon, and macOS for `swift test`) and its Swift bindings in
# PatinaKit/Sources/PatinaFFI. Both are generated, so git ignores them; run this after cloning
# and after changing crates/ffi or the core.
#
#   ios/build-core.sh            # release build
#   PROFILE=dev ios/build-core.sh  # faster to build, slower to run
#
# Needs Xcode and rustup (it adds the targets).
set -eu

cd "$(dirname "$0")/.."
root=$(pwd)
profile=${PROFILE:-ios}
dir=$profile
[ "$profile" = dev ] && dir=debug
targets="aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin"
kit="$root/ios/PatinaKit"
out="$kit/Frameworks"
work="$root/target/ios-core"

# Match the app and package minimums (iOS 18, macOS 15). Without these the iOS dylib links for
# iOS 10 and misses symbols that aws-lc's objects need.
export IPHONEOS_DEPLOYMENT_TARGET=${IPHONEOS_DEPLOYMENT_TARGET:-18.0}
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-15.0}

rustup target add $targets >/dev/null
for t in $targets; do
  cargo build -p patina-ffi --lib --locked --profile "$profile" --target "$t"
done

rm -rf "$work" "$out/PatinaCoreFFI.xcframework"
# The headers go in a folder named after the module: the app also links xcframeworks with a
# top-level include/module.modulemap, and Xcode copies every one to the same place.
hdr="$work/headers/patina_ffiFFI"
mkdir -p "$hdr" "$out" "$kit/Sources/PatinaFFI"
cargo run -p patina-ffi --features bindgen --bin uniffi-bindgen --locked -- \
  generate "target/aarch64-apple-darwin/$dir/libpatina_ffi.dylib" \
  --language swift --no-format --out-dir "$work/gen"
cp "$work/gen/patina_ffiFFI.h" "$hdr/"
cp "$work/gen/patina_ffiFFI.modulemap" "$hdr/module.modulemap"
cp "$work/gen/patina_ffi.swift" "$kit/Sources/PatinaFFI/patina_ffi.swift"

args=""
for t in $targets; do
  args="$args -library target/$t/$dir/libpatina_ffi.a -headers $work/headers"
done
# shellcheck disable=SC2086
xcodebuild -create-xcframework $args -output "$out/PatinaCoreFFI.xcframework" >/dev/null
echo "Built $out/PatinaCoreFFI.xcframework ($profile)"
