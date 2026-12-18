#!/bin/bash
# WSL Linux 侧测试：core + cli（桌面壳需 GTK/WebKit 开发头，CI 已覆盖构建）
exec > "$HOME/cargo-test.log" 2>&1
set -x
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HOME/build/Transora/app" || exit 1
export CARGO_NET_OFFLINE=true
cargo test -p transora-core -p transora-cli 2>&1 | tail -30
echo "CARGO-TEST-RC=$?"