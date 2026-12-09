# Transora — 项目规划与 Claude Code 开发包

**产品名称：Transora**  
**品牌角色：Capy（卡皮巴拉信使）**  
**产品定位：跨平台、跨网络的点对点文件传输工具**  
**规划范围：V1.0 至 V2.0**

本资料包用于指导 Claude Code 在现有或新建代码仓库中开展产品实现。它是产品与工程规划，不代表其中所有技术候选已经完成验证。

## 文档导航
1. `01_PRODUCT_OVERVIEW.md`：产品愿景、用户、场景、原则与范围
2. `02_REQUIREMENTS.md`：完整功能需求与非功能需求
3. `03_ARCHITECTURE.md`：总体架构、控制面/数据面、候选技术
4. `04_NETWORKING_AND_PROTOCOL.md`：发现、配对、P2P、Relay、传输协议
5. `05_SECURITY_AND_PRIVACY.md`：威胁模型、安全边界与隐私要求
6. `06_UX_UI_BRAND.md`：交互、视觉、品牌与 Capy 角色规范
7. `07_ROADMAP_V1_TO_V2.md`：V1.0—V2.0 版本路线图
8. `08_WORK_BREAKDOWN.md`：阶段、里程碑、任务拆分与依赖
9. `09_ACCEPTANCE_CRITERIA.md`：版本验收与质量门槛
10. `10_DEPLOYMENT_AND_OPERATIONS.md`：服务部署、运维、企业自托管
11. `11_TECH_SPIKES.md`：必须先完成的技术验证
12. `CLAUDE.md`：Claude Code 执行总指引

## 关键产品决策
- 桌面端 V1：Windows、macOS、Linux。
- 桌面技术方向：Tauri 2 + React + TypeScript，核心能力使用 Rust。
- Android：规划在 V1.2 纳入；浏览器参与传输规划在 V1.1。
- 连接策略：优先同网直连，其次互联网 P2P，最后加密 Relay 兜底。
- 不依赖 SMB、不要求固定 IP、不做云盘、不把文件持久化存储在服务端。
- 企业安全边界：不得绕过企业防火墙、网络隔离或管理员策略。
- 网络技术：iroh 是优先验证候选，不应未经 PoC 就把它与 ICE/STUN/TURN 组合定案。
- 信令/控制服务语言可评估 Go；本地任务记录可评估 SQLite。
- 所有传输需支持接收确认、完整性校验、可恢复传输与清晰的安全提示。

## 使用方式
先阅读 `CLAUDE.md`，然后按 `11_TECH_SPIKES.md` 做技术验证，再按 `08_WORK_BREAKDOWN.md` 实施。不要跳过安全、网络和平台兼容性验证。每个里程碑完成后运行对应验收清单。
