# 发布流程（V1.0）

与 ADR-0005 配套。当前阶段：**未签名、无自动更新**；正式发布按本文激活。

## 1. 当前发布（试用）

```bash
# 构建
cd app/ui && npm ci && npm run build && cd ..
npx @tauri-apps/cli build --bundles nsis

# 产物
app/target/release/bundle/nsis/Transora_0.1.0_x64-setup.exe
```

发布配套：
- 生成 `SHA256SUMS.txt`：`certutil -hashfile <exe> SHA256`（Windows）或 `sha256sum`；
- 发布说明中注明"未签名，Windows SmartScreen 提示属预期"；
- 不设置自动更新端点（插件未注册）。

## 2. 正式发布（激活签名后）

### 2.1 Windows 签名（Azure Trusted Signing）

1. 采购 Azure Trusted Signing（$9.99/月），完成身份验证（数天）。
2. 本地/CI 配置 `tauri.conf.json`：

```json
"bundle": {
  "windows": {
    "signCommand": "trusted-signing-cli -e <endpoint> -a <account> -c <cert-profile> -d Transora %1"
  }
}
```

3. 验证：`Get-AuthenticodeSignature <exe>` 显示 Valid。

### 2.2 macOS（需 macOS 发布机）

```bash
export APPLE_CERTIFICATE="<base64 p12>"
export APPLE_CERTIFICATE_PASSWORD="<密码>"
export APPLE_SIGNING_IDENTITY="Developer ID Application: <名称> (<TEAM>)"
export APPLE_ID="<Apple ID>" APPLE_PASSWORD="<App 专用密码>" APPLE_TEAM_ID="<TEAM>"
npx @tauri-apps/cli build --bundles dmg
```

### 2.3 自动更新激活

1. 生成密钥对：
   ```bash
   npx @tauri-apps/cli signer generate -w ~/.tauri/transora-updater.key
   ```
2. 公钥写入 `app/src-tauri/tauri.conf.json`：
   ```json
   "plugins": {
     "updater": {
       "pubkey": "<公钥>",
       "endpoints": ["https://github.com/<org>/transora/releases/latest/download/latest.json"]
     }
   }
   ```
3. `app/src-tauri/Cargo.toml` 增加 `tauri-plugin-updater = "2"`，
   `main.rs` 中 `builder.plugin(tauri_plugin_updater::Builder::new().build())`；
   UI"检查更新"按钮在命令可用时渲染（当前未注册命令 → 不渲染）。
4. 发布机设置 `TAURI_SIGNING_PRIVATE_KEY`（私钥内容）与密码环境变量。
5. tag 发布：CI `build-windows-installer` job 生成安装包、`.sig` 与 `latest.json`。

### 2.4 版本与变更记录

- 版本号：`app/src-tauri/tauri.conf.json` 与 workspace `version` 同步；
- 每个 tag（`v0.1.0`…）对应 `CHANGELOG.md` 段落；
- 发布前必须：`cargo test --workspace`、clippy、cargo audit、cargo deny 全绿。

## 3. 发布检查清单

- [ ] 版本号已更新（Cargo workspace + tauri.conf）
- [ ] CHANGELOG 已更新
- [ ] 54+ 测试全绿；clippy/audit/deny 通过
- [ ] 安装包构建成功，SHA256SUMS 生成
- [ ] （激活后）签名验证通过；更新清单与签名上传
- [ ] 已知限制与 SmartScreen/Gatekeeper 说明写入发布说明