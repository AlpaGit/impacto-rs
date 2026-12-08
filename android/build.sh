#!/usr/bin/env sh
# Builds target/android/sg0.apk: arm64-v8a only, signed with a debug key, without game data.
#
# Needs the Android SDK (build-tools, a platform), the NDK, a JDK and the Rust target:
#   rustup target add aarch64-linux-android
# Paths, overridable:
#   ANDROID_HOME      SDK        (default: %LOCALAPPDATA%\Android\Sdk on Windows, ~/Android/Sdk)
#   ANDROID_NDK_HOME  NDK        (default: newest under D:\android\sdk\ndk, then $ANDROID_HOME/ndk)
#   ANDROID_KEYSTORE  debug key  (default: D:\android\debug.keystore, created if missing)
# Launcher icon, optional (Android's default icon without it). The game's icon is not in this
# repository: it comes from the user's copy.
#   SG0_ICON          a PNG to use as the icon
#   SG0_GAME_DIR      the game's folder: its Game.exe icon, through tools/extract-icon.py
# Remote web pack, optional (if unset, the APK uses local USRDIR or files/pack_url.txt):
#   SG0_PACK_URL      base URL of your own web pack, compiled into the APK as fallback
# Usage: android/build.sh
set -eu

# Made absolute before the build moves to the repository's root.
absolute() { printf '%s/%s' "$(cd "$(dirname "$1")" && pwd)" "$(basename "$1")"; }
icon="${SG0_ICON:-}"
game="${SG0_GAME_DIR:-}"
if [ -n "$icon" ]; then
	[ -f "$icon" ] || { echo "SG0_ICON: no file $icon" >&2; exit 1; }
	icon="$(absolute "$icon")"
elif [ -n "$game" ]; then
	[ -d "$game" ] || { echo "SG0_GAME_DIR: no folder $game" >&2; exit 1; }
	game="$(absolute "$game")"
fi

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
manifest=android/AndroidManifest.xml
resources=
if [ -z "$icon" ] && [ -n "$game" ]; then
	python="$(command -v python3 || command -v python || true)"
	[ -n "$python" ] || { echo "SG0_GAME_DIR needs Python 3 for tools/extract-icon.py" >&2; exit 1; }
	# A Windows path: MSYS would split "STEINS;GATE 0" at its semicolon when converting it.
	command -v cygpath >/dev/null && game="$(cygpath -m "$game")"
	"$python" tools/extract-icon.py "$game" "$out/icon"
	icon="$out/icon/favicon.png"
fi
if [ -n "$icon" ]; then
	mkdir -p "$out/res/mipmap-xxxhdpi"
	cp "$icon" "$out/res/mipmap-xxxhdpi/ic_launcher.png"
	"$build_tools/aapt2$exe" compile --dir "$out/res" -o "$out/res.zip"
	sed 's|^\( *\)<application$|\1<application android:icon="@mipmap/ic_launcher"|' \
		android/AndroidManifest.xml >"$out/AndroidManifest.xml"
	grep -q 'android:icon=' "$out/AndroidManifest.xml" || { echo "no <application in the manifest" >&2; exit 1; }
	manifest="$out/AndroidManifest.xml"
	resources="$out/res.zip"
fi
# Linked into an archive, then unpacked: with --output-to-dir, aapt2 on Windows does not
# create the folders of the resources (res/mipmap-xxxhdpi-v4/).
"$build_tools/aapt2$exe" link -o "$out/linked.apk" \
	--manifest "$manifest" \
	-I "$platform/android.jar" \
	--min-sdk-version "$min_sdk" --target-sdk-version "$target_sdk" \
	--version-code 1 --version-name 0.1.0 \
	${resources:+"$resources"}
(cd "$out/apk" && jar --extract --file ../linked.apk)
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
rm -rf "$out/apk" "$out/unaligned.apk" "$out/aligned.apk" "$out/sg0.apk.idsig" \
	"$out/linked.apk" "$out/icon" "$out/res" "$out/res.zip" "$out/AndroidManifest.xml"

echo "built $root/$out/sg0.apk"
