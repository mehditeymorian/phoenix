#!/bin/bash
# C compiler for Apple silicon on Linux. Zig carries the open source Darwin libc headers.
args=()
for arg in "$@"; do case "$arg" in --target=*|-mmacosx-version-min=*|-arch|arm64) ;; *) args+=("$arg") ;; esac; done
exec "${PHOENIX_ZIG:-zig}" cc -target aarch64-macos.13.0 "${args[@]}"
