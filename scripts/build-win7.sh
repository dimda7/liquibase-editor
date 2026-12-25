#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

target=x86_64-pc-windows-gnu
output="$PWD/target/win7"
lld_directory="$(rustc --print sysroot)/lib/rustlib/$(rustc --print host-tuple)/bin/gcc-ld"
mkdir -p -- "$output"
compat=$(mktemp -d -- "$output/compat.XXXXXX")
trap 'rm -rf -- "$compat"' EXIT

# Stable rustup builds do not ship a standard library for the Win7 target.
# A new object path ensures Cargo relinks after changes to the C source.
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Werror \
    -c scripts/win7-compat.c -o "$compat/win7-compat.o"

# Resolve compatibility symbols before the linker sees Rust's import libraries.
cat > "$compat/linker" <<'EOF'
#!/usr/bin/env bash
exec x86_64-w64-mingw32-gcc "$EDITOR_WIN7_COMPAT" "$@"
EOF
chmod +x "$compat/linker"

EDITOR_WIN7_COMPAT="$compat/win7-compat.o" \
cargo rustc --locked --release --bin liquibase-editor --target "$target" \
    --target-dir "$output" --no-default-features -- \
    -C "linker=$compat/linker" \
    -C "link-arg=-B$lld_directory/" -C link-arg=-fuse-ld=lld \
    -C link-arg=-lbcrypt -C link-arg=-lws2_32 -C link-arg=-lkernel32 \
    -C link-arg=-Wl,--major-os-version,6,--minor-os-version,1 \
    -C link-arg=-Wl,--major-subsystem-version,6,--minor-subsystem-version,1

executable="$output/$target/release/liquibase-editor.exe"
headers="$compat/pe-headers.txt"
x86_64-w64-mingw32-objdump -p "$executable" > "$headers"
imports=$(awk '/The Import Tables/ { in_imports=1 } /The Function Table/ { in_imports=0 } in_imports' "$headers")
if grep -Ei 'api-ms-win|bcryptprimitives\.dll|combase\.dll|ProcessPrng|GetHostNameW|WaitOnAddress|WakeByAddress|GetSystemTimePreciseAsFileTime' <<< "$imports" >&2; then
    echo 'The executable still imports APIs unavailable on Windows 7.' >&2
    exit 1
fi

# Old GNU ld can emit HIGHLOW base relocations for x64 TLS offsets.
if grep -Eq 'reloc[[:space:]].*HIGHLOW' "$headers"; then
    echo 'Unexpected 32-bit base relocations in the x64 executable.' >&2
    exit 1
fi

cp -- "$executable" "$output/liquibase-editor.exe"
printf '%s\n' "$output/liquibase-editor.exe"
