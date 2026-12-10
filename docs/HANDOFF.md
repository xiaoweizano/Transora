# 移交清单（外部条件触发的工作）

- 更新日期：2026-12-10
- 仓库状态：V1.0–V1.5 功能与代码完成；68/68 测试；clippy 零警告；cargo audit 零漏洞
- 当前阻塞：**验证环境**（代理/CI/设备/证书），非开发工作

## 1. 网络代理恢复后（1 条命令）

`transora-ffi`（V1.2）因 uniffi tokio 依赖需在线拉取一次而暂为独立 crate：

```bash
cd app
cargo build --manifest-path crates/transora-ffi/Cargo.toml   # 首次会拉取依赖
# 成功后：
# 1) 在 app/Cargo.toml 的 members 中加回 "crates/transora-ffi"
# 2) crates/transora-ffi/Cargo.toml 的依赖恢复 workspace = true（可选）
# 3) cargo test --workspace 确认回归
```

## 2. GitHub 推送后（CI 首跑清单）

推送仓库（含 `.github/workflows/ci.yml`）后确认以下 job 全绿：

| Job | 预期验证点 | 可能的小修 |
|---|---|---|
| `test`（×3 平台） | macOS/Linux 编译与测试首次验证 | Linux 上 socket2/SO_REUSEADDR 行为、路径测试差异 |
| `wasm-browser-spike` | iroh wasm 构建 + Web 客户端 pkg 产物 | wasm 端 `SendStream` API 细节（未在本机构建过） |
| `uniffi-android-spike` | Kotlin 绑定生成 | 绑定生成参数（uniffi.toml 已配） |
| `android-build` | NDK 交叉编译 + APK | Compose/ZXing 编译问题（未在本机编译过） |
| `control-plane-poc` | Go vet/test + HTTP 冒烟 | — |
| `cargo-deny` | 许可证合规 | 如遇未知许可证可加 allow 规则 |

CI 产物：`browser-wasm-pkg`（部署到 `app/browser/pkg/`）、`uniffi-kotlin-bindings`、
`transora-android-apk`。

## 3. 第二台设备到位后

按 `docs/testing-manual.md` 执行（约 40 分钟），结果回填
`docs/reports/06_V1_ACCEPTANCE_CHECKLIST.md`，届时可正式标记 V1.0 里程碑完成。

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
2. 客户端 policy 模块（transora-core）：消费 `/v1/policies/effective` 并本地强制
3. 审计上报（最小元数据）端到端联调
4. 设备组服务端化（当前为本地分组）

## 7. 已记录的遗留（低优先级）

- 浏览器会话大文件分块（当前整块发送）
- 深链正式实现建议 Flow/Event 总线（Android 当前用 Activity 引用转发）
- 大量小文件已通过 v2 达 64.2 MiB/s，更大规模可考虑接收端并发度自适应
- `chrono` unmaintained（iroh 传递依赖，无漏洞，随升级观察）