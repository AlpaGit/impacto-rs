#!/usr/bin/env sh
# Builds target/android/sg0.apk: arm64-v8a only, signed with a debug key, without game data.
#
# Needs the Android SDK (build-tools, a platform), the NDK, a JDK and the Rust target:
#   rustup target add aarch64-linux-android
# Paths, overridable:
#   ANDROID_HOME      SDK        (default: %LOCALAPPDATA%\Android\Sdk on Windows, ~/Android/Sdk)
#   ANDROID_NDK_HOME  NDK        (default: newest under D:\android\sdk\ndk, then $ANDROID_HOME/ndk)
#   ANDROID_KEYSTORE  debug key  (default: D:\android\debug.keystore, created if missing)
# Usage: android/build.sh
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
min_sdk=26

case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
	host=windows-x86_64
	exe=.exe
	bat=.bat
	sdk="${ANDROID_HOME:-$(cygpath -u "$LOCALAPPDATA")/Android/Sdk}"
	tools=/d/android
	;;
Linux)
	host=linux-x86_64
	exe=
	bat=
	sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
	tools="$HOME/android"
	;;
*)
	echo "unsupported host $(uname -s)" >&2
	exit 1
	;;
esac

newest() { ls "$1" | sort -V | tail -n 1; }
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
	for dir in "$tools/sdk/ndk" "$sdk/ndk"; do
		if [ -d "$dir" ]; then
			ANDROID_NDK_HOME="$dir/$(newest "$dir")"
			break
		fi
	done
fi
ndk="${ANDROID_NDK_HOME:?no NDK found: set ANDROID_NDK_HOME}"
build_tools="$sdk/build-tools/$(newest "$sdk/build-tools")"
platform="$sdk/platforms/$(newest "$sdk/platforms")"
target_sdk="${platform##*-}"
keystore="${ANDROID_KEYSTORE:-$tools/debug.keystore}"
llvm="$ndk/toolchains/llvm/prebuilt/$host/bin"

# clang itself rather than the NDK's aarch64-linux-androidNN-clang.cmd wrappers: cmd.exe
# truncates command lines past 8 KiB, and rustc's link line for wgpu is longer.
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$llvm/clang$exe"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-Clink-arg=--target=aarch64-linux-android$min_sdk"
export CC_aarch64_linux_android="$llvm/clang$exe"
export CFLAGS_aarch64_linux_android="--target=aarch64-linux-android$min_sdk"
export AR_aarch64_linux_android="$llvm/llvm-ar$exe"

cd "$root"
# x.sh: build scripts and proc macros run on the host and need its linker.
./x.sh rustc -p sg0-app --lib --release --target aarch64-linux-android --crate-type cdylib
lib="target/aarch64-linux-android/release/libsg0_app.so"

out="target/android"
rm -rf "$out"
mkdir -p "$out/apk"
"$build_tools/aapt2$exe" link --output-to-dir -o "$out/apk" \
	--manifest android/AndroidManifest.xml \
	-I "$platform/android.jar" \
	--min-sdk-version "$min_sdk" --target-sdk-version "$target_sdk" \
	--version-code 1 --version-name 0.1.0
mkdir -p "$out/apk/lib/arm64-v8a"
cp "$lib" "$out/apk/lib/arm64-v8a/"
# Everything stored, nothing compressed (-0): Android maps the library straight from the
# APK (extractNativeLibs="false") and wants resources.arsc stored. `aapt add -0 so` would
# be the usual tool, but it compresses the library anyway.
jar --create --no-manifest --no-compress --file "$out/unaligned.apk" -C "$out/apk" .
# -P 16: shared libraries on 16 KiB boundaries, required by 16 KiB page devices.
"$build_tools/zipalign$exe" -f -P 16 4 "$out/unaligned.apk" "$out/aligned.apk"

if [ ! -f "$keystore" ]; then
	mkdir -p "$(dirname "$keystore")"
	keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
		-alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
		-dname "CN=Android Debug,O=Android,C=US"
fi
"$build_tools/apksigner$bat" sign --ks "$keystore" --ks-pass pass:android \
	--key-pass pass:android --out "$out/sg0.apk" "$out/aligned.apk"
rm -rf "$out/apk" "$out/unaligned.apk" "$out/aligned.apk" "$out/sg0.apk.idsig"

echo "built $root/$out/sg0.apk"
