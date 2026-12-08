#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-target/release/gemini-rs}"

if [[ ! -f "$BIN" ]]; then
    echo "gate-isa: binary not found at '$BIN'" >&2
    exit 2
fi

if ! command -v objdump >/dev/null 2>&1; then
    echo "gate-isa: objdump is required but not installed" >&2
    exit 2
fi

DISASM="$(mktemp)"
trap 'rm -f "$DISASM"' EXIT

objdump -d "$BIN" > "$DISASM"

AVX512_COUNT="$(grep -E -c 'zmm|%k[0-7]|vpternlog' "$DISASM" || true)"
YMM_COUNT="$(grep -E -c '\bymm[0-9]+' "$DISASM" || true)"

echo "gate-isa: binary=$BIN"
echo "gate-isa: avx512_count=$AVX512_COUNT"
echo "gate-isa: ymm_count=$YMM_COUNT"

if [[ "$AVX512_COUNT" -gt 0 ]]; then
    echo "gate-isa: FAIL — detected $AVX512_COUNT AVX-512 instructions (must be 0)" >&2
    grep -E -n 'zmm|%k[0-7]|vpternlog' "$DISASM" | head -n 20 >&2 || true
    exit 1
fi

echo "gate-isa: PASS — 0 AVX-512 instructions"
