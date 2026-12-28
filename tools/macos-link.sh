#!/bin/bash
# Links Apple silicon binaries on Linux with LLVM's ld64.lld.
#
# macos-stubs holds only library names, written by hand; it contains nothing from Apple's SDK. Symbols are
# left for dyld to find in the named system libraries when the app starts.
here="$(cd "$(dirname "$0")" && pwd)"
args=()
for arg in "$@"; do
  case "$arg" in
    -arch|-mmacosx-version-min=*) ;;
    arm64) ;;
    -Wl,*) IFS=, read -ra parts <<< "${arg#-Wl,}"; args+=("${parts[@]}") ;;
    -nodefaultlibs|-m64|-lgcc_s|-lclang_rt*) ;;
    -target|--target=*|arm64-apple-macosx*) ;;
    -dynamiclib) args+=(-dylib) ;;
    *) args+=("$arg") ;;
  esac
done
exec "${PHOENIX_LD64:-ld64.lld-18}" -arch arm64 -platform_version macos 13.0 15.0 -syslibroot "$here/macos-stubs" \
  -undefined dynamic_lookup -lSystem -adhoc_codesign "${args[@]}"
