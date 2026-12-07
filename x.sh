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
	# The movie converter is 32-bit (it loads the game's 32-bit Bink DLL). For an i686 build,
	# the x86 library folders go to that target's link only: LIB stays x64 for the host's
	# build scripts (link.exe does not skip a library of the other architecture). Encoded
	# flags are separated by 0x1F, so the folders may hold spaces; with --target they do not
	# reach build scripts.
	case " $* " in
	*" --target i686-pc-windows-msvc "* | *" --target=i686-pc-windows-msvc "*)
		CARGO_TARGET_I686_PC_WINDOWS_MSVC_LINKER="$(win "$msvc/bin/Hostx64/x86/link.exe")"
		sep="$(printf '\037')"
		CARGO_ENCODED_RUSTFLAGS="-Clink-arg=/LIBPATH:$(win "$msvc/lib/x86")$sep-Clink-arg=/LIBPATH:$(win "$kits/Lib/$sdk_version/ucrt/x86")$sep-Clink-arg=/LIBPATH:$(win "$kits/Lib/$sdk_version/um/x86")"
		export CARGO_TARGET_I686_PC_WINDOWS_MSVC_LINKER CARGO_ENCODED_RUSTFLAGS
		;;
	esac
	;;
esac

exec cargo "$@"
