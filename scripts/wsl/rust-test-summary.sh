#!/bin/bash
export PATH="$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
cd "$HOME/build/Transora/app" || exit 1
export CARGO_NET_OFFLINE=true
cargo test -p transora-core -p transora-cli 2>&1 | grep -E "^(running|test result:)"