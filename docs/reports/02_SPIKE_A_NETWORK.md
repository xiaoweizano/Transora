# Spike A 技术验证报告：P2P 网络栈（iroh 1.6 vs quinn 对照）

- 日期：2026-12-09
- 环境：Windows 10 Pro 10.0.19045，Rust 1.99.1，单机双进程（模拟 LAN 直连）
- 代码：`poc/iroh-poc/`、`poc/quinn-poc/`（可复现：见文末命令）
- 结论状态：**数据完备，已支撑 ADR-0002 决策**

## 1. 实验设计

| 场景 | 说明 |
|---|---|
| S1 直连 | 双进程同机，`RelayMode::Disabled`，sender 指定 receiver 直连 IP；64 MiB 随机文件 + 中文小文件，SHA-256 校验 + 原子落盘 |
| S2 自托管 Relay | `iroh-relay` Server 常驻（127.0.0.1:3340，HTTP 模式），双端 `RelayMode::Custom`；sender **仅提供 relay URL**（不给 IP） |
| S3 多文件 | 100 × 1 MiB 随机文件单流顺序传输 |
| S4 对照组 | 裸 quinn 0.11.12（无寻址/无 relay），64 MiB 纯内存流 |
| S5 无刷盘 | iroh 传输关闭 `sync_all`，定位落盘瓶颈 |

## 2. 测试数据

| 指标 | S1 iroh 直连 | S2 自托管 relay | S3 多文件 | S4 裸 quinn | S5 无刷盘 |
|---|---|---|---|---|---|
| 建连耗时 | 4–5 ms | 9–16 ms | 15 ms | 4 ms | 4 ms |
| 64 MiB 吞吐 | 54.8 MiB/s | 54.8 MiB/s | — | 197 MiB/s | 63.5 MiB/s |
| SHA-256 校验 | 通过 | 通过 | 100/100 通过 | 不适用（无校验） | 通过 |
| 实际路径 | `ip:` 直连 | relay 握手→自动迁移 `ip:` 直连 | relay 握手→`ip:` 直连 | `ip:` 直连 | `ip:` 直连 |
| 逐字节比对 | 一致 | — | — | — | — |

### 关键观察

1. **连接建立模型正确**：S2 中 sender 仅凭 relay URL + EndpointId（公钥）即可建连；接收端 `PathList` 显示双路径（relay + ip），iroh **自动选择直连路径**，relay 只承担握手/兜底职责 —— 与 `04_NETWORKING_AND_PROTOCOL.md` 的"连接优先级"语义天然吻合。
2. **吞吐瓶颈在落盘而非网络**：S4（纯内存）197 MiB/s vs S1（落盘+SHA-256+sync）54.8 MiB/s ≈ 本机磁盘顺序写上限（Spike D 实测 74 MiB/s）。V1.0 传输模块必须把写入/校验流水线化、按需刷盘。
3. **单流多文件有 per-file 开销**：100 × 1 MiB 降至 23.5 MiB/s（每文件 open/create/rename/校验 + 流上顺序等待）。并发调度是 V1.5 已规划项，V1.0 可接受。
4. **同机无法模拟 relay-only**：iroh 只要 UDP 直连可达就会切换。Relay 兜底吞吐、限流实际效果（`ClientRateLimit` 已确认可配置生效于 relay 流量）需跨 NAT 环境验证 → 风险 R1。
5. **裸 QUIC 的额外成本（对照组结论）**：必须自建 ①端点身份与证书绑定（PoC 中 rcgen 自签即踩签名算法兼容坑，最终 PoC 只能用 AcceptAll 跳过校验——生产不可接受）②NAT 穿透（无方案）③relay 兜底（无方案）④地址发现（无方案）。quinn 只适合作为 iroh 的底层实现细节（事实上 iroh 1.x 的 QUIC 栈 noq 即 quinn 衍生）。

## 3. 平台与许可

- Windows 10 编译/运行通过（Rust 1.99.1，release）。
- iroh/iroh-base/iroh-relay/quinn 许可证均为 **MIT OR Apache-2.0**（已核对 crate 源 Cargo.toml）。
- API 稳定性：iroh 1.x 已进入 1.0 稳定系列（1.6.0，2026-12-02 更新），examples 丰富；但 0.x→1.0 有破坏性重构史，升级需锁版本（Cargo.lock 已锁 1.6.0）。
- 浏览器路线（Spike B 初步）：iroh 1.6 源码含完整 `wasm_browser` 分支（wasm-bindgen 依赖、relay websocket 客户端、socket/endpoint 适配），V1.1 有望直接复用 iroh wasm target，无需 WebRTC 桥接。**浏览器构建实测列入 V1.1 阶段，不作为已验证事实**。
- Android 路线（Spike C 初步）：iroh 为纯 Rust crate，可经 UniFFI 暴露给 Kotlin；具体绑定方式在 V1.2 评估。

## 4. 不可本机验证项（记录为遗留）

| 项 | 原因 | 补偿计划 |
|---|---|---|
| 跨 NAT 连接成功率 | 本机无跨网环境 | V1.0 稳定期用两台真实设备（如手机热点 ↔ 家用 WiFi）实测；iroh 社区公开数据可作为参考下限 |
| Relay-only 吞吐/限流效果 | 同机必然直连 | 同上，跨机后实测 |
| macOS/Linux 编译与互通 | 无实机 | CI 三平台矩阵建立后由 CI 验证编译，实机互通按 V1.0 验收清单执行 |
| 网络切换恢复 | 需真实网络变更 | V1.0 稳定期实测（09 验收：断网、休眠） |

## 5. 复现命令

```bash
cd poc/iroh-poc
cargo build --release
cargo test --release                       # Spike E 路径安全单测
./target/release/iroh-poc.exe relay        # 终端 1：自托管 relay
./target/release/iroh-poc.exe recv --relay --out-dir out   # 终端 2：接收端（打印 endpoint_id）
./target/release/iroh-poc.exe send --id <endpoint_id> --relay http://127.0.0.1:3340 --file <路径>  # 终端 3
# 直连场景：recv 不加 --relay，send 用 --ip <接收端 direct_addr>
```

## 6. 结论

iroh 1.6 通过本机全部可执行验证：编译、双进程互通、端到端校验落盘、自托管 Relay 部署与握手、仅凭公钥+Relay 建连、路径自动迁移。作为 Transora P2P 网络栈的风险已从"候选"降级为"本机已验证、跨网待验"。支撑 ADR-0002。
