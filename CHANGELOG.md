# 变更日志

## Android 审计上报（2026-12-18，commit 9b8773c）

- **FFI**：`transfer-done` 事件补全审计字段（peer/bytes/file_count/connection）；
  `FfiPolicyManager` 增加 `configure_audit`（凭证配置）与 `record_transfer`
  （纳管时记录最小元数据并后台 flush，独立 runtime 不阻塞 UI）
- **Android**：设置页新增「控制面地址 + 设备 token + 拉取企业策略」；凭证持久化于应用沙箱
  SharedPreferences（正式版改 Keystore）；启动时自动配置审计；传输完成事件自动上报
- **本地验证**：WSL 内 `cargo check` FFI 通过（**首次本地验证 FFI 编译**，此前仅 CI）；
  CI android-build（Kotlin 编译 + APK）通过

## WSL2 环境与跨 OS 实测（2026-12-18，commit 1ac66e9 起）

- **CI**：Linux test job 上传 `transora-cli-linux` 与 `transora-app-linux` 二进制产物；
  三平台同机传输冒烟（`scripts/ci/smoke.sh`）；Linux GUI 启动冒烟（xvfb）
- **托盘降级**：托盘创建失败（无桌面/AppIndicator 环境）不再阻断应用启动
- **WSL2 Ubuntu 24.04 环境**：Go 1.25、Rust stable、gcc 13、WebKitGTK 运行时（root+阿里云直连）；
  控制面 `go vet`+`go test` 本地跑通；**Linux 侧 core+cli 测试 86/86 本地通过**（Windows cargo 缓存离线复用 +
  `cargo fetch --target` 补 Linux 专属依赖）；Linux 桌面壳在 WSLg 真实启动运行
- **Windows↔Linux 跨 OS 互传实测通过**：Windows CLI ⇄ WSL2（CI 产物二进制）双向 16 MiB，
  协议 v2、`lan_direct`、SHA-256 双向一致、白名单自动接收（验收清单"三平台两两组合"的
  Windows↔Linux 组合，CLI 层）

## CLI 审计上报（2026-12-14，commit 32b2eb2）

- 新 `control` 子命令：保存控制面凭证（URL 入 settings，token 经 DPAPI/Unix 0600 保护文件）
- 发送/接收完成时记录最小元数据并批量上报（与桌面端同一 AuditQueue；纳管且凭证齐全才生效，
  失败保留队列）；CLI 与桌面端审计能力对齐

## Android 分组同步与文档刷新（2026-12-14，commits cc83e7c → 34f7cb4）

- **Android 分组同步**：FFI `FfiPolicyManager::sync_groups`/`group_names`（`refresh` 后自动同步，
  失败保留旧值）；设置页展示「所属分组」
- **文档**：路线图进度状态刷新（CI 全绿、V2.0 客户端闭环）；验收清单增补
  （三平台构建 ✅、测试 87/87、CLI↔CLI 同机端到端证据；剩余门槛收敛为实机项）

## 设备组同步（2026-12-14，commits a56d4e7 → 1dd5276）

- **服务端**：`GET /v1/groups/effective`（设备 token，只返回本设备所属分组；仅审批设备可用）
- **桌面端**：`fetch_device_groups` 命令（复用已存控制面凭证），策略拉取后自动同步分组；
  策略面板展示「所属分组」；同步失败保留旧值、不影响策略生效
- 测试：设备视角查询、无 token 401、未审批 403

## API Token 与分页（2026-12-14，commits bbb0675 → 00cbd1f）

- **设备列表分页（bbb0675）**：`GET /v1/devices` 确定性排序（设备 ID）+ `limit/offset/total`，
  参数夹取与非法回退
- **API Token 生命周期（b359c30）**：`ph_` 前缀、仅存 SHA-256 哈希（明文只在创建响应出现一次）、
  scope 白名单最小化（devices/policies/groups/audit/webhook 读写）、过期时间、撤销、LastUsed；
  全部管理接口升级为「管理员 token 或带 scope 的 API token」双轨鉴权；
  `POST/GET /v1/orgs/{id}/tokens`、`POST /v1/orgs/{id}/tokens/{tid}/revoke`

## 策略来源展示（2026-12-14，commit e8f3458）

- core `PolicyManager`：缓存格式升级为 `{policy, scope}`（向后兼容旧纯策略格式），
  `refresh` 捕获控制面 `effective_scope`，新增 `last_scope()`
- 桌面 `get_policy` / FFI `FfiPolicyInfo` / 桌面 UI / Android 设置页均展示生效来源
  （组织级 / 分组级 / 设备级；未知时隐藏）
- 测试：scope 持久化、旧缓存兼容、refresh 捕获（87 个测试全绿）

## 作用域策略合并（2026-12-14，commits 6233db1 → 7f3c1f2）

- **org→group→device 三级覆盖**：`effectivePolicy` 按设计稿 §4 优先级合并，响应带
  `effective_scope`（org|group|device，客户端向前兼容忽略未知字段）
- **组/设备级策略接口**：`PUT/DELETE /v1/orgs/{id}/groups/{gid}/policy`、
  `PUT/DELETE /v1/orgs/{id}/devices/{device_id}/policy`（管理员鉴权、字段校验、版本按作用域递增、
  管理操作入审计）
- 多组归属取组 ID 字典序最小者的策略（确定性；正式实现按组优先级字段）
- 测试：三级生效/清除回退/多组确定性

## 控制面加固批次（2026-12-14，commits d9c3019 → Webhook）

- **限流（d9c3019）**：写操作按 Bearer token 维度固定窗口限流（默认 120 次/分钟），
  超限 429 + `Retry-After`；GET/HEAD 放行；读/写不同 token 独立计数
- **设备组服务端（34967b7）**：`POST/GET /v1/orgs/{id}/groups`、成员增删（幂等、组织内设备校验）、
  删除分组；跨组织隔离（403/404）；管理员 token 鉴权；含生命周期与隔离测试
- **审计导出**：`GET /v1/orgs/{id}/audit/export?format=csv|json&since=`
  （管理员鉴权、上限 10000 条、隐私字段白名单）
- **Webhook**：`PUT /v1/orgs/{id}/webhook` 配置推送地址（URL 校验、密钥不回显）；
  审计事件异步推送，`X-Transora-Timestamp` + `X-Transora-Signature: sha256=HMAC(secret, ts.body)`
  防篡改/防重放；PoC 不重试（失败仅日志）

## 审计上报与端到端冒烟（2026-12-14，commits 92b8cc9 → 73aee6b）

- **核心审计队列（92b8cc9）**：`transora_core::audit::AuditQueue`——白名单字段事件、
  有界队列（1000 条丢最旧）、批量上报（≤200/次）、失败保留重试、RFC3339 客户端时间（无 chrono 依赖）
- **桌面端上报（73aee6b）**：纳管状态下发送/接收/浏览器会话完成时记录最小元数据并后台批量上报；
  控制面凭证持久化（base 入 settings，token 用 DPAPI/Unix 0600 保护文件存储），供离线刷新与审计
- **本机端到端冒烟**：CLI 接收端 + 发送端同机互传 8 MiB（协议 v2），SHA-256 一致、双方历史入库、
  自动接收白名单生效——无第二台设备时也可验证核心链路

## 企业策略端到端批次（2026-12-12 ~ 12-14，commits 5dc544a → 7901c46）

- **UI 策略面板（5dc544a）**：设置页展示纳管状态/策略摘要/上次拉取，控制面地址与设备 token 拉取入口；
  token 用后即清、不回显；无旁路开关
- **控制面审计（8bb4e21）**：`POST /v1/audit` 批量上报（设备 token、白名单字段与枚举校验、服务端定归属）、
  `GET /v1/orgs/{id}/audit` 管理员查询（result/since/limit）；隐私测试确认文件名/路径不入库
- **控制面策略写入（fbdf49b）**：`PUT /v1/orgs/{id}/policy`（管理员鉴权、字段校验、版本递增、管理审计）；
  与设备拉取闭环测试
- **CLI 正式版雏形（8fdee51）**：全局 `--json`、`devices`、`history` 子命令
- **FFI 策略门面（8fdee51）**：`FfiPolicyManager`（info/refresh/check_transfer/check_relay/check_external_device）
- **Android 消费策略（4a03edb）**：启动先加载策略缓存并过滤违规 Relay；发送前文件数/大小/外部设备校验；
  设置项 Relay 校验；策略状态展示（纳管/摘要/上次拉取）
- **浏览器消费策略（7901c46）**：页面拉取 `/v1/policies/effective`、localStorage 缓存（离线可用）、
  上传前文件数/单文件大小校验；token 用后即清

## 功能收尾批次（2026-12-12，commits 49dc2f2 → d1f667b）

### V2.0 客户端策略模块（49dc2f2）
- `transora-core::policy::PolicyManager`：策略缓存（`policy.json`）、`refresh()` 拉取
  `GET /v1/policies/effective`（Bearer 设备 token，10s 超时）、失败保留缓存（离线可用）
- **未纳管放行**：从未收到企业策略时不强制任何限制，个人版行为不变；收到后全链路强制
- 桌面端接线：发送/接收/浏览器会话的传输上限与外部设备校验、Relay 白名单（设置与启动）、
  `get_policy` / `refresh_policy` 命令（只读展示，无旁路开关）
- 测试：缓存往返/损坏回退/离线保留/纳管前后行为（含本地 TCP 假控制面）

### 浏览器大文件分块（e5e7300 → d1f667b）
- wasm：`JsSha256` 增量摘要（WebCrypto 无增量接口）、上传三阶段
  `begin_upload`/`upload_chunk`/`finish_upload`、接收 `receive_next` 回调流式交付
- Web 页面：`File.slice()` 1 MiB 分块上传（两遍扫描：摘要→发送）、
  File System Access API 直接写盘（内存恒定），不支持时回退内存分段

### Android 深链重构（a22032d → 4fe358b）
- `DeepLinkBus`：SharedFlow 事件总线 + 冷启动 pending 暂存，替代 Activity 持有 ViewModel 转发
- JVM 单测（pending 保留最新、冷启动消费后清空、实时事件不重不漏）；CI 加 `testDebugUnitTest`

## CI 首跑修复（2026-12-12，commits 664f47d → 4f42f05）

- GitHub Actions 首跑 5 轮修复后 7/7 job 全绿（三平台 test、wasm、uniffi、android-build、控制面）
- CI 配置：test 加 `working-directory: app` 与前端构建/Linux GTK 依赖；`setup-android` v3→v4；
  deny.toml 补 `Unlicense`/`BSL-1.0`；workspace `exclude` 声明 transora-ffi 独立构建
- 顺带修复的真实缺陷：
  - Go：`crypto/rand` 缺失导入；`main_test.go` 包位置错误
  - Rust：密钥文件改为 0600 直接创建（原先先 chmod 后写，Linux 上失败且存在权限窗口）；
    顶层符号链接改用 `symlink_metadata` 拒绝（原先 `metadata` 会跟随链接）
  - Android FFI：`get_retry_paths` 生命周期错误；Kotlin 空安全 ×2 与失效 Compose 导入
- 文档：仓库首页 01~11 规划文档移至 `docs/planning/`；git 历史清除 164 MiB 测试产物

## V1.0 开发中（2026-12-09）

### Phase 0：技术验证（commit a1dafd5）
- 仓库审查、环境备忘（企业代理配置）
- Spike A：iroh 1.6 双进程互通、自托管 Relay、裸 QUIC 对照
- Spike D/E/F：Windows 文件系统语义、路径安全、性能基线
- ADR-0001~0004：仓库基线、iroh 网络栈、密码学身份、Tauri 框架
- LICENSE：Apache-2.0

### Phase 1：V1.0 基础设施（commits 28becf3 → 3d9143c）
- `transora-core`：错误类型、设备身份（Ed25519）、路径安全、协议、SQLite 迁移、传输状态机
- `connectivity`：UDP 广播发现（签名验证/防重放）、6 位配对码（限速/锁定）、传输会话
- Tauri 壳：Endpoint 生命周期、发现/接受循环、命令与事件
- UI：设备列表、配对、发送、接收确认、进度、历史、设置
- 断点续传（接收端 `.part` 实测进度，发送端 seek）、取消/重试
- NSIS 安装包

### Phase 2：稳定性（commit 7600bb8）
- 中断保留 `.part`；真实中断→重试→续传端到端测试
- 磁盘空间预检、文件冲突三策略（覆盖确认/自动重命名/拒绝）
- 性能基准：512 MiB = 36.3 MiB/s（含落盘+SHA-256）
- cargo audit：0 漏洞
- 三平台 CI 矩阵

### V1.0 收尾（commit dca5bfe）
- 系统托盘驻留（可配置）、单实例锁、拖放发送
- clippy `-D warnings` 零警告

### V1.1 Spike B（commit 85b927e）
- iroh wasm 构建 spike；企业 DLP（Cobra DocGuard）阻塞 clang 读源文件
- CI 增加 wasm-browser-spike job（Linux 无 DLP）

### V1.0 计划内补强（commit f8efe77）
- 文件夹递归发送（目录结构保留、符号链接拒绝）
- 迁移 v3：发送路径持久化（重试跨会话）
- 日志脱敏：错误日志仅输出种类（文件名/路径不出日志）
- 协议文档 `docs/protocol.md`（v1 正式化）
- V1.0 验收自查表（09 逐项对照）
- README 更新、deny.toml（许可证合规，CI 执行）

### 验收补强（commit e666713）
- 真实连接类型判定（lan_direct / p2p_direct / relay，历史列表展示）
- 协议模糊测试（7000+ 随机/畸形输入不 panic）
- 双设备实测手册 `docs/testing-manual.md`

### V1.1 开发启动（commit 1ebc9b9）
- 浏览器临时会话：一次性邀请（60min/一次性）、会话撤销/过期、握手 + 多轮上传
- 桌面端：ALPN/accept 分支、UI 邀请/会话管理、接收确认复用、入库（relay）
- wasm 客户端 join/upload（构建验证留 CI）
- 协议文档 §10

### V1.1 双向传输与 Web 客户端（commit a12b28b）
- 桌面→浏览器发送（复用会话连接）；wasm receive_next（流式接收+本地 SHA-256）
- Web 客户端 app/browser/（邀请解析/能力检测/上传/接收/离开提示）
- CI 生成 wasm pkg artifact

### V1.2 Android 迭代（前台服务/二维码/深链）
- TransferForegroundService（dataSync）：传输进度时启动、完成停止
- 二维码：配对码卡片内嵌生成；扫码配对（ZXing）- 深链：transora:pair 自动配对、transora://join 提示浏览器

### V1.5 性能 + V1.2 迭代
- 接收端读/写流水线（channel 解耦 + 8MB BufWriter + 单次 sync）：512 MiB 36.3→60.1 MiB/s
- FFI：cancel_transfer / get_retry_paths；transfer-done 事件携带接收路径
- Android：进度取消按钮、接收文件保存到系统下载（MediaStore）、深链引用化
- 中断集成测试改用 64MB 场景（适配流水线写缓冲）

### V1.5 协议 v2：多文件并发（transora/transfer/2）
- 任务级多流：控制流 Manifest/Ack/TaskResult + 每文件独立流（FileHeader/FileResult）
- 发送并发窗口 4；接收端每流独立流水线；一致性校验（文件级 vs 任务级）
- 设备间传输切 v2（Tauri/FFI）；浏览器会话保持 v1
- 100×1MiB：23.5 → 64.2 MiB/s（+173%）；v2 集成测试 4/4（并发/单文件/续传）

### V1.5 剩余项：设备别名/收藏、历史筛选、CLI、Relay 文档
- 迁移 v4：devices.alias/favorite；设备星标置顶与别名编辑（UI）
- 历史筛选（全部/发送/接收）与清空
- transora-cli（开发者预览）：identity/discover/send/recv，安全 UX 显式确认 +
  白名单自动接收；同机双进程端到端验证（拒绝/自动接收/校验一致）
- docs/relay-deployment.md：自托管 Relay 部署/指标/企业注意

### V1.5 补齐：设备组与历史导出
- 迁移 v5：device_groups/device_group_members（级联删除）
- groups 模块 CRUD；历史 export_json
- Tauri：list/create/delete_group、add/remove_device_to_group、export_history
- UI：设备组卡片（创建/删除/成员展示）、设备行分组按钮、历史导出按钮

### 兼容与策略与国际化
- 协议 v2→v1 自动回退（connect_transfer）：旧客户端可互通；兼容集成测试 2/2
- core policy 模块：企业策略本地强制执行（Relay/外部设备/文件限制/平台），5 单测
- UI 国际化 zh/en（i18n.ts 字典 + 语言切换），设置区新增语言选择

### 自适应并发与邀请前缀（计划最后两项）
- 协议 v2 发送并发窗口按文件大小/CPU 自适应（小文件≤8 流、大文件 2 流），100×1MiB 59.9 MiB/s（持平，大文件避免磁盘竞争）
- 浏览器邀请链接前缀可配置（settings 持久化 + UI 输入框），替代硬编码占位

### 无障碍、密钥保护、兼容回退、策略模块、国际化
- UI 无障碍：星标/别名/分组按钮 aria-label、进度条 role=progressbar、接收弹窗 role=dialog+aria-modal、语言选择 aria-label
- 身份密钥 Windows DPAPI 用户作用域加密（魔数头 TRSKDP01 + 旧明文兼容）；测试 7/7（含加密不可见明文/旧格式兼容）

### V2.0 预研：控制面设计稿
- docs/design/control-plane.md：领域模型/API/策略执行模型/认证/部署/非目标（未实现）

### V1.2 Spike C（UniFFI）
- uniffi 0.33 proc-macro 导出：身份/路径校验/协议编码/结构化错误，Windows 编译通过
- Kotlin 绑定生成被 DLP 阻塞（askama 模板），CI `uniffi-android-spike` job 兜底
