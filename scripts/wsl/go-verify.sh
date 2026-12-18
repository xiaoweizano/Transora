#!/bin/bash
# WSL 侧验证脚本（Transora）
export PATH="$HOME/sdk/go/bin:$PATH"
export GOPATH="$HOME/go"
export GOPROXY="https://goproxy.cn,direct"
export GOFLAGS="-mod=mod"
cd /mnt/f/person/Transora/control-plane || exit 1
echo "== go vet =="
go vet ./... && echo VET-OK
echo "== go test =="
go test ./... 2>&1 | tail -6
