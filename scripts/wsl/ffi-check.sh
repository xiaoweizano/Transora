#!/bin/bash
# WSL 本地验证 transora-ffi 编译（DLP 环境下本机唯一的 FFI 编译途径）
exec > "$HOME/ffi-check.log" 2>&1
set -x
export PATH="$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
# 同步最新 app 源码（排除构建产物）
rm -rf "$HOME/build/Transora/app"
mkdir -p "$HOME/build/Transora/app"
tar -C /mnt/f/person/Transora/app -cf - \
  --exclude=target --exclude=ui/node_modules --exclude=android/.gradle \
  . | tar -C "$HOME/build/Transora/app" -xf -
cd "$HOME/build/Transora/app" || exit 1
export CARGO_NET_OFFLINE=true
cargo check --manifest-path crates/transora-ffi/Cargo.toml 2>&1 | tail -12
echo "FFI-CHECK-RC=$?"