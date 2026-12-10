# V2.0 控制面设计（设计稿，未实现）

- 状态：**设计稿**（未进入开发；按 07 路线图 V2.0 阶段实施，实施前需重新评审）
- 技术候选：Go（`03_ARCHITECTURE.md`）、PostgreSQL、REST API
- 原则：控制面只做身份/策略/审计元数据；**不承载文件数据流、不持有解密密钥**

## 1. 与数据面的边界

```
                 ┌────────────── 控制面（Go）─────────────┐
客户端 ─────────► │ REST v1: 组织/成员/设备/策略/审计/会话协调 │
                 │ PostgreSQL: 组织数据/策略/审计元数据        │
                 └───────────────────────────────────────┘
客户端 ⇄ 客户端  数据面：iroh QUIC（P2P 或 Relay 转发），控制面无法解密
Relay（iroh-relay） 仅转发加密流量；与控制面分离部署（可同机）
```

- 文件传输**不经过**控制面；Relay 仅转发加密流（V1 已实现自托管）。
- 控制面下发策略与配置，客户端本地执行；控制面通过审计元数据验证执行情况。

## 2. 核心领域模型（PostgreSQL 草案）

```
organizations(id, name, created_at, deleted_at)
members(id, org_id, email, role, status, external_idp_sub)
roles: owner | admin | member            -- 枚举，可扩展
devices(id, org_id, member_id, device_id /*iroh EndpointId*/, display_name,
        platform, status /*pending|approved|revoked*/, last_seen_at, created_at)
device_groups(id, org_id, name)
device_group_members(group_id, device_id)
policies(id, org_id, name, version, definition /*JSON*/, created_at, created_by)
policy_assignments(id, policy_id, target_type /*org|group|device*/, target_id)
audit_events(id, org_id, actor_member_id, actor_device_id, action, object_type,
             object_id, result, meta /*JSON, 最小化*/, created_at)
api_tokens(id, org_id, member_id, name, scope, hashed_secret, expires_at, last_used_at)
invites(id, org_id, email, role, token_hash, expires_at, created_at, accepted_by)
```

策略定义（JSON，版本化）示例：

```json
{
  "version": 1,
  "protocol": {"min": 1, "max": 2},
  "network": {"relay_allowed": true, "relay_urls": ["https://relay.corp.example"],
              "external_devices": false, "allowed_interfaces": ["lan"]},
  "transfer": {"max_file_bytes": 4294967296, "max_files_per_task": 1024},
  "receive": {"auto_accept_trusted": false, "allowed_receive_dirs": ["default"]},
  "platforms": {"allowed": ["windows", "macos", "linux"]}
}
```

## 3. API 设计（REST v1 草案）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/v1/auth/oidc/login` | OIDC 授权码流程（SAML 后续按客户需求） |
| GET | `/v1/me` | 当前成员/组织 |
| GET/POST | `/v1/members` | 成员列表/邀请 |
| PATCH | `/v1/members/{id}` | 停用/角色变更 |
| GET/POST | `/v1/devices` | 设备列表/注册（审批流） |
| POST | `/v1/devices/{id}/approve` / `revoke` | 审批/撤销（撤销即拒绝新会话） |
| GET/POST/PATCH | `/v1/policies` | 策略 CRUD（乐观锁 version） |
| POST | `/v1/policies/{id}/assignments` | 策略分配（org/group/device） |
| GET | `/v1/audit-events` | 审计查询（时间/操作者/对象/结果过滤） |
| GET | `/v1/audit-events/export` | 导出（CSV/NDJSON，保留期配置） |
| GET/POST | `/v1/tokens` | API Token（scope、过期、吊销） |
| POST | `/v1/webhooks` | Webhook 订阅（事件签名） |

通用约定：
- 认证：`Authorization: Bearer <token>`（OIDC 会话或 API token）；
- 组织隔离：所有查询强制 `org_id` 路径/校验（越权即 403）；
- 分页：`?limit&cursor`；错误：RFC 7807（problem+json）；
- 审计：所有写操作产生 `audit_events`（含管理员操作）；
- 限流：按 token/组织维度（429 + Retry-After）。

## 4. 策略执行模型

1. 客户端登录组织后拉取 `/v1/policies/effective`（服务端合并 org→group→device 优先级）。
2. 客户端**本地强制执行**（离线可用）：网络接口/Relay URL/外部设备/接收规则等
   在 core 的 policy 模块内校验（V2 开发时实现）。
3. 客户端在会话结束上报**最小元数据**审计事件（发起者/接收者设备、时间、字节数、
   结果、连接类型；文件名/路径默认不采集，除非企业显式启用并在客户端告知）。
4. 管理员策略变更即时下发（WebSocket/长轮询推送，或客户端定期拉取）；
   成员停用/设备撤销后，服务端拒绝其身份刷新，客户端会话按凭证过期失效。

**不可绕过约束**：客户端不提供策略旁路开关；策略冲突时企业策略优先
（与 `CLAUDE.md` 不可违反约束一致）。

## 5. 认证与安全

- OIDC 优先（Authorization Code + PKCE）；SAML 按客户需求（抽象 IdP 接口）。
- API Token：`ph_` 前缀 + 随机 32 字节，仅存哈希（argon2id），scope 最小化。
- Webhook：HMAC-SHA256 签名 + 时间戳防重放。
- 审计日志：默认不记录文件内容/名称/绝对路径；字段白名单见策略模板。
- 部署：反向代理 TLS（不内置 ACME，交由企业网关）；服务间通信 mTLS（可选）。

## 6. Go 项目结构建议

```
cmd/control/main.go            # 入口（flag/env 配置）
internal/api/                  # HTTP handler（chi/gin 二选一，遵循 std 优先）
internal/auth/                 # OIDC/token/webhook 签名
internal/store/                # PostgreSQL 访问层（sqlc 生成或 pgx）
internal/policy/               # 策略合并/校验（纯函数，便于测试）
internal/audit/                # 审计事件写入/查询/导出
migrations/                    # golang-migrate 版本化迁移
```

## 7. 部署形态（对应 10_DEPLOYMENT_AND_OPERATIONS.md）

- Docker Compose：control + postgres + relay（iroh-relay）+ Caddy/Nginx（TLS）。
- Kubernetes 作为规模化选项（仅客户明确需要时提供）。
- 健康检查：`/healthz`（进程）、`/readyz`（DB 连接）；指标：Prometheus `/metrics`。
- 备份恢复：PostgreSQL 逻辑备份 + 恢复演练脚本；升级：迁移在启动时执行（版本锁）。

## 8. 明确非目标（与产品原则一致）

- 不携带/不存储用户文件内容；无云盘。
- 不绕过企业防火墙/网络隔离（Relay 部署在企业可控网段）。
- 不承诺离线控制面下的策略更新（离线时使用最后一次生效策略并记录时间）。

## 9. 环境验证发现（2026-12-10）

PoC 代码已就绪（`control-plane/`，纯标准库 + JSON 存储），但本机 Go 工具链构建被
企业 DLP 干扰（crypto 内部包的 C/汇编文件对 gcc 进程呈现加密视图，与
`05_SPIKE_B_BROWSER.md` 的 clang 问题同类）。**Go 候选必须在无 DLP 环境（CI）验证**
——CI `control-plane-poc` job 已就绪。若 CI 通过则 Go 候选风险解除；若仍失败，
回退候选：Rust（axum/tokio，与 core 同栈）或 Node/TypeScript，控制面为纯
JSON/HTTP 服务，语言可替换成本低。

## 10. 下一步（V2.0 开发前置）

1. 与目标客户确认 OIDC/SAML 优先级与审计字段清单；
2. 完成 `policy` 合并规则的可测试规格（本设计稿为起点）；
3. 控制面 PoC（Go + PostgreSQL）：组织/设备审批/策略拉取三接口闭环；
4. 客户端 policy 模块（core）与审计上报接口的端到端验证。