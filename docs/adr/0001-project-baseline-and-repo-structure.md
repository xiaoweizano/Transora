# ADR-0001：项目基线与仓库结构

- 状态：已接受
- 决策日期：2026-12-09
- 负责人：用户 + Claude（资深产品工程师角色）
- 关联：`docs/reports/00_REPO_REVIEW.md`、`08_WORK_BREAKDOWN.md` Phase 0

## 背景

仓库初始为 13 份纯规划文档，无 git、无代码、无许可证。需建立可执行的仓库基线，使后续 PoC 与 Phase 1 开发有统一落点。

## 决策

1. 采用 `git`，默认分支 `main`，提交信息为简洁中文。
2. 目录结构：
   - 根目录：规划文档 `01`~`11`、`README.md`、`CLAUDE.md`（保持原位，作为产品/工程事实来源）。
   - `docs/adr/`：架构决策记录（本文件为第一个）。
   - `docs/reports/`：阶段审查报告与环境备忘。
   - `poc/`：技术验证代码（Spike A/D/E），独立于正式工程，允许快速废弃。
   - Phase 1 起建立正式 Rust workspace（`app/` 内含 Tauri shell 与核心 crate），与 `poc/` 分离。
3. `.gitattributes` 统一 LF；`.gitignore` 排除 `target/`、`node_modules/`、本地 SQLite 文件。
4. LICENSE：**Apache-2.0**（用户 2026-12-09 确认），`LICENSE` 文件已落盘；全部直接依赖（iroh/quinn/tauri 等）为 MIT OR Apache-2.0 双许可，兼容。

## 后果

- 规划文档与实现代码同仓，文档漂移通过 ADR 与验收清单约束。
- `poc/` 代码不进入正式构建，避免验证代码影响工程质量。

## 回滚路径

目录结构调整仅为移动文件，无技术成本。
