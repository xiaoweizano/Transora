# ADR-0002：P2P 网络栈选型（iroh vs 裸 QUIC vs libp2p）

- 状态：已接受（本机验证完成；跨网验证遗留项见 Spike A 报告第 4 节）
- 决策日期：2026-12-09
- 负责人：用户 + Claude
- 关联：`docs/reports/02_SPIKE_A_NETWORK.md`、`11_TECH_SPIKES.md` Spike A/B/C

## 背景

`03_ARCHITECTURE.md` 要求：连接优先级为同网直连 > 互联网 P2P > 加密 Relay 兜底；协议端到端加密；跨平台（V1.1 浏览器、V1.2 Android）；Relay 只转发加密流量且无持久化存储。iroh 是文档指定的优先验证候选，需与备选实测比较后才能冻结网络栈。

## 候选方案

| 方案 | 端点身份 | NAT 穿透 | Relay 兜底 | 浏览器 | Android | 许可证 |
|---|---|---|---|---|---|---|
| **iroh 1.6** | Ed25519 公钥即 EndpointId，TLS 证书绑定节点密钥 | 内置（relay 协助打洞 + 路径迁移） | 内置，自托管 iroh-relay 可行 | wasm 分支存在（待实测） | 纯 Rust，UniFFI 路线 | MIT OR Apache-2.0 |
| 裸 QUIC（quinn 0.11） | 无，需自建证书/信任体系 | 无 | 无 | 无（需 WebRTC 或 ws 网关） | 可行但全部自建 | MIT OR Apache-2.0 |
| libp2p 0.57 | PeerId（密钥派生） | DCUtR + relay（需自行编排多协议栈） | circuit relay |rust-libp2p 无浏览器端（js-libp2p 生态分裂，双端两套实现） | 可行但绑定复杂 | MIT OR Apache-2.0 |
| WebRTC（ICE/STUN/TURN） | 不适用桌面 Rust（dtls-srtp 栈） | 内置 | TURN | 原生 | 原生但 Rust 侧无成熟栈 | 各组件不一 |

## 实验环境与数据

见 `02_SPIKE_A_NETWORK.md`。要点：

- iroh Windows 编译通过；双进程直连 5 ms 建连、54.8 MiB/s 落盘吞吐（瓶颈为磁盘，网络层上限 ~197 MiB/s）。
- 自托管 Relay 部署成功：仅凭 EndpointId + relay URL 即可建连，iroh 自动迁移到直连路径，relay 仅兜底 —— 与产品连接优先级语义一致。
- 对照组裸 QUIC 证实：身份、穿透、relay、发现四大件全部需要自建，成本不可接受。
- libp2p 未实测：浏览器端需 js-libp2p（与 Rust 端两套协议实现），互操作与维护成本结构性偏高；在 iroh 已通过实测的前提下失去比较必要性（记录为替代路径保留）。

## 决策

1. P2P 网络栈采用 **iroh 1.6**（锁定 1.6.x）。
2. 应用协议（Transora Transfer Protocol）基于 iroh Endpoint + 自定义 ALPN（`transora/transfer/1`），自行定义 manifest/确认/续传语义（不依赖 iroh-blobs，减少协议面与依赖）。
3. Relay 采用自托管 iroh-relay（V1.0 起自建；V2 支持企业自托管地域选择）。
4. 浏览器（V1.1）与 Android（V1.2）评估 iroh wasm / UniFFI 路线，在对应阶段做实测 spike 后再确认。
   - 浏览器 spike 已启动：iroh wasm 分支确认存在、依赖树可编译至 ring；本机构建被企业 DLP 阻塞
     （clang 读源文件被替换为加密视图，见 `docs/reports/05_SPIKE_B_BROWSER.md`），CI Linux 环境无此
     限制，wasm 构建验证已加入 CI（`wasm-browser-spike` job）。
   - Android spike 已启动：UniFFI 0.33 proc-macro 导出（身份/路径校验/协议编码/结构化错误）
     在 Windows 编译通过，证明 transora-core 可无侵入暴露给 Kotlin；Kotlin 绑定生成器（askama
     模板）被同一 DLP 阻塞，CI `uniffi-android-spike` job 兜底（`docs/reports/07_SPIKE_C_ANDROID_UNIFFI.md`）。

## 风险与缓解

| 风险 | 缓解 |
|---|---|
| 跨 NAT 成功率未实测（本机限制） | V1.0 稳定期两台真实设备实测；协议不假设 P2P 必成，失败路径可解释（产品约束） |
| iroh API 变动（0.x→1.0 有破坏史） | Cargo.lock 锁定；网络层封装在 `connectivity` 模块内，不外泄 iroh 类型 |
| 浏览器 wasm 支持未实测 | V1.1 阶段首任务即 wasm 构建验证，失败则回退方案为"桌面↔浏览器经桌面代理会话" |

## 回滚/替代路径

若 iroh 出现不可接受的缺陷：quinn + 自建身份/穿透/relay 组件（代码资产复用 QUIC 传输层设计）；或 libp2p（接受双端实现成本）。切换成本集中于 `connectivity` 模块（传输协议语义不变）。
