#!/usr/bin/env sh
# Runs cargo with the MSVC linker, libraries and headers set explicitly. On this machine rustc
# does not detect the Build Tools by itself, and Git Bash's own `link` shadows the MSVC linker.
# Usage: ./x.sh test --workspace
set -eu

case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
	vc="/c/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/MSVC"
	msvc="$vc/$(ls "$vc" | grep "^[0-9]" | sort -V | tail -n 1)"
	kits="/c/Program Files (x86)/Windows Kits/10"
	sdk_version="$(ls "$kits/Lib" | grep "^[0-9]" | sort -V | tail -n 1)"
	win() { cygpath -w "$1"; }
	CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$(win "$msvc/bin/Hostx64/x64/link.exe")"
	LIB="$(win "$msvc/lib/x64");$(win "$kits/Lib/$sdk_version/ucrt/x64");$(win "$kits/Lib/$sdk_version/um/x64")"
	INCLUDE="$(win "$msvc/include");$(win "$kits/Include/$sdk_version/ucrt");$(win "$kits/Include/$sdk_version/um");$(win "$kits/Include/$sdk_version/shared")"
	export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER LIB INCLUDE
	;;
esac

exec cargo "$@"
