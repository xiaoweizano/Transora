# 环境备忘：网络代理与工具链配置

本机 shell 出口受企业网络管控，DNS 对外部域名一律拒绝。所有需要外网的命令必须走代理。

## 代理

- 地址：`http://192.168.1.2:7890`（用户提供，局域网内代理）
- 验证命令：
  ```bash
  export https_proxy=http://192.168.1.2:7890 http_proxy=http://192.168.1.2:7890
  curl -sS -o /dev/null -w "%{http_code}\n" https://crates.io/api/v1/crates/iroh
  # 200 即通
  ```

## cargo 代理（已落盘 `~/.cargo/config.toml`）

```toml
[http]
proxy = "http://192.168.1.2:7890"
[https]
proxy = "http://192.168.1.2:7890"
```

## npm（尚未全局配置，需要时执行）

```bash
npm config set proxy http://192.168.1.2:7890
npm config set https-proxy http://192.168.1.2:7890
```

## 注意

- 代理地址若变更，需同步更新本文件与 cargo 配置。
- 沙箱模式下 Bash 无网络且可能拦截代理，需要外网的命令请以非沙箱方式执行。
- crates.io API 裸 curl 需要 UA，否则返回 403。
