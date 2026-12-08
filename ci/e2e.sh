#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

TMP_ROOT="$(mktemp -d /tmp/gemini-rs-e2e.XXXXXX)"
APP_PID=""

cleanup() {
    if [[ -n "$APP_PID" ]] && kill -0 "$APP_PID" 2>/dev/null; then
        kill "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
    fi
    rm -rf "$TMP_ROOT"
}
trap cleanup EXIT

export XDG_CONFIG_HOME="$TMP_ROOT/xdg-config"
export XDG_DATA_HOME="$TMP_ROOT/xdg-data"
export XDG_RUNTIME_DIR="$TMP_ROOT/xdg-runtime"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

echo "=== [T0] cargo test --workspace + release build + forbid(unsafe_code) audit ==="
RUSTFLAGS="" cargo test --workspace
RUSTFLAGS="" cargo build --release

for crate in core-types config probe tier backend-chromium os-linux gemini-rs; do
    entry="crates/$crate/src/lib.rs"
    if [[ "$crate" == "gemini-rs" ]]; then
        entry="crates/$crate/src/main.rs"
    fi
    if ! grep -q '^#!\[forbid(unsafe_code)\]' "$entry"; then
        echo "FAIL: missing #![forbid(unsafe_code)] in $entry" >&2
        exit 1
    fi
done

BIN="$ROOT_DIR/target/release/gemini-rs"

echo "=== [T1] ISA gate (0 AVX-512 instructions) ==="
"$ROOT_DIR/ci/gate-isa.sh" "$BIN"

echo "=== [T2] --probe --json ==="
PROBE_JSON="$("$BIN" --probe --json)"
printf '%s\n' "$PROBE_JSON" | python3 -m json.tool >/dev/null
echo "probe JSON valid"

MOCK_BROWSER="$TMP_ROOT/mock-chromium"
cat > "$MOCK_BROWSER" <<'EOF'
#!/usr/bin/env bash
sleep 30
EOF
chmod +x "$MOCK_BROWSER"

echo "=== [T3] --dry-run --json matrix + invalid shared+--cdp-pipe ==="
for tier in poor normal high; do
    for profile in shared dedicated; do
        OUT="$("$BIN" --dry-run --json --backend chromium --browser "$MOCK_BROWSER" --tier "$tier" --profile "$profile")"
        printf '%s\n' "$OUT" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['tier']=='$tier' and d['profile_mode']=='$profile'"
    done
done

if "$BIN" --dry-run --json --backend chromium --browser "$MOCK_BROWSER" --profile shared --cdp-pipe >/dev/null 2>&1; then
    echo "FAIL: --profile shared --cdp-pipe unexpectedly succeeded" >&2
    exit 1
fi
echo "matrix and shared+--cdp-pipe error verified"

echo "=== [T4] --autostart enable|status|disable + 0600 permissions ==="
"$BIN" --autostart enable >/dev/null
DESKTOP_FILE="$XDG_CONFIG_HOME/autostart/gemini-rs.desktop"
if [[ ! -f "$DESKTOP_FILE" ]]; then
    echo "FAIL: autostart desktop file was not created" >&2
    exit 1
fi
MODE="$(stat -c '%a' "$DESKTOP_FILE")"
if [[ "$MODE" != "600" ]]; then
    echo "FAIL: expected mode 600 on $DESKTOP_FILE, got $MODE" >&2
    exit 1
fi
"$BIN" --autostart status | grep -q 'enabled'
"$BIN" --autostart disable >/dev/null
if [[ -e "$DESKTOP_FILE" ]]; then
    echo "FAIL: autostart desktop file still exists after disable" >&2
    exit 1
fi
echo "autostart verified"

echo "=== [T5] single-instance + --ctl status|quit with mock browser ==="
"$BIN" --no-tray --no-hotkey --backend chromium --browser "$MOCK_BROWSER" >/dev/null 2>&1 &
APP_PID=$!

SOCK_PATH="$XDG_RUNTIME_DIR/gemini-rs/ipc.sock"
for _ in $(seq 1 40); do
    if [[ -S "$SOCK_PATH" ]]; then
        break
    fi
    sleep 0.1
done

if [[ ! -S "$SOCK_PATH" ]]; then
    echo "FAIL: IPC socket was not created at $SOCK_PATH" >&2
    exit 1
fi

STATUS_OUT="$("$BIN" --ctl status)"
printf '%s\n' "$STATUS_OUT" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] is True and d['status']=='running'"

QUIT_OUT="$("$BIN" --ctl quit)"
printf '%s\n' "$QUIT_OUT" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] is True"

wait "$APP_PID"
APP_PID=""

if [[ -e "$SOCK_PATH" ]]; then
    echo "FAIL: stale IPC socket remained after quit at $SOCK_PATH" >&2
    exit 1
fi

echo "=== E2E T0..T5 PASSED ==="
