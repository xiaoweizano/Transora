# 自托管 Relay 部署（V1.5 预览）

Relay 仅转发**加密** QUIC 流量（端到端 TLS，Relay 不持密钥、无持久化文件缓存）。
用于跨网络兜底（直连失败时），也是浏览器会话的必经通道。

## 1. 获取二进制

```bash
# 方式 A：从 crates.io 安装（iroh-relay 自带 server feature）
cargo install iroh-relay --locked

# 方式 B：从本仓库构建同一版本（推荐，与客户端锁定一致）
cd app
cargo build --release -p iroh-relay --bin iroh-relay   # 需要 iroh-relay 在 workspace 中；
# 或直接使用 poc/iroh-poc 的 relay 子命令（验证用途）
```

## 2. 配置文件示例（relay.toml）

```toml
# 监听地址（HTTP；生产建议前置反向代理做 TLS）
http_bind_addr = "0.0.0.0:3340"

# 限流（每客户端连接读取速率）
# 具体字段随 iroh-relay 版本变化，参考 iroh-relay 的配置文档；
# 代码级配置（iroh-relay Server API）：
#   RelayConfig.limits.client_rx = Some(ClientRateLimit::new(bytes_per_second))
#   RelayConfig.access = Arc::new(AllowAll) 或自定义 AccessControl

# 启用的服务：relay 协议端点（默认）
```

> 说明：iroh-relay 1.6 的 CLI 配置字段以 crate 内 `Config` 为准
> （`cargo run -p iroh-relay -- --help`）。企业部署建议**以代码嵌入方式**
> （`iroh_relay::server::Server::spawn`）控制限流/鉴权/指标，见
> `poc/iroh-poc/src/main.rs`（Spike A 的 relay 子命令与限流示例）。

## 3. TLS 与反向代理

- 生产：Nginx/Caddy 终止 TLS（`wss://` 升级到 relay 的 HTTP 端口）。
- 客户端配置 Relay URL 为 `https://relay.corp.example`。
- 只开放 443 入站；Relay 与客户端之间无其他端口依赖。

## 4. 运维指标

| 指标 | 说明 |
|---|---|
| 活跃连接数 | relay 会话数 |
| 转发字节数 | 上行/下行（不含内容，仅计数） |
| 拒绝连接数 | 鉴权/限流拒绝 |
| 延迟 | 客户端到 Relay RTT（跨地域选点依据） |

iroh-relay 支持 metrics 地址（`ServerConfig.metrics_addr`），Prometheus 格式。

## 5. 企业部署注意事项

- 部署在企业可控网段；不承诺绕过防火墙/网络隔离（产品原则）。
- 容量规划：Relay 带宽是直连失败时的兜底路径；按并发会话 × 峰值码率预留。
- 地域：跨地域部署多 Relay + 客户端就近配置（V2.0 企业策略指定允许的 Relay 域）。
- 安全：Relay 日志不记录内容/文件名；访问控制可限定组织（V2.0 扩展）。

## 6. 客户端接入

- 桌面：设置 → 加密中继（Relay），填写 `https://relay.corp.example`，重启生效。
- CLI：`transora --data-dir … recv --relay https://relay.corp.example` / `send --relay …`。
- Android：主界面 Relay 地址输入框。
- 浏览器会话：邀请链接自动携带 Relay 地址（桌面端配置后生成）。

## 7. 快速验证

```bash
# 本机 relay（PoC 二进制）
./poc/iroh-poc/target/release/iroh-poc.exe relay        # 127.0.0.1:3340
# 桌面端设置 relay http://127.0.0.1:3340 后，与另一设备走 relay 兜底
```