# Transora 传输协议 v1（实现同步文档）

与 `app/crates/transora-core` 实现同步维护。变更协议语义必须递增版本并更新本文件。

## 1. 传输层

- QUIC（iroh 1.6 / noq），TLS 1.3，**连接即互相认证**：双方以 Ed25519 公钥作为 EndpointId，TLS 证书绑定节点密钥（ADR-0003）。
- ALPN：`transora/transfer/1`（配对使用独立 ALPN `transora/pairing/1`）。
- Relay 仅转发加密 QUIC 流，无法解密内容；直连可用时自动迁移离开 Relay。

## 2. 消息编码

所有控制消息：

```
[4 字节大端长度 N][N 字节 JSON]
```

- N 上限 1 MiB（`MAX_MANIFEST_BYTES`），超限拒绝。
- JSON 为 `{"t": <消息类型>, "v": <载荷>}`（serde tag/content）。
- 文件数据为**裸字节流**，不进入 JSON；以 `FileDone` 消息分界。

## 3. 消息类型

### Manifest（发送端 → 接收端）

```json
{"t":"Manifest","v":{
  "protocol_version": 1,
  "task_id": "t-<毫秒时间戳>",
  "files": [{"name":"相对/路径.txt","size":123,"sha256":"<64 hex>"}]
}}
```

- `name` 为不可信输入：接收端必须经 `paths::validate_relative_name`（拒绝绝对路径、
  `..`、`\`、控制字符、Windows 保留设备名、>255 字节），`/` 分隔的相对子目录允许。
- `task_id`：重试时复用同一 ID 以触发续传（见 §5）。
- 限制：文件数 ≤ 1024；单文件 ≤ 256 GiB；sha256 必须为 64 hex。

### Ack（接收端 → 发送端）

```json
{"t":"Ack","v":{"accept":true,"reason":null,"resume":[{"name":"a.txt","offset":300000}]}}
```

- `accept=false` 时 `reason` 为用户可读拒绝原因（含磁盘不足、用户拒绝等）。
- `resume`：续传进度。**offset 以接收端本地 `.part` 文件实际大小为准**
  （接收端自测，不信任远端声称的进度）；仅包含 `0 < offset < size` 的条目。
- 接收端在 Ack 前执行：manifest 校验 → 磁盘空间预检（需求含 64 MiB 系统余量）
  → 冲突探测（供 UI 确认覆盖）→ 用户决策。

### FileDone（发送端 → 接收端）

```json
{"t":"FileDone","v":{"name":"a.txt"}}
```

每个文件的字节流结束后发送，作为下一文件的边界事件。

### TaskResult（接收端 → 发送端）

```json
{"t":"TaskResult","v":{"verified":true,"reason":null}}
```

- `verified=true` 仅在**全部文件 SHA-256 校验通过且原子落盘完成后**发送。
- 任一步骤失败（含数据流中断、校验失败）发送 `verified=false` 并附原因。
- 发送端/UI **不得**在收到 `verified=true` 前标记任务成功（产品红线）。

## 4. 接收端落盘语义

1. 写入目标目录内 `<name>.part` 临时文件（流式 SHA-256 同步计算）；
2. 完成且 SHA-256 与 manifest 一致 → 原子 rename 为最终名（Windows MOVEFILE_REPLACE_EXISTING）；
3. 校验失败 → 删除 `.part`，回执 `verified=false`；
4. **网络中断/IO 错误 → 保留 `.part`**，供重试续传；
5. `.part` 大小 ≥ 文件大小（异常残留）→ 视为损坏，从 0 重收；
6. 冲突策略：覆盖（用户确认）/ 自动重命名 `name (1).ext`（`paths::unique_target_path`）；
7. 路径安全：`safe_target_path` 逐级检查符号链接，任何一级指向接收目录外即拒绝。

## 5. 断点续传

1. 接收端探测每个 manifest 文件对应 `.part` 的实际大小 → Ack.resume；
2. 发送端对每个有 offset 的文件 `seek(offset)` 后继续发送剩余字节；
3. 接收端续传时先把 `.part` 已有字节从磁盘**重读进哈希器**（保证全文件一次
   SHA-256 语义），再 append 新数据；
4. 续传中若发现 `.part` 比探测时短（并发修改）→ 报「续传进度失效」，任务失败；
5. 重试使用同一 `task_id`；跨会话重试依赖本地库 `transfer_files.source_path`。

## 6. 配对协议（ALPN `transora/pairing/1`）

消息同上编码（4B 长度 + JSON）：

- `PairRequest { code, display_name, platform }`：请求方 → 发起方；
- `PairResponse { accepted, reason, display_name, platform }`：发起方 → 请求方。

配对码：6 位数字，120 秒有效，3 次错误锁定 60 秒。连接已由 QUIC TLS 完成双方
公钥认证，配对码仅作为「物理在场证明」。配对成功 = 双方设备互信入库。

## 7. 局域网发现

UDP 广播（端口 45565），包格式：

```
MAGIC(8B "TRSORA01") | payload_len(u32 BE) | payload_json | signature(64B Ed25519)
```

签名覆盖 `MAGIC+payload_len+payload`，验证方用 payload 内 `device_id`（公钥）验签；
时间窗 ±30 秒防重放。`payload_json`：`{device_id, display_name, platform, ts_millis, quic_port}`。
发现仅交换最小信息，不广播文件名/内容；未配对设备不授予任何权限。

## 8. 错误与失败语义

| 类别 | 行为 |
|---|---|
| 协议版本不匹配 | Ack 拒绝，原因「协议版本不匹配」 |
| manifest 非法（路径/大小/哈希） | Ack 拒绝并断开 |
| 磁盘空间不足 | Ack 拒绝（预检，不会收一半） |
| 用户拒绝/超时（60s） | Ack 拒绝（`reason` 明确） |
| 数据流中断 | 保留 `.part`，TaskResult 不发送（连接已断）；重试续传 |
| 校验失败 | 删 `.part`，TaskResult verified=false |

## 9. 版本兼容策略

- `PROTOCOL_VERSION` 不匹配即拒绝（v1 无向后兼容期）。
- 未来新增字段一律 `#[serde(default)]` 保持 v1 内兼容；语义变更递增版本并保留旧 ALPN 支持至下个大版本。
## 10. 浏览器临时会话（V1.1，ALPN `transora/browser-session/1`）

浏览器无法 UDP 直连，全部流量经 Relay（WebSocket）转发（仍是端到端加密 QUIC/TLS）。

### 邀请

桌面端生成一次性邀请（32 字节随机 token，60 分钟有效、只能用一次）。
邀请链接携带：`?t=<token>&d=<桌面端 EndpointId>&r=<relay url>`。

### 握手（连接的第一个 bi 流）

浏览器 → 桌面端：
```json
{"token": "<hex64>", "browser": "<UA 摘要>"}
```
桌面端 → 浏览器：
```json
{"ok": true, "reason": null, "desktop_name": "<名称>", "session_id": "<id>"}
```
- token 无效/过期/已使用 → `ok=false` + 原因，连接随后关闭。
- 握手成功后会话有效期 60 分钟，桌面端可随时撤销（撤销即关闭连接）。

### 传输

之后浏览器每个 bi 流 = 一次传输任务，消息与桌面端传输协议完全一致（§3），
dir=浏览器→桌面（上传）。桌面端对每次传输都弹出接收确认（浏览器同样不静默接收）。
浏览器→桌面方向的历史记录 connection_type 记为 `relay`。

### 能力与限制（02 需求 V1.1）

- 浏览器关闭标签页即断开会话，未完成传输在桌面端保留 `.part`（重试可续传）；
- 大文件分块与内存上限由 Web 客户端侧处理（wasm 客户端目前整文件发送，分块为后续优化）；
- SHA-256 由浏览器 WebCrypto 计算后传入。

## 11. 协议 v2：任务级多流并发（ALPN `transora/transfer/2`）

设备间传输默认使用 v2；浏览器会话（§10）保持 v1。

### 结构

- **控制流**（首条 bi 流）：`Manifest` → `Ack`（含续传 offset，同 §3 语义）→ … → `TaskResult`
- **文件流**（每文件一条 bi 流）：
  - 发送端首帧 `FileHeader {task_id, file_index}`，随后为裸字节（`size - resume_offset`），然后 finish；
  - 接收端按 manifest 校验 → 原子落盘 → 尾帧 `FileResult {file_index, verified, reason}`。

### 并发与顺序

- 发送端并发窗口 `MAX_INFLIGHT_FILES = 4`；接收端每条文件流独立处理
  （每文件写线程流水线，见 §4）。
- 文件顺序不保证；任务成功 = 全部文件 `FileResult.verified=true` 且
  `TaskResult.verified=true`（两者不一致视为协议错误）。
- 接收确认（decide）、磁盘预检、冲突策略、续传探测均发生在控制流 Manifest 之后，
  与 v1 完全一致。

### 与 v1 的关系

- 消息体（Manifest/Ack/TaskResult）结构不变；差异仅在流组织。
- v1 保留：浏览器会话、旧客户端互通；服务端按 ALPN 分发。
- 未知/缺失文件流：接收端等待全部 `expected` 条文件流（300 秒保护），
  缺失时 `TaskResult.verified=false`（reason「部分文件未完成」）。
