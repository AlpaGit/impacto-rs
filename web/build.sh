#!/usr/bin/env sh
# Builds the web version (a static site: index.html, scripts, sg0_app.wasm) into OUT-DIR,
# target/web by default. Serve it with the game pack under /pack/ (web/serve.py does).
#
# Installs what it lacks, outside the repository, in $SG0_TOOLS (default:
# %LOCALAPPDATA%\sg0-tools on Windows, ~/.cache/sg0-tools elsewhere): the wasm32 Rust target,
# the wasm-bindgen CLI of the exact version in Cargo.lock, and binaryen's wasm-opt. Tools
# already on the PATH (or $WASM_OPT) are used when their version fits; nothing global is
# changed. Exits non-zero on any failure.
# Usage: web/build.sh [OUT-DIR]
set -eu

binaryen=version_134.a

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/web}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$root"

case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
	tools="${SG0_TOOLS:-$(cygpath -u "$LOCALAPPDATA")/sg0-tools}"
	exe=.exe
	platform=x86_64-windows
	;;
Linux)
	tools="${SG0_TOOLS:-${XDG_CACHE_HOME:-$HOME/.cache}/sg0-tools}"
	exe=
	platform=x86_64-linux
	;;
Darwin)
	tools="${SG0_TOOLS:-$HOME/Library/Caches/sg0-tools}"
	exe=
	platform="$(uname -m)-macos"
	;;
*)
	echo "unsupported host $(uname -s)" >&2
	exit 1
	;;
esac
mkdir -p "$tools"

if ! rustup target list --installed | grep -qx wasm32-unknown-unknown; then
	rustup target add wasm32-unknown-unknown
fi

# wasm-bindgen's CLI must match the crate version exactly.
bindgen_version="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;q}' Cargo.lock)"
[ -n "$bindgen_version" ] || {
	echo "wasm-bindgen not found in Cargo.lock" >&2
	exit 1
}
if [ "$(wasm-bindgen --version 2>/dev/null || true)" = "wasm-bindgen $bindgen_version" ]; then
	bindgen=wasm-bindgen
else
	bindgen="$tools/wasm-bindgen-$bindgen_version/bin/wasm-bindgen$exe"
	if [ ! -x "$bindgen" ]; then
		# x.sh: the CLI is built for the host, with its linker.
		./x.sh install wasm-bindgen-cli --version "$bindgen_version" --locked \
			--root "$tools/wasm-bindgen-$bindgen_version"
	fi
fi

wasm_opt="${WASM_OPT:-$(command -v wasm-opt || true)}"
if [ -z "$wasm_opt" ]; then
	wasm_opt="$tools/binaryen-$binaryen/bin/wasm-opt$exe"
	if [ ! -x "$wasm_opt" ]; then
		archive="binaryen-$binaryen-$platform.tar.gz"
		url="https://github.com/WebAssembly/binaryen/releases/download/$binaryen/$archive"
		curl -fsSL -o "$tools/$archive" "$url"
		curl -fsSL -o "$tools/$archive.sha256" "$url.sha256"
		(cd "$tools" && sha256sum -c "$archive.sha256")
		tar -xzf "$tools/$archive" -C "$tools"
		rm "$tools/$archive" "$tools/$archive.sha256"
	fi
fi

# x.sh: build scripts and proc macros run on the host and need its linker.
# No strip: wasm-bindgen reads the target_features section; wasm-opt drops the rest.
CARGO_PROFILE_RELEASE_STRIP=false \
	./x.sh rustc -p sg0-app --lib --release --target wasm32-unknown-unknown --crate-type cdylib
target="${CARGO_TARGET_DIR:-target}"

rm -rf "$out/pkg"
"$bindgen" --target web --no-typescript --out-dir "$out/pkg" \
	"$target/wasm32-unknown-unknown/release/sg0_app.wasm"
# The features rustc enables by default for wasm32-unknown-unknown.
"$wasm_opt" -O3 --enable-bulk-memory --enable-mutable-globals --enable-sign-ext \
	--enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
	-o "$out/pkg/sg0_app_bg.wasm" "$out/pkg/sg0_app_bg.wasm"
cp web/index.html web/main.js web/worker.js web/sw.js "$out/"
echo "built $out ($(wc -c <"$out/pkg/sg0_app_bg.wasm") bytes of wasm)"
