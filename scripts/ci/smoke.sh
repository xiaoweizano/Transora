#!/usr/bin/env bash
# CI 同机传输冒烟：起一个 CLI 接收端（白名单自动接收）→ 发送 8 MiB → 逐字节比对。
# 三平台通用（win/mac/linux 的 GitHub runner 都有 bash；Windows 用 .exe）。
set -euo pipefail

cd "$(dirname "$0")/../.."   # 仓库根

BIN="${TR_SMOKE_BIN:-app/target/release/transora}"
if [ -z "${TR_SMOKE_BIN:-}" ]; then
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) BIN="$BIN.exe" ;;
  esac
fi

SEND_DIR="$(mktemp -d)"
RECV_DIR="$(mktemp -d)"
FILES_DIR="$(mktemp -d)"
LOG="$RECV_DIR/recv.log"

S_ID=$("$BIN" --data-dir "$SEND_DIR" --json identity | sed -n 's/.*"device_id":"\([^"]*\)".*/\1/p')
R_ID=$("$BIN" --data-dir "$RECV_DIR" --json identity | sed -n 's/.*"device_id":"\([^"]*\)".*/\1/p')
echo "smoke: sender=${S_ID:0:12}… receiver=${R_ID:0:12}…"

"$BIN" --data-dir "$RECV_DIR" recv --accept-dir "$FILES_DIR" --auto-accept "$S_ID" > "$LOG" 2>&1 &
RECV_PID=$!
trap 'kill "$RECV_PID" 2>/dev/null || true' EXIT

# 等接收端打印地址
ADDR=""
for _ in $(seq 1 50); do
  ADDR=$(grep -m1 '^addr:' "$LOG" | awk '{print $2}' || true)
  [ -n "$ADDR" ] && break
  sleep 0.2
done
if [ -z "$ADDR" ]; then echo "接收端未就绪:"; cat "$LOG"; exit 1; fi
echo "smoke: receiver addr=$ADDR"

# 8 MiB 随机载荷（跨平台可用的 dd 参数）
dd if=/dev/urandom of="$SEND_DIR/payload.bin" bs=1048576 count=8 2>/dev/null

"$BIN" --data-dir "$SEND_DIR" send --to "$R_ID" --ip "$ADDR" \
  --file "$SEND_DIR/payload.bin" --yes

# 等接收完成并逐字节比对
RECV_FILE="$FILES_DIR/payload.bin"
for _ in $(seq 1 100); do
  [ -f "$RECV_FILE" ] && break
  sleep 0.2
done
if [ ! -f "$RECV_FILE" ]; then echo "接收文件未出现:"; cat "$LOG"; exit 1; fi
if ! cmp "$SEND_DIR/payload.bin" "$RECV_FILE"; then
  echo "内容不一致:"; cat "$LOG"; exit 1
fi
echo "smoke-ok: 8 MiB 同机传输逐字节一致（$(uname -s)）"