# Transora Web 客户端（V1.1）

浏览器临时会话页面：通过邀请链接加入桌面端会话，上传/下载文件（全部经 Relay，
端到端加密）。

## 构建 wasm

wasm 模块来自 `poc/browser-wasm`（受企业 DLP 限制，本机无法构建；CI 的
`wasm-browser-spike` job 会构建并上传产物）。

在无 DLP 的环境：

```bash
cd poc/browser-wasm
cargo build --release --target wasm32-unknown-unknown
wasm-bindgen --target web \
  --out-dir ../../app/browser/pkg \
  target/wasm32-unknown-unknown/release/transora_browser_spike.wasm
```

## 部署

`app/browser/` 为纯静态站点：将 `index.html`、`style.css`、`main.js` 与构建出的
`pkg/` 一起部署到任意静态服务器（或本地 `npx serve app/browser`）。

桌面端“生成邀请链接”时的链接前缀需指向该站点地址（当前为占位
`http://localhost:1421/`，可用桌面端设置的 link 前缀后续开放配置）。

## 限制（V1.1）

- 需要桌面端配置 Relay（浏览器无法 UDP 直连）。
- 关闭标签页即断开会话；未完成传输在桌面端保留 `.part`，重试可续传。
- 大文件整块发送（分块流式列为后续优化）；SHA-256 由 WebCrypto 计算。
- 不承诺浏览器后台持续传输。