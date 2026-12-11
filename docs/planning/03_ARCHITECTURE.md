# 03 总体技术架构

## 1. 推荐逻辑架构
- Desktop UI：Tauri 2 + React + TypeScript。
- Desktop core：Rust，负责文件系统、传输任务、设备身份、网络连接和平台适配。
- Android：Kotlin + Jetpack Compose（V1.2）。
- Browser：TypeScript Web 客户端（V1.1）。
- Control plane：设备注册、配对/会话协调、策略、目录/信令、审计元数据。
- Data plane：端到端加密的文件数据流，优先设备直连；必要时经 Relay 转发。
- Local persistence：SQLite 候选，用于设备、任务、历史和本地配置。
- Server persistence：V1 可最小化；V2 企业部署再确定 PostgreSQL 等持久化方案。

## 2. 控制面与数据面分离
控制面只处理身份、会话建立、策略和必要元数据；数据面传输文件字节。控制面不可获得文件解密密钥。Relay 只转发加密流量，不把文件作为云存储持久化。

## 3. 技术候选（不得跳过验证）
- P2P/QUIC/Relay：优先评估 iroh。验证平台支持、NAT 穿透行为、Relay 运行模式、版本兼容、浏览器/Android 支持路线、许可证和运维成本。
- 若 iroh 不满足跨平台/浏览器/移动端需求，再比较 libp2p、WebRTC（ICE/STUN/TURN）或自定义 QUIC 方案。
- 不要默认将 iroh 与 ICE/STUN/TURN 叠加；先明确各方案的连接建立模型与边界。
- 信令/控制服务：Go 是候选，需比较部署复杂度、生态和团队维护成本。
- 本地数据库：SQLite 候选；必须定义迁移、加密敏感字段和损坏恢复策略。

## 4. 模块边界
- identity：设备身份、密钥、信任关系。
- discovery：局域网发现与广播策略。
- pairing：二维码/短码/邀请链接、过期与撤销。
- connectivity：直连探测、NAT 穿透、Relay 选择与回退。
- transfer：分块、并发、校验、续传、冲突处理。
- policy：本地策略与企业策略合并。
- history：本地历史与企业审计事件。
- platform：Windows/macOS/Linux/Android/browser 适配。
- control-server：身份、信令、策略和审计 API。
- relay-server：仅转发加密数据流。

## 5. 关键架构约束
- 传输协议必须版本化、可协商。
- 客户端不得信任来自远端的路径或文件名；需安全规范化与路径穿越防护。
- 任何网络连接失败都必须可解释；不得无限重试。
- 断点续传必须绑定文件标识/分块校验，避免错误拼接。
- Relay 不应写入持久化文件缓存；必要缓冲应有上限、超时和清理。
- 所有服务器 API 需鉴权、限流和审计。
