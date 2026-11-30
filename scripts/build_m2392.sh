#!/usr/bin/env bash
set -Eeuo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="${DIST:-$ROOT/dist}"
STOCK_RECOVERY="${STOCK_RECOVERY:-}"
CONFIG="${CONFIG:-$ROOT/devices/m2392.toml}"
OUT_IMG="${OUT_IMG:-$DIST/Skyward-Recovery-0.5.1-m2392-lhf1a.img}"
RUN_TESTS="${RUN_TESTS:-0}"
PROFILE_ARGS=()

usage() {
  cat <<'EOF'
Usage: scripts/build_m2392.sh --stock <stock_recovery.img> [options]

Options:
  --stock <path>         Path to stock Meizu 20 INFINITY (m2392) recovery.img (required, or set STOCK_RECOVERY)
  --out <path>           Output recovery image path (default: dist/Skyward-Recovery-0.5.1-m2392-lhf1a.img)
  --config <path>        Device config TOML (default: devices/m2392.toml)
  --test                 Run host cargo test before building
  --active-android-runtime Select a verified m2392 secondary for Recovery data services
  --native-build-version Retain version properties from an actual matching base
  -h, --help             Show this help

Environment variables:
  ANDROID_NDK_HOME       Path to Android NDK (r26+ / r28c recommended)
  RUSTUP_TOOLCHAIN       Rust toolchain to use (default: stable)
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --stock) STOCK_RECOVERY="$2"; shift 2 ;;
    --out) OUT_IMG="$2"; shift 2 ;;
    --config) CONFIG="$2"; shift 2 ;;
    --active-android-runtime|--native-build-version) PROFILE_ARGS+=("$1"); shift ;;
    --test) RUN_TESTS=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "ERROR: unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[ -n "$STOCK_RECOVERY" ] || { echo "ERROR: --stock <stock_recovery.img> (or STOCK_RECOVERY) is required" >&2; usage >&2; exit 2; }
[ -f "$STOCK_RECOVERY" ] || { echo "ERROR: stock recovery image not found: $STOCK_RECOVERY" >&2; exit 1; }
[ -n "${ANDROID_NDK_HOME:-}" ] && [ -d "$ANDROID_NDK_HOME" ] || { echo "ERROR: ANDROID_NDK_HOME is not set or does not exist" >&2; exit 1; }
[ -f "$CONFIG" ] || { echo "ERROR: device config not found: $CONFIG" >&2; exit 1; }

command -v cargo >/dev/null 2>&1 || { echo "ERROR: cargo not found in PATH" >&2; exit 1; }
command -v cargo-ndk >/dev/null 2>&1 || { echo "ERROR: cargo-ndk not found (install with: cargo install cargo-ndk)" >&2; exit 1; }

mkdir -p "$(dirname "$OUT_IMG")"
cd "$ROOT"

if [ "$RUN_TESTS" = "1" ]; then
  echo "=== [0/4] Running host workspace tests ==="
  cargo test --workspace
fi

echo "=== [1/4] Building skyward (aarch64-linux-android, API 30) ==="
cargo ndk -t arm64-v8a --platform 30 build --release -p skyward

echo "=== [2/4] Building skyward-system-init (static aarch64-linux-android) ==="
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo ndk -t arm64-v8a --platform 30 build --release -p skyward-system-init --target-dir target/system-init

echo "=== [3/4] Building skyward-pack (host) ==="
cargo build --release -p skyward-pack

echo "=== [4/4] Packing Skyward Recovery image for m2392 ==="
target/release/skyward-pack recovery \
  "${PROFILE_ARGS[@]}" \
  --stock "$STOCK_RECOVERY" \
  --binary target/aarch64-linux-android/release/skyward \
  --system-init target/system-init/aarch64-linux-android/release/system-init \
  --config "$CONFIG" \
  --font resources/fonts/MiSansVF.ttf \
  --mono resources/fonts/KirkMono-Regular.ttf \
  --mono-license resources/fonts/KirkMono-OFL.txt \
  --out "$OUT_IMG"

(cd "$(dirname "$OUT_IMG")" && sha256sum "$(basename "$OUT_IMG")" > "$(basename "$OUT_IMG").sha256")
echo "=== Done ==="
ls -lh "$OUT_IMG"
cat "${OUT_IMG}.sha256"
