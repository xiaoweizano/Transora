#!/bin/bash
# 启动 WSL 侧接收端（后台驻留，日志 $HOME/recv.log）
SENDER_ID="$1"
pkill -f 'bin/transora.*recv' 2>/dev/null
sleep 1
mkdir -p "$HOME/tr-recv"
setsid nohup "$HOME/bin/transora" --data-dir "$HOME/tr-data" recv \
  --accept-dir "$HOME/tr-recv" --auto-accept "$SENDER_ID" \
  > "$HOME/recv.log" 2>&1 < /dev/null &
sleep 4
head -6 "$HOME/recv.log"