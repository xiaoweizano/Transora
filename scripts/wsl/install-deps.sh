#!/bin/bash
# WSL 最小编译依赖安装（阿里云镜像直连，无代理）
unset http_proxy https_proxy HTTP_PROXY HTTPS_PROXY
sudo rm -f /etc/apt/apt.conf.d/95proxy
sudo apt-get update -qq
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends gcc make libc6-dev
echo "== gcc =="
gcc --version | head -1 && make --version | head -1