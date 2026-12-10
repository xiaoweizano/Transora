# Phase 2 稳定性报告：故障场景、性能与 CI

- 日期：2026-12-09
- 范围：`08_WORK_BREAKDOWN.md` Phase 2（V1.0 稳定性）
- 环境：Windows 10（本机），Rust 1.99.1

## 1. 故障场景矩阵

| 场景 | 实现 | 验证方式 | 结果 |
|---|---|---|---|
| 网络中断（发送/接收中途断连） | `.part` 保留 + 重试续传 | 集成测试 `interrupted_transfer_resumes_on_retry`：真实中断 → `.part` 保留 → 同 task_id 重试 → 逐字节一致 | ✅ |
| 进程崩溃（接收端） | 语义等价于网络中断：`.part` 留存、发送端重试续传 | 同上（崩溃时连接同样中断） | ✅ 等价覆盖 |
| 进程崩溃（发送端） | 任务失败入库，UI 提供"重试"（会话内路径记忆） | 手工路径审查 | ✅（跨会话重试需后续持久化路径，见遗留） |
| 磁盘空间不足 | 传输前预检（`check_disk_space`，含 64 MiB 系统余量），不足则明确拒绝 | 单测 + 拒绝路径 | ✅ |
| 数据损坏（校验失败） | 删除 `.part`（重传无续传意义）、回执 verified=false、不标记成功 | 单测 `receive_file_rejects_hash_mismatch_and_cleans_up` + 集成 | ✅ |
| 损坏的 `.part`（超过文件大小） | 视为不可信进度，从 0 重收 | 集成 `oversized_part_file_resets` | ✅ |
| 文件名冲突 | 弹窗展示冲突清单；覆盖（确认）/ 重命名 `name (1).ext` / 拒绝三种策略 | 单测 `unique_target_path_finds_free_name` + 代码路径 | ✅ |
| 路径穿越 / symlink 逃逸 / 保留设备名 | 传输前 manifest 校验 + 落盘逐级检查 | 10 项单测 | ✅ |
| 休眠唤醒 | 依赖 OS 挂起连接；唤醒后 QUIC 超时由 iroh 层处理，任务失败可重试续传 | 实机场景，待双设备验证 | ⏳ |
| 网络切换（Wi-Fi→有线） | iroh 路径迁移（PoC 已见 relay↔ip 迁移）；桌面网络切换实测待双设备 | 待验证 | ⏳ |

## 2. 性能基线（Phase 2 补充，Windows 本机）

| 场景 | 结果 |
|---|---|
| 512 MiB 单文件（含落盘 + SHA-256 + sync） | 14.09 s = 36.3 MiB/s（V1.5 优化前） |
| 512 MiB（V1.5 流水线化后：读/写并行 + 8MB 缓冲写线程） | 8.51 s = **60.1 MiB/s**（+66%，接近磁盘顺序写上限 74 MiB/s） |
| 100 × 1 MiB（协议 v2 并发 4 流） | 1.56 s = **64.2 MiB/s**（v1 单流 23.5 MiB/s，**+173%**） |
| 64 MiB（Spike A 基线） | 54.8 MiB/s（缓存友好） |
| 网络层上限（裸 QUIC 纯内存） | ~197 MiB/s |
| 顺序写盘上限 | 74 MiB/s（Spike D） |

结论：大文件真实瓶颈为磁盘写速。V1.5 已实施**接收端读/写流水线**（1 MiB 网络读缓冲 + 有界 channel 解耦 + spawn_blocking 8 MB BufWriter 单次 sync），吞吐 36.3 → 60.1 MiB/s；进一步优化（发送端多流、磁盘直写 API）留后续。

## 3. 质量门禁

- `cargo clippy --workspace --all-targets -- -D warnings`：0 警告
- `cargo fmt --all -- --check`：通过
- 测试：43 单测 + 4 端到端集成 = **47/47**
- 依赖审计：cargo audit —— **0 个安全漏洞**；1 个 warning：`chrono 0.4.45` 被标记 unmaintained（RUSTSEC-2026-0543，无修复版本）。来源为 iroh → netwatch/portmapper 的传递依赖，非项目直接依赖；无已知漏洞，记录并随 iroh 升级观察。
- CI：`.github/workflows/ci.yml` 三平台矩阵（windows/macos/ubuntu：fmt + clippy + test + release build），tag 触发 Windows NSIS 打包

## 4. 遗留问题

| 项 | 说明 | 计划 |
|---|---|---|
| 跨会话重试 | 发送端路径记忆仅会话内有效（`send_paths` 内存 Map） | Phase 2+：路径持久化到 transfer_files（本地库用户持有，符合隐私边界）或 UI 重新选择文件 |
| 双设备场景 | 休眠/唤醒/网络切换/真实 NAT 下的续传 | 有第二台设备时实测 |
| macOS/Linux | 无实机 | CI 首次运行后补编译验证结果 |
| 自动更新/签名 | tauri-updater + 证书签名 | 需发布渠道与证书决策（用户侧） |