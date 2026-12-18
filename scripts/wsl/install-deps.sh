#!/bin/bash
# 以 root 直接执行（wsl -u root），无需 sudo。阿里云镜像直连。
exec > /tmp/apt-install.log 2>&1
set -x
unset http_proxy https_proxy HTTP_PROXY HTTPS_PROXY
rm -f /etc/apt/apt.conf.d/95proxy
cp -n /etc/apt/sources.list.d/ubuntu.sources /etc/apt/sources.list.d/ubuntu.sources.bak
sed -i 's|http://archive.ubuntu.com/ubuntu|http://mirrors.aliyun.com/ubuntu|g; s|http://security.ubuntu.com/ubuntu|http://mirrors.aliyun.com/ubuntu|g' /etc/apt/sources.list.d/ubuntu.sources
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
  gcc make libc6-dev libwebkit2gtk-4.1-0 libgtk-3-0t64 librsvg2-2 libayatana-appindicator3-1
rc=$?
echo "INSTALL-RC=$rc"
gcc --version | head -1