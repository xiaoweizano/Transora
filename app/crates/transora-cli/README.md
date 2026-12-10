# Transora CLI（V1.5 开发者预览）

命令行发送/接收/发现。与桌面端同一身份体系与协议（v2 多流）。

## 安全 UX（显式确认设计）

- **发送**：必须显式 `--to <device_id>` 与 `--file`；默认打印摘要后 stdin 确认，
  `--yes` 才跳过（脚本用途）。
- **接收**：默认对每个请求**交互确认**（y/N，超时/EOF 即拒绝）；
  仅 `--auto-accept <device_id>` 显式白名单可自动接收（白名单外仍确认）。
- 不提供策略旁路；日志不含文件名（本地库由用户持有）。

## 用法

```bash
transora --data-dir ./t1 identity          # 显示设备 ID/指纹
transora --data-dir ./t1 discover          # 局域网发现（10 秒）
transora --data-dir ./t1 recv --accept-dir ./recv --relay https://relay.example
transora --data-dir ./t1 send --to <device_id> --ip 192.168.1.10:56000 \
         --file ./a.bin --file ./folder/ --yes
```

## 已验证（2026-12-10，同机双进程）

- 交互确认默认拒绝；白名单自动接收；SHA-256 校验通过逐字节一致；
  连接类型显示 `lan_direct`。
