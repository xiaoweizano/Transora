# WSL2 验证环境脚本（Transora）

WSL2（Ubuntu 24.04）不受 Windows 侧企业 DLP 限制，用于本地验证与跨 OS 实测。
在 Windows 侧通过 `MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- bash /mnt/f/person/Transora/scripts/wsl/<脚本>` 调用
（`MSYS_NO_PATHCONV=1` 防止 Git Bash 改写 `/mnt/...` 路径）。

| 脚本 | 用途 |
|---|---|
| `install-deps.sh` | 最小编译依赖（gcc/make/libc6-dev，阿里云镜像直连；apt 走代理会极慢） |
| `go-verify.sh` | 控制面 `go vet` + `go test`（需 Go 在 `~/sdk/go`；此前只能靠 CI） |
| `deploy-ci-binary.sh` | 把 CI 产物 `transora-cli-linux`（下载到 Windows `%TEMP%\tr-linux`）拷贝到 WSL `~/bin/transora` |
| `start-receiver.sh <sender_id>` | 后台启动接收端（白名单自动接收；日志 `~/recv.log`） |

环境要点：
- WSL 出网：GitHub/Go/Rust 分发需代理 `192.168.137.2:7890`；阿里云镜像直连可达且更快
- 进程状态：`~/tr-data`（身份/库）、`~/tr-recv`（接收）、`~/tr-data`、`~/bin/transora`
- 跨端实测已验证：Windows CLI ⇄ WSL 双向 16 MiB（v2 协议、lan_direct、SHA-256 一致）