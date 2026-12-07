#!/usr/bin/env sh
# Builds the web version into target/web: the page, its worker and sg0_app.wasm.
#
# Needs the Rust target and the wasm-bindgen CLI of the same version as the crate:
#   rustup target add wasm32-unknown-unknown
#   cargo install wasm-bindgen-cli --version 0.2.130
# wasm-opt (binaryen), from PATH or $WASM_OPT, shrinks the module further; skipped if absent.
# Usage: web/build.sh, then web/serve.sh
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
# x.sh: build scripts and proc macros run on the host and need its linker.
# No strip: wasm-bindgen reads the target_features section; wasm-opt drops the rest.
CARGO_PROFILE_RELEASE_STRIP=false \
	./x.sh rustc -p sg0-app --lib --release --target wasm32-unknown-unknown --crate-type cdylib

out="target/web"
rm -rf "$out"
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out/pkg" \
	target/wasm32-unknown-unknown/release/sg0_app.wasm

wasm_opt="${WASM_OPT:-$(command -v wasm-opt || true)}"
if [ -n "$wasm_opt" ]; then
	# The features rustc enables by default for wasm32-unknown-unknown.
	"$wasm_opt" -O3 --enable-bulk-memory --enable-mutable-globals --enable-sign-ext \
		--enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
		-o "$out/pkg/sg0_app_bg.wasm" "$out/pkg/sg0_app_bg.wasm"
else
	echo "wasm-opt not found: the module is left unoptimised" >&2
fi
cp web/index.html web/main.js web/worker.js "$out/"
echo "built $root/$out ($(wc -c <"$out/pkg/sg0_app_bg.wasm") bytes of wasm)"
