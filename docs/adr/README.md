# 架构决策记录（ADR）

每个 ADR 记录一次不可轻易反悔的架构决策。格式遵循 `11_TECH_SPIKES.md` 的决策模板：背景、目标、候选方案、实验环境、测试数据、风险、结论、回滚/替代路径、决策日期与负责人。

## 索引

| ADR | 标题 | 状态 |
|---|---|---|
| [ADR-0001](0001-project-baseline-and-repo-structure.md) | 项目基线与仓库结构 | 已接受 |
| [ADR-0002](0002-network-stack-iroh.md) | P2P 网络栈选型（iroh vs libp2p vs quinn） | 已接受 |
| [ADR-0003](0003-crypto-and-identity.md) | 密码学与设备身份方案 | 已接受 |
| [ADR-0004](0004-app-framework-tauri.md) | 桌面应用框架（Tauri 2） | 已接受 |
| [ADR-0005](0005-signing-and-updates.md) | 代码签名、公证与自动更新方案 | 已接受（待密钥激活） |

## 状态定义

- 提案：已起草，等待 PoC 数据或用户批准。
- 已接受：已批准，实施中。
- 已取代：被更新的 ADR 替代（保留编号）。
- 已废弃：不再执行（保留编号）。
