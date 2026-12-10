# ADR-0005：代码签名、公证与自动更新方案

- 状态：已接受（方案定型；激活依赖密钥/账号采购）
- 决策日期：2026-12-10
- 负责人：用户 + Claude
- 关联：`08_WORK_BREAKDOWN.md` Phase 1（三平台打包、签名/公证流程研究）、ADR-0004

## 背景

Phase 1 要求"三平台打包、安装、签名/公证流程研究"。当前 NSIS 打包可用但无签名
（Windows SmartScreen 会告警）；无自动更新。本 ADR 定型方案与激活路径。

## 1. 代码签名方案（按平台）

### Windows（NSIS 安装包 + exe）

| 方案 | 成本 | 效果 | 评估 |
|---|---|---|---|
| **Azure Trusted Signing**（推荐） | $9.99/月 | 微软托管证书，SmartScreen 即时建立信任，无需实体 USB 令牌 | 个人/小团队最优；需微软合作伙伴 ID 或个人验证（审核数天） |
| OV 代码签名证书（Sectigo/DigiCert 等） | $200–500/年 | SmartScreen 信誉需积累数周；私钥在令牌/云 HSM | 传统方案 |
| EV 代码签名证书 | $400–700/年 | SmartScreen 立即信任；企业验证严格 | 商用后升级选项 |
| 不签名 | 0 | SmartScreen/杀软告警，需文档安抚 | 当前状态；小范围试用可接受 |

**决策**：正式发布前采购 **Azure Trusted Signing**（性价比与体验最优）；过渡期
不签名发布，README/发布说明提供"为什么告警"说明。tauri 打包签名走
`signtool` + Trusted Signing（tauri.conf.json `bundle.windows.signCommand` 或
环境变量注入），激活时补充配置。

### macOS（.app/.dmg）

- **Apple Developer Program**（$99/年）→ Developer ID Application 证书
  `codesign --deep --force --options runtime` + `notarytool` 公证 + `stapler`。
- 无签名分发：Gatekeeper 阻止（需右键绕过），体验差 → macOS 正式分发**必须**签名+公证。
- tauri 打包环境变量：`APPLE_CERTIFICATE`、`APPLE_ID`、`APPLE_TEAM_ID` 等自动公证。
- **决策**：macOS 实机验证与发布同步推进（当前无 macOS 环境，签名流程文档化待激活）。

### Linux（AppImage/deb）

- 无强制签名体系；可选 GPG 签名 AppImage + 仓库元数据签名。
- **决策**：V1.0 不签名；自托管下载页提供 SHA-256 清单。

## 2. 自动更新方案（tauri-plugin-updater）

### 设计

- **更新通道**：GitHub Releases（`https://github.com/<org>/transora/releases/latest/download/latest.json`）
  ——零运维起步；V2.0 企业自托管时切换自有端点（配置可换）。
- **签名**：tauri updater 要求 minisign 风格密钥对——**私钥仅存发布机**（不在仓库），
  公钥写入 `tauri.conf.json` `plugins.updater.pubkey`。
- **端点清单格式**：`latest.json` 由发布脚本生成（版本/平台产物 URL/签名）。
- **客户端**：tauri-plugin-updater 注册 + UI"检查更新"入口；下载后校验签名再安装。

### 激活步骤（文档化，`docs/release-process.md`）

1. `npx @tauri-apps/cli signer generate` 生成更新密钥对；公钥入 `tauri.conf.json`，
   私钥入发布机环境变量（`TAURI_SIGNING_PRIVATE_KEY`）。
2. `Cargo.toml` + `main.rs` 启用 `tauri-plugin-updater`（当前代码预留，未注册——
   避免无密钥时显示不可用的更新入口，符合"不把未实现功能伪装为可用"约束）。
3. CI tag 构建（现有 `build-windows-installer` job）追加生成 `latest.json` 与签名。
4. UI 检查更新按钮仅在 `updater` 插件注册后渲染。

### 风险

| 风险 | 缓解 |
|---|---|
| 更新私钥泄露 | 仅发布机持有；泄露即轮换密钥 + 用户手动重装 |
| 更新服务器不可达 | 更新失败静默提示手动下载；不做强制更新 |
| GitHub Releases 在企业网络不可达 | V2.0 自托管端点 |

## 3. 发布流程决策汇总

| 阶段 | Windows | macOS | Linux | 自动更新 |
|---|---|---|---|---|
| 当前（试用） | 无签名 + 说明文档 | 不分发 | SHA-256 清单 | 关闭 |
| 正式个人版 | Azure Trusted Signing | Developer ID + 公证 | SHA-256 清单 | GitHub Releases 端点 |
| V2.0 企业 | 同上（企业账号） | 同上 | 同上 + GPG | 自托管端点可配 |

## 4. 回滚路径

- 签名：不签名分发始终可行（移除 signCommand）。
- 更新：插件未注册即关闭；清单回退到旧版本 URL 即"回滚发布"。
