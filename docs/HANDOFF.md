# 移交清单（外部条件触发的工作）

- 更新日期：2026-12-12
- 仓库状态：V1.0–V1.5 功能与代码完成；78 个测试；clippy 零警告；cargo audit 零漏洞；
  **GitHub CI 全绿（7/7 job）**
- 当前阻塞：**实机验收**（第二台设备）与**发布决策**（签名/证书）

## 1. 网络代理恢复后（1 条命令）

`transora-ffi`（V1.2）因 uniffi tokio 依赖需在线拉取一次而暂为独立 crate：

```bash
cd app
cargo build --manifest-path crates/transora-ffi/Cargo.toml   # 首次会拉取依赖
# 成功后：
# 1) 去掉 app/Cargo.toml 的 exclude = ["crates/transora-ffi"] 并加回 members
# 2) crates/transora-ffi/Cargo.toml 的依赖恢复 workspace = true（可选）
# 3) cargo test --workspace 确认回归
```

状态（2026-12-12）：该 crate 在 CI `android-build` job 已验证可编译（NDK 交叉编译 + 绑定生成 + APK）；
本机仍被 DLP 阻塞（uniffi_bindgen 的 askama 模板读取），合回 workspace 仍需按上述步骤在可用网络环境执行。

## 2. GitHub 推送后（CI 首跑清单）— ✅ 已完成（2026-12-12，5 轮修复后全绿）

首跑暴露的问题与修复（已随 commit 664f47d → 4f42f05 落库）：

| Job | 首跑结果 | 修复 |
|---|---|---|
| `test`（×3 平台） | 工作目录缺 `app/`；Linux 缺 GTK 依赖；`generate_context` 需要前端 dist 与 `icons/icon.png`；Linux 密钥权限顺序 bug；顶层符号链接检查 bug；macOS 并发度测试与核数相关 | `working-directory: app` + 前端构建步骤 + Linux apt 依赖 + 补图标；顺手修复 `identity.rs`（0600 创建）与 `transfer.rs`（`symlink_metadata`）两个真实缺陷 |
| `wasm-browser-spike` | `web-sys` 缺 `Navigator`/`Window` feature | Cargo.toml 补 feature |
| `uniffi-android-spike` | ✅ 直接通过 | — |
| `android-build` | `setup-android@v3` 安装已废弃的 `tools` 包失败；FFI 借用错误；Kotlin 编译错误 ×3 | 升 `@v4`；`lib.rs` 生命周期修复；Kotlin `orEmpty()` ×2、删除失效导入 |
| `control-plane-poc` | `crypto/rand` 缺导入；测试文件包位置错 | 归位 `cmd/control/` + 补导入 |
| `cargo-deny` | `Unlicense`/`BSL-1.0` 不在 allow | deny.toml 补两项（均 OSI 认证） |

遗留警告已清理（2026-12-12，commit b35b835）：actions 升级至 Node 24 版本
（checkout v7 / setup-go v7 / setup-node v7 / upload-artifact v7 / setup-java v6 / gradle v6），
控制面 `setup-go cache: false` 关闭无 go.sum 的缓存提示。

CI 产物：`browser-wasm-pkg`（部署到 `app/browser/pkg/`）、`uniffi-kotlin-bindings`、
`transora-android-apk`。

## 3. 第二台设备到位后

按 `docs/testing-manual.md` 执行（约 40 分钟），结果回填
`docs/reports/06_V1_ACCEPTANCE_CHECKLIST.md`，届时可正式标记 V1.0 里程碑完成。

已减轻：**Windows↔Linux 组合已在 WSL2 上完成 CLI 层双向实测**（2026-12-18）；
GUI 桌面端互传/配对人工/休眠唤醒仍待双机。

补充（WSL 环境，2026-12-18 建立）：WSL2 Ubuntu 24.04 内已装 Go 1.25（`~/sdk/go`，控制面测试本地跑通）、
Rust stable、gcc 13 与 WebKitGTK 运行时（root + 阿里云直连安装；注意 WSL 内 `sudo` 需密码，
用 `wsl -u root` 执行安装）。**Linux 侧 core+cli 测试 86/86 本地通过**（复用 Windows cargo 缓存离线构建；
Linux 专属依赖用 `cargo fetch --target x86_64-unknown-linux-gnu` 在 Windows 侧补齐）。
Linux 桌面壳二进制（CI artifact）已在 WSLg 实际启动运行；Linux CLI 二进制从 CI artifact `transora-cli-linux` 获取。
GitHub/Go/Rust 分发需代理 `192.168.137.2:7890`；阿里云镜像对 WSL 直连可达（无需代理）。

## 4. 发布决策（用户/公司）

按 `docs/adr/0005-signing-and-updates.md` + `docs/release-process.md`：
1. Windows：Azure Trusted Signing 采购（审核数天）
2. macOS：Apple Developer Program（$99/年）
3. 更新密钥：`tauri signer generate` → 公钥入 `tauri.conf.json` → 插件注册
4. tag 触发 `build-windows-installer`

## 5. 企业 IT 沟通要点（DLP 白名单）

本次开发确认企业 DLP（Cobra DocGuard）阻塞以下构建路径（CI 无此问题）：

| 进程/路径 | 影响 | 建议 |
|---|---|---|
| `clang.exe` / LLVM | wasm（iroh ring）构建 | 加入开发工具白名单 |
| `rustc.exe` 读取 `.h`/模板（askama） | uniffi-bindgen 编译 | 同上（或仅开发目录豁免） |
| `go.exe` 构建（crypto C/汇编） | Go 控制面 PoC | 同上 |

另：本机 shell 出网依赖代理 `192.168.1.2:7890`（`docs/reports/01_ENV_NOTES.md`），
代理对 `index.crates.io` / `static.crates.io` 间歇不可用。

## 6. 后续开发建议（V2.0 正式启动时）

1. 控制面 PoC → 正式实现：按设计稿换 PostgreSQL + 迁移 + OIDC（先确认目标客户优先级）
2. ~~客户端 policy 模块（transora-core）：消费 `/v1/policies/effective` 并本地强制~~
   → **已完成（2026-12-12，49dc2f2 + 后续批次）**：`PolicyManager`（缓存/拉取/离线保留/未纳管放行），
   桌面端、Android（FFI）、浏览器（页面）三端均已消费；控制面补审计与策略写入接口；
   剩余：正式控制面（PostgreSQL/OIDC）联调
3. 审计上报（最小元数据）端到端联调 → **桌面端 + CLI + Android 已完成（73aee6b / 32b2eb2 / 9b8773c）**；
   浏览器会话按设计由桌面端主机侧记录；正式控制面联调待 V2.0 正式化
4. 设备组服务端化 → **三端完成（2026-12-14，34967b7 → 34f7cb4）**：
   分组 CRUD/成员管理、org→group→device 三级策略合并、设备视角分组查询、
   桌面与 Android 均同步并在策略面板展示所属分组

## 7. 已记录的遗留（低优先级）

- ~~浏览器会话大文件分块（当前整块发送）~~ → **已完成（2026-12-12，e5e7300）**：
  wasm 新增增量 SHA-256、上传三阶段分块（`begin_upload`/`upload_chunk`/`finish_upload`）、
  接收回调流式交付；Web 页面支持 File System Access API 直接落盘（内存恒定）
- ~~深链正式实现建议 Flow/Event 总线（Android 当前用 Activity 引用转发）~~ → **已完成（2026-12-12，a22032d）**：
  `DeepLinkBus`（SharedFlow + 冷启动 pending），Activity 不再持有 ViewModel，附 JVM 单测
- `chrono` unmaintained（iroh 传递依赖，无漏洞，随升级观察）