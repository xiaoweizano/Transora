#!/bin/bash
# 在 WSL 中部署并运行 CI 产物（Windows 盘上的二进制需先拷贝到 Linux 文件系统以获得可执行权限）
set -e
mkdir -p "$HOME/bin" "$HOME/tr-data"
SRC="/mnt/c/Users/OFFICE/AppData/Local/Temp/tr-linux/transora"
if [ ! -f "$SRC" ]; then
  echo "未找到产物: $SRC"; exit 1
fi
cp "$SRC" "$HOME/bin/transora"
chmod +x "$HOME/bin/transora"
echo "== identity =="
"$HOME/bin/transora" --data-dir "$HOME/tr-data" identity