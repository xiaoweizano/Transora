#!/bin/bash
# WSL Linux 侧 cargo test（源拷贝到 ext4 原生盘；crates 走 rsproxy 镜像直连加速）
exec > "$HOME/cargo-test.log" 2>&1
set -x
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p "$HOME/.cargo"
cat > "$HOME/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = "rsproxy-sparse"
[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
[registries.rsproxy]
index = "sparse+https://rsproxy.cn/index/"
[net]
retry = 3
EOF
mkdir -p "$HOME/build/Transora"
cd /mnt/f/person/Transora || exit 1
tar -cf - --exclude=app/target --exclude=app/ui/node_modules --exclude=.git --exclude=poc \
  . | tar -C "$HOME/build/Transora" -xf -
cd "$HOME/build/Transora/app" || exit 1
echo "== workspace test（Linux） =="
cargo test --workspace 2>&1 | tail -30
echo "CARGO-TEST-RC=$?"