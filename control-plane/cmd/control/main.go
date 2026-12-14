// Transora 控制面 PoC（V2.0，设计稿对应的可运行原型）。
//
// 范围（docs/design/control-plane.md §9）：组织 / 设备审批 / 策略拉取 三接口闭环。
// 存储用 JSON 文件 + 内存缓存（PoC 用途；正式实现按设计稿换 PostgreSQL + 迁移）。
// 鉴权简化：组织管理员 token 与设备 token 由注册时生成（正式实现换 OIDC）。
//
// 运行：go run ./cmd/control -addr 127.0.0.1:8800 -data ./control-data.json
package main

import (
	"bytes"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/csv"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"net/url"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// ── 数据模型 ──

type Org struct {
	ID         string `json:"id"`
	Name       string `json:"name"`
	AdminToken string `json:"-"` // 管理员令牌（不序列化到导出）
	CreatedAt  string `json:"created_at"`
	// Webhook（V2.0 告警/集成）：审计事件推送地址与 HMAC 密钥（密钥不序列化）
	WebhookURL    string `json:"webhook_url,omitempty"`
	WebhookSecret string `json:"-"`
}

type Device struct {
	ID          string `json:"id"` // iroh EndpointId
	OrgID       string `json:"org_id"`
	DisplayName string `json:"display_name"`
	Platform    string `json:"platform"`
	Status      string `json:"status"` // pending | approved | revoked
	DeviceToken string `json:"-"`
	LastSeenAt  string `json:"last_seen_at,omitempty"`
	CreatedAt   string `json:"created_at"`
}

type Policy struct {
	Version int    `json:"version"`
	OrgID   string `json:"org_id"`
	// 简化字段（正式实现为完整 JSON schema，见设计稿）
	RelayAllowed     bool     `json:"relay_allowed"`
	RelayURLs        []string `json:"relay_urls"`
	ExternalDevices  bool     `json:"external_devices"`
	MaxFileBytes     int64    `json:"max_file_bytes"`
	MaxFilesPerTask  int      `json:"max_files_per_task"`
	AllowedPlatforms []string `json:"allowed_platforms"`
}

// APIToken：管理员/集成用的长期令牌（V2.0 开发者生态）。
// 安全（设计稿 §5）：仅存 SHA-256 哈希（不落明文）；前缀 ph_；scope 最小化；可过期/撤销。
type APIToken struct {
	ID        string   `json:"id"`
	OrgID     string   `json:"org_id"`
	Name      string   `json:"name"`
	Hash      string   `json:"-"` // sha256 hex（明文只在创建响应出现一次）
	Scopes    []string `json:"scopes"`
	CreatedAt string   `json:"created_at"`
	ExpiresAt string   `json:"expires_at,omitempty"` // RFC3339；空 = 不过期
	Revoked   bool     `json:"revoked"`
	LastUsed  string   `json:"last_used,omitempty"`
}

// 可用 scope（最小化；未知 scope 拒绝创建）。
var validScopes = map[string]bool{
	"devices:read": true, "devices:write": true,
	"policies:read": true, "policies:write": true,
	"groups:read": true, "groups:write": true,
	"audit:read": true, "audit:export": true,
	"webhook:write": true,
}

type DB struct {
	mu       sync.Mutex
	path     string
	Orgs     map[string]*Org    `json:"orgs"`
	Devices  map[string]*Device `json:"devices"`
	Policies map[string]*Policy `json:"policies"` // org_id → 组织级策略
	// 作用域策略覆盖（V2.0：服务端按 org → group → device 优先级合并）
	GroupPolicies  map[string]*Policy   `json:"group_policies"`  // group_id → 组级策略
	DevicePolicies map[string]*Policy   `json:"device_policies"` // device_id → 设备级策略
	Groups         map[string]*Group    `json:"groups"`
	APITokens      map[string]*APIToken `json:"api_tokens"` // id → token（哈希存储）
	Audit          []*AuditEvent        `json:"audit"`      // 最小元数据审计事件（追加写）
}

// Group：组织内设备分组（V2.0 团队协作）。
// PoC 仅组织结构（成员管理）；分组级策略分配在正式实现中按 org→group→device 优先级合并。
type Group struct {
	ID        string   `json:"id"`
	OrgID     string   `json:"org_id"`
	Name      string   `json:"name"`
	DeviceIDs []string `json:"device_ids"`
	CreatedAt string   `json:"created_at"`
}

// AuditEvent：传输/管理操作的最小元数据审计。
// 隐私原则（docs/design/control-plane.md §5）：默认不记录文件名、路径或文件内容；
// 仅白名单字段落库，未知字段一律丢弃。
type AuditEvent struct {
	ID          string `json:"id"`
	OrgID       string `json:"org_id"`
	ActorDevice string `json:"actor_device"` // 发起端设备 ID（iroh EndpointId）
	PeerDevice  string `json:"peer_device"`  // 接收端设备 ID（浏览器会话记为 "browser"）
	Direction   string `json:"direction"`    // send | recv
	Bytes       int64  `json:"bytes"`
	FileCount   int    `json:"file_count"`
	Result      string `json:"result"`      // ok | rejected | failed | cancelled
	Connection  string `json:"connection"`  // direct | relay | lan
	OccurredAt  string `json:"occurred_at"` // RFC3339（客户端时钟）
	ReceivedAt  string `json:"received_at"` // RFC3339（服务端时钟）
}

// 上报事件的白名单校验（隐私约束）：只接受已知字段与枚举值。
var (
	validDirections = map[string]bool{"send": true, "recv": true}
	validResults    = map[string]bool{"ok": true, "rejected": true, "failed": true, "cancelled": true}
	validConns      = map[string]bool{"direct": true, "relay": true, "lan": true}
)

const (
	maxAuditBatch       = 200     // 单次上报最多事件数
	maxAuditBytes       = 1 << 20 // 单次上报请求体上限
	maxAuditQueryLimit  = 1000    // 查询返回上限
	auditRetentionTrunc = 10000   // PoC 保留上限（正式实现按组织策略与期限清理）
)

func loadDB(path string) (*DB, error) {
	db := &DB{path: path, Orgs: map[string]*Org{}, Devices: map[string]*Device{}, Policies: map[string]*Policy{}, Groups: map[string]*Group{}, GroupPolicies: map[string]*Policy{}, DevicePolicies: map[string]*Policy{}, APITokens: map[string]*APIToken{}}
	if b, err := os.ReadFile(path); err == nil {
		if err := json.Unmarshal(b, db); err != nil {
			return nil, err
		}
	}
	if db.Orgs == nil {
		db.Orgs = map[string]*Org{}
	}
	if db.Devices == nil {
		db.Devices = map[string]*Device{}
	}
	if db.Policies == nil {
		db.Policies = map[string]*Policy{}
	}
	if db.Groups == nil {
		db.Groups = map[string]*Group{}
	}
	if db.GroupPolicies == nil {
		db.GroupPolicies = map[string]*Policy{}
	}
	if db.DevicePolicies == nil {
		db.DevicePolicies = map[string]*Policy{}
	}
	if db.APITokens == nil {
		db.APITokens = map[string]*APIToken{}
	}
	return db, nil
}

// deviceByToken：按 Bearer 设备 token 查找设备（constant-ish；PoC 线性扫描）。
func (db *DB) deviceByToken(authHeader string) (*Device, bool) {
	for _, d := range db.Devices {
		if "Bearer "+d.DeviceToken == authHeader {
			return d, true
		}
	}
	return nil, false
}

func (db *DB) save() error {
	b, err := json.MarshalIndent(db, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(db.path, b, 0o600)
}

func now() string { return time.Now().UTC().Format(time.RFC3339) }

func randToken() string {
	// PoC：时间 + 随机数即可（正式实现用 crypto/rand 32B）
	b := make([]byte, 16)
	_, _ = rand.Read(b)
	return fmt.Sprintf("%x", b)
}

// ── HTTP handlers ──

type server struct {
	db *DB
}

func (s *server) writeJSON(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	_ = json.NewEncoder(w).Encode(v)
}

func (s *server) err(w http.ResponseWriter, code int, msg string) {
	s.writeJSON(w, code, map[string]string{"error": msg})
}

// 创建组织（返回管理员 token）
// POST /v1/orgs {"name": "..."}
func (s *server) createOrg(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Name string `json:"name"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.Name == "" {
		s.err(w, http.StatusBadRequest, "name required")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org := &Org{ID: randToken()[:8], Name: body.Name, AdminToken: randToken(), CreatedAt: now()}
	s.db.Orgs[org.ID] = org
	// 默认策略
	s.db.Policies[org.ID] = &Policy{
		Version: 1, OrgID: org.ID,
		RelayAllowed: true, ExternalDevices: false,
		MaxFileBytes: 4 << 30, MaxFilesPerTask: 1024,
		AllowedPlatforms: []string{"windows", "macos", "linux", "android"},
	}
	if err := s.db.save(); err != nil {
		s.err(w, http.StatusInternalServerError, err.Error())
		return
	}
	s.writeJSON(w, http.StatusCreated, map[string]any{
		"org_id": org.ID, "admin_token": org.AdminToken,
	})
}

// 设备注册（组织管理员调用）→ pending
// POST /v1/devices {"org_id","display_name","platform"} + Admin token
func (s *server) registerDevice(w http.ResponseWriter, r *http.Request) {
	var body struct {
		OrgID       string `json:"org_id"`
		DeviceID    string `json:"device_id"`
		DisplayName string `json:"display_name"`
		Platform    string `json:"platform"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		s.err(w, http.StatusBadRequest, err.Error())
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[body.OrgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if !s.authorize(w, r, org, "devices:write") {
		return
	}
	if body.DeviceID == "" || body.DisplayName == "" {
		s.err(w, http.StatusBadRequest, "device_id/display_name required")
		return
	}
	if _, exists := s.db.Devices[body.DeviceID]; exists {
		s.err(w, http.StatusConflict, "device already registered")
		return
	}
	dev := &Device{
		ID: body.DeviceID, OrgID: body.OrgID,
		DisplayName: body.DisplayName, Platform: body.Platform,
		Status: "pending", DeviceToken: randToken(), CreatedAt: now(),
	}
	s.db.Devices[dev.ID] = dev
	_ = s.db.save()
	s.writeJSON(w, http.StatusCreated, map[string]any{
		"device_id": dev.ID, "status": dev.Status, "device_token": dev.DeviceToken,
	})
}

// 审批 / 撤销设备（管理员）
// POST /v1/devices/{id}/approve | /revoke
func (s *server) deviceAction(action string) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		deviceID := r.PathValue("id")
		s.db.mu.Lock()
		defer s.db.mu.Unlock()
		dev, ok := s.db.Devices[deviceID]
		if !ok {
			s.err(w, http.StatusNotFound, "device not found")
			return
		}
		org, ok := s.db.Orgs[dev.OrgID]
		if !ok {
			s.err(w, http.StatusNotFound, "org not found")
			return
		}
		if !s.authorize(w, r, org, "devices:write") {
			return
		}
		switch action {
		case "approve":
			if dev.Status == "revoked" {
				s.err(w, http.StatusConflict, "device revoked, re-register required")
				return
			}
			dev.Status = "approved"
		case "revoke":
			dev.Status = "revoked"
		}
		_ = s.db.save()
		s.writeJSON(w, http.StatusOK, map[string]string{"status": dev.Status})
	}
}

// 策略拉取（设备 token）
// GET /v1/policies/effective
func (s *server) effectivePolicy(w http.ResponseWriter, r *http.Request) {
	token := r.Header.Get("Authorization")
	if token == "" {
		s.err(w, http.StatusUnauthorized, "device token required")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	for _, dev := range s.db.Devices {
		if "Bearer "+dev.DeviceToken == token {
			if dev.Status != "approved" {
				s.err(w, http.StatusForbidden, "device not approved (status="+dev.Status+")")
				return
			}
			dev.LastSeenAt = now()
			_ = s.db.save()
			effective, scope := s.effectivePolicyFor(dev)
			// 生效策略 + 来源作用域（客户端忽略未知字段，向前兼容）
			s.writeJSON(w, http.StatusOK, map[string]any{
				"version": effective.Version, "org_id": effective.OrgID,
				"relay_allowed": effective.RelayAllowed, "relay_urls": effective.RelayURLs,
				"external_devices":   effective.ExternalDevices,
				"max_file_bytes":     effective.MaxFileBytes,
				"max_files_per_task": effective.MaxFilesPerTask,
				"allowed_platforms":  effective.AllowedPlatforms,
				"effective_scope":    scope,
			})
			return
		}
	}
	s.err(w, http.StatusUnauthorized, "unknown device token")
}

// effectivePolicyFor：org → group → device 逐级覆盖（整策略替换，级别高者优先）。
// 设备属于多个组时取组 ID 字典序最小者的策略（确定性；正式实现按组优先级字段）。
// 返回 (生效策略, 来源作用域 org|group|device)。
func (s *server) effectivePolicyFor(dev *Device) (*Policy, string) {
	effective, scope := s.db.Policies[dev.OrgID], "org"
	if effective == nil {
		effective = &Policy{OrgID: dev.OrgID}
	}
	// 组级（多组取字典序最小）
	var groupPolicy *Policy
	for _, gid := range s.groupsOf(dev.ID) {
		if p, ok := s.db.GroupPolicies[gid]; ok {
			if groupPolicy == nil || gid < groupPolicy.OrgID {
				groupPolicy = p
			}
		}
	}
	if groupPolicy != nil {
		effective, scope = groupPolicy, "group"
	}
	// 设备级最高
	if p, ok := s.db.DevicePolicies[dev.ID]; ok {
		effective, scope = p, "device"
	}
	out := *effective
	out.OrgID = dev.OrgID
	return &out, scope
}

// groupsOf：设备所属分组 ID（升序）。
func (s *server) groupsOf(deviceID string) []string {
	ids := []string{}
	for gid, g := range s.db.Groups {
		for _, d := range g.DeviceIDs {
			if d == deviceID {
				ids = append(ids, gid)
				break
			}
		}
	}
	sort.Strings(ids)
	return ids
}

// 设备列表（管理员）
// GET /v1/devices?org_id=
// 设备列表（管理员；分页：?org_id=&limit=50&offset=0）。
// GET /v1/devices
func (s *server) listDevices(w http.ResponseWriter, r *http.Request) {
	orgID := r.URL.Query().Get("org_id")
	limit, offset := queryInt(r, "limit", 50, 1, 500), queryInt(r, "offset", 0, 0, 1<<30)
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[orgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if !s.authorize(w, r, org, "devices:read") {
		return
	}
	all := []*Device{}
	for _, d := range s.db.Devices {
		if d.OrgID == orgID {
			all = append(all, d)
		}
	}
	// 确定性排序：按设备 ID
	sort.Slice(all, func(i, j int) bool { return all[i].ID < all[j].ID })
	total := len(all)
	if offset > total {
		offset = total
	}
	end := offset + limit
	if end > total {
		end = total
	}
	s.writeJSON(w, http.StatusOK, map[string]any{
		"items": all[offset:end], "total": total, "limit": limit, "offset": offset,
	})
}

// queryInt：解析整数查询参数（缺省/非法用默认值，并夹取到 [min, max]）。
func queryInt(r *http.Request, key string, def, min, max int) int {
	v := r.URL.Query().Get(key)
	if v == "" {
		return def
	}
	n, err := strconv.Atoi(v)
	if err != nil {
		return def
	}
	if n < min {
		return min
	}
	if n > max {
		return max
	}
	return n
}

// 设备视角：本设备所属分组（设备 token；不含组织内其他分组）。
// GET /v1/groups/effective  Authorization: Bearer <device_token>
func (s *server) effectiveGroups(w http.ResponseWriter, r *http.Request) {
	token := r.Header.Get("Authorization")
	if token == "" {
		s.err(w, http.StatusUnauthorized, "device token required")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	dev, ok := s.db.deviceByToken(token)
	if !ok || dev.Status != "approved" {
		s.err(w, http.StatusForbidden, "device not approved")
		return
	}
	type groupBrief struct {
		ID   string `json:"id"`
		Name string `json:"name"`
	}
	out := []groupBrief{}
	for _, gid := range s.groupsOf(dev.ID) {
		if g := s.db.Groups[gid]; g != nil {
			out = append(out, groupBrief{ID: g.ID, Name: g.Name})
		}
	}
	s.writeJSON(w, http.StatusOK, out)
}

// 设备上报审计事件（批量）。
// POST /v1/audit  Authorization: Bearer <device_token>
// body: {"events":[{actor_device,peer_device,direction,bytes,file_count,result,connection,occurred_at}]}
// 隐私约束：仅白名单字段入库；文件名/路径/内容永不接收。
func (s *server) reportAudit(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Events []AuditEvent `json:"events"`
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxAuditBytes)
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		s.err(w, http.StatusBadRequest, "invalid body")
		return
	}
	if len(body.Events) == 0 || len(body.Events) > maxAuditBatch {
		s.err(w, http.StatusBadRequest, "events count must be 1..200")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	dev, ok := s.db.deviceByToken(r.Header.Get("Authorization"))
	if !ok || dev.Status != "approved" {
		s.err(w, http.StatusForbidden, "device not approved")
		return
	}
	now := now()
	saved := 0
	added := make([]*AuditEvent, 0, len(body.Events))
	for _, raw := range body.Events {
		if !validDirections[raw.Direction] || !validResults[raw.Result] || !validConns[raw.Connection] {
			s.err(w, http.StatusBadRequest, "invalid enum field (direction/result/connection)")
			return
		}
		if raw.Bytes < 0 || raw.FileCount < 0 {
			s.err(w, http.StatusBadRequest, "negative bytes/file_count")
			return
		}
		// 归属与身份以服务端为准：org 取自上报设备，actor 必须与上报设备一致
		event := &AuditEvent{
			ID:          randToken()[:12],
			OrgID:       dev.OrgID,
			ActorDevice: dev.ID,
			PeerDevice:  truncate(raw.PeerDevice, 128),
			Direction:   raw.Direction,
			Bytes:       raw.Bytes,
			FileCount:   raw.FileCount,
			Result:      raw.Result,
			Connection:  raw.Connection,
			OccurredAt:  truncate(raw.OccurredAt, 40),
			ReceivedAt:  now,
		}
		s.db.Audit = append(s.db.Audit, event)
		added = append(added, event)
		saved++
	}
	// PoC 保留上限：超出时丢弃最旧（正式实现按期限与组织策略清理）
	if len(s.db.Audit) > auditRetentionTrunc {
		s.db.Audit = s.db.Audit[len(s.db.Audit)-auditRetentionTrunc:]
	}
	_ = s.db.save()
	// Webhook 推送（异步；未配置则跳过）
	if org, ok := s.db.Orgs[dev.OrgID]; ok {
		dispatchWebhook(org.WebhookURL, org.WebhookSecret, org.ID, added)
	}
	s.writeJSON(w, http.StatusAccepted, map[string]any{"saved": saved})
}

// 管理员查询审计事件（可选过滤：result / since / limit）。
// GET /v1/orgs/{id}/audit?result=ok&since=RFC3339&limit=100  Authorization: Bearer <admin_token>
func (s *server) listAudit(w http.ResponseWriter, r *http.Request) {
	orgID := r.PathValue("id")
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[orgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if !s.authorize(w, r, org, "audit:read") {
		return
	}
	q := r.URL.Query()
	resultFilter := q.Get("result")
	since := q.Get("since")
	limit := maxAuditQueryLimit
	if v := q.Get("limit"); v != "" {
		if n, err := strconv.Atoi(v); err == nil && n > 0 && n < limit {
			limit = n
		}
	}
	out := []*AuditEvent{}
	for i := len(s.db.Audit) - 1; i >= 0 && len(out) < limit; i-- { // 新→旧
		e := s.db.Audit[i]
		if e.OrgID != orgID {
			continue
		}
		if resultFilter != "" && e.Result != resultFilter {
			continue
		}
		if since != "" && e.ReceivedAt < since { // RFC3339 可字典序比较
			continue
		}
		out = append(out, e)
	}
	s.writeJSON(w, http.StatusOK, out)
}

// 更新组织策略（管理员；全量替换，字段校验后 version+1）。
// PUT /v1/orgs/{id}/policy  Authorization: Bearer <admin_token>
func (s *server) updatePolicy(w http.ResponseWriter, r *http.Request) {
	orgID := r.PathValue("id")
	var p Policy
	r.Body = http.MaxBytesReader(w, r.Body, 64<<10)
	if err := json.NewDecoder(r.Body).Decode(&p); err != nil {
		s.err(w, http.StatusBadRequest, "invalid body")
		return
	}
	if msg := validatePolicy(&p); msg != "" {
		s.err(w, http.StatusBadRequest, msg)
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[orgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if !s.authorize(w, r, org, "policies:write") {
		return
	}
	prev := s.db.Policies[orgID]
	if prev != nil {
		p.Version = prev.Version + 1
	} else {
		p.Version = 1
	}
	p.OrgID = orgID
	s.db.Policies[orgID] = &p
	// 管理操作审计（不含凭证/文件数据）
	s.db.Audit = append(s.db.Audit, &AuditEvent{
		ID: randToken()[:12], OrgID: orgID, ActorDevice: "admin",
		PeerDevice: orgID, Direction: "recv", Result: "ok", Connection: "direct",
		FileCount: 0, Bytes: 0, OccurredAt: now(), ReceivedAt: now(),
	})
	if err := s.db.save(); err != nil {
		s.err(w, http.StatusInternalServerError, err.Error())
		return
	}
	s.writeJSON(w, http.StatusOK, p)
}

// 策略字段校验（安全默认值与上限）。
func validatePolicy(p *Policy) string {
	if len(p.AllowedPlatforms) == 0 {
		return "allowed_platforms must not be empty"
	}
	if p.MaxFileBytes <= 0 {
		return "max_file_bytes must be positive"
	}
	if p.MaxFilesPerTask <= 0 || p.MaxFilesPerTask > 100000 {
		return "max_files_per_task must be in 1..100000"
	}
	if len(p.RelayURLs) > 20 {
		return "too many relay_urls"
	}
	return ""
}

// ── 设备组（V2.0 团队协作，PoC：组织结构 + 成员管理） ──

// 创建分组（管理员）。
// POST /v1/orgs/{id}/groups {"name":"研发部"}
func (s *server) createGroup(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Name string `json:"name"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.Name == "" {
		s.err(w, http.StatusBadRequest, "name required")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "groups:write")
	if !ok {
		return
	}
	for _, g := range s.db.Groups {
		if g.OrgID == org.ID && g.Name == body.Name {
			s.err(w, http.StatusConflict, "group name exists")
			return
		}
	}
	group := &Group{
		ID: randToken()[:8], OrgID: org.ID, Name: body.Name,
		DeviceIDs: []string{}, CreatedAt: now(),
	}
	s.db.Groups[group.ID] = group
	_ = s.db.save()
	s.writeJSON(w, http.StatusCreated, group)
}

// 分组列表（管理员）。
// GET /v1/orgs/{id}/groups
func (s *server) listGroups(w http.ResponseWriter, r *http.Request) {
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "groups:read")
	if !ok {
		return
	}
	out := []*Group{}
	for _, g := range s.db.Groups {
		if g.OrgID == org.ID {
			out = append(out, g)
		}
	}
	s.writeJSON(w, http.StatusOK, out)
}

// 分组操作（管理员）：加成员 / 移除成员 / 删除分组。
// POST   /v1/orgs/{id}/groups/{gid}/devices   {"device_id":"..."}
// DELETE /v1/orgs/{id}/groups/{gid}/devices/{device_id}
// DELETE /v1/orgs/{id}/groups/{gid}
func (s *server) groupActions(w http.ResponseWriter, r *http.Request) {
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "groups:write")
	if !ok {
		return
	}
	group, ok := s.db.Groups[r.PathValue("gid")]
	if !ok || group.OrgID != org.ID {
		s.err(w, http.StatusNotFound, "group not found")
		return
	}
	switch {
	case r.Method == http.MethodDelete && r.PathValue("device_id") == "":
		delete(s.db.Groups, group.ID)
		_ = s.db.save()
		s.writeJSON(w, http.StatusOK, map[string]string{"deleted": group.ID})
	case r.Method == http.MethodDelete:
		deviceID := r.PathValue("device_id")
		kept := group.DeviceIDs[:0]
		for _, d := range group.DeviceIDs {
			if d != deviceID {
				kept = append(kept, d)
			}
		}
		group.DeviceIDs = kept
		_ = s.db.save()
		s.writeJSON(w, http.StatusOK, group)
	default: // POST 加成员
		var body struct {
			DeviceID string `json:"device_id"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.DeviceID == "" {
			s.err(w, http.StatusBadRequest, "device_id required")
			return
		}
		// 成员必须是本组织已注册设备
		dev, ok := s.db.Devices[body.DeviceID]
		if !ok || dev.OrgID != org.ID {
			s.err(w, http.StatusBadRequest, "device not in org")
			return
		}
		for _, d := range group.DeviceIDs {
			if d == body.DeviceID {
				s.writeJSON(w, http.StatusOK, group) // 幂等
				return
			}
		}
		group.DeviceIDs = append(group.DeviceIDs, body.DeviceID)
		_ = s.db.save()
		s.writeJSON(w, http.StatusOK, group)
	}
}

// 管理员导出审计（CSV/JSON；支持 since 过滤；导出上限 10000 条）。
// GET /v1/orgs/{id}/audit/export?format=csv|json&since=RFC3339
func (s *server) exportAudit(w http.ResponseWriter, r *http.Request) {
	orgID := r.PathValue("id")
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[orgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if !s.authorize(w, r, org, "audit:export") {
		return
	}
	since := r.URL.Query().Get("since")
	rows := []*AuditEvent{}
	for i := len(s.db.Audit) - 1; i >= 0 && len(rows) < auditRetentionTrunc; i-- {
		e := s.db.Audit[i]
		if e.OrgID != orgID || (since != "" && e.ReceivedAt < since) {
			continue
		}
		rows = append(rows, e)
	}
	switch r.URL.Query().Get("format") {
	case "json", "":
		s.writeJSON(w, http.StatusOK, rows)
	case "csv":
		w.Header().Set("Content-Type", "text/csv; charset=utf-8")
		w.Header().Set("Content-Disposition", `attachment; filename="transora-audit-`+orgID+`.csv"`)
		cw := csv.NewWriter(w)
		_ = cw.Write([]string{
			"id", "actor_device", "peer_device", "direction", "bytes", "file_count",
			"result", "connection", "occurred_at", "received_at",
		})
		for _, e := range rows {
			_ = cw.Write([]string{
				e.ID, e.ActorDevice, e.PeerDevice, e.Direction,
				strconv.FormatInt(e.Bytes, 10), strconv.Itoa(e.FileCount),
				e.Result, e.Connection, e.OccurredAt, e.ReceivedAt,
			})
		}
		cw.Flush()
	default:
		s.err(w, http.StatusBadRequest, "format must be csv or json")
	}
}

// 配置 Webhook（管理员）：url 必填（http/https）；secret 可指定，缺省生成随机值。
// PUT /v1/orgs/{id}/webhook {"url":"https://hooks.example.com/transora","secret":"..."}
func (s *server) updateWebhook(w http.ResponseWriter, r *http.Request) {
	var body struct {
		URL    string `json:"url"`
		Secret string `json:"secret"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		s.err(w, http.StatusBadRequest, "invalid body")
		return
	}
	u, err := url.Parse(body.URL)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		s.err(w, http.StatusBadRequest, "url must be http(s)")
		return
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "webhook:write")
	if !ok {
		return
	}
	org.WebhookURL = body.URL
	if body.Secret != "" {
		org.WebhookSecret = body.Secret
	} else if org.WebhookSecret == "" {
		org.WebhookSecret = randToken()
	}
	_ = s.db.save()
	// 不回显密钥（避免经接口泄露）；PoC 密钥不持久化（重启后需重新配置）
	s.writeJSON(w, http.StatusOK, map[string]any{
		"webhook_url": org.WebhookURL, "secret_set": org.WebhookSecret != "",
	})
}

// dispatchWebhook：向配置的 Webhook 投递审计事件（异步、5s 超时、PoC 不重试）。
// 签名：X-Transora-Signature: sha256=HMAC-SHA256(secret, "timestamp.body")；
// 接收方应校验时间戳窗口（防重放）与签名。
func dispatchWebhook(webhookURL, webhookSecret, orgID string, events []*AuditEvent) {
	if webhookURL == "" || webhookSecret == "" || len(events) == 0 {
		return
	}
	body, err := json.Marshal(map[string]any{"org_id": orgID, "events": events})
	if err != nil {
		return
	}
	go func() {
		ts := strconv.FormatInt(time.Now().Unix(), 10)
		mac := hmac.New(sha256.New, []byte(webhookSecret))
		mac.Write([]byte(ts + "."))
		mac.Write(body)
		sig := hex.EncodeToString(mac.Sum(nil))
		req, err := http.NewRequest(http.MethodPost, webhookURL, bytes.NewReader(body))
		if err != nil {
			return
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("X-Transora-Timestamp", ts)
		req.Header.Set("X-Transora-Signature", "sha256="+sig)
		client := &http.Client{Timeout: 5 * time.Second}
		resp, err := client.Do(req)
		if err != nil {
			log.Printf("webhook 投递失败（PoC 不重试）: %v", err)
			return
		}
		_ = resp.Body.Close()
		if resp.StatusCode >= 300 {
			log.Printf("webhook 返回非 2xx: %d", resp.StatusCode)
		}
	}()
}

// 作用域策略设置（管理员）：PUT 设置覆盖，DELETE 清除回退上级。
// PUT/DELETE /v1/orgs/{id}/groups/{gid}/policy
// PUT/DELETE /v1/orgs/{id}/devices/{device_id}/policy
// 生效优先级：device > group > org（设计稿 §4）。
func (s *server) scopePolicy(scope string) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		var p *Policy
		if r.Method == http.MethodPut {
			p = &Policy{}
			r.Body = http.MaxBytesReader(w, r.Body, 64<<10)
			if err := json.NewDecoder(r.Body).Decode(p); err != nil {
				s.err(w, http.StatusBadRequest, "invalid body")
				return
			}
			if msg := validatePolicy(p); msg != "" {
				s.err(w, http.StatusBadRequest, msg)
				return
			}
		}
		s.db.mu.Lock()
		defer s.db.mu.Unlock()
		org, ok := s.requireAdmin(w, r, "policies:write")
		if !ok {
			return
		}
		var key string
		switch scope {
		case "group":
			gid := r.PathValue("gid")
			g, ok := s.db.Groups[gid]
			if !ok || g.OrgID != org.ID {
				s.err(w, http.StatusNotFound, "group not found")
				return
			}
			key = gid
		default: // device
			key = r.PathValue("device_id")
			dev, ok := s.db.Devices[key]
			if !ok || dev.OrgID != org.ID {
				s.err(w, http.StatusNotFound, "device not found")
				return
			}
		}
		store := s.db.DevicePolicies
		if scope == "group" {
			store = s.db.GroupPolicies
		}
		if p == nil { // DELETE：清除覆盖
			delete(store, key)
			_ = s.db.save()
			s.writeJSON(w, http.StatusOK, map[string]string{"cleared": key})
			return
		}
		// PUT：设置覆盖（版本按该作用域递增；OrgID 字段记录作用域键供合并排序）
		prev := store[key]
		if prev != nil {
			p.Version = prev.Version + 1
		} else {
			p.Version = 1
		}
		if scope == "group" {
			p.OrgID = key
		} else {
			p.OrgID = org.ID
		}
		store[key] = p
		s.db.Audit = append(s.db.Audit, &AuditEvent{
			ID: randToken()[:12], OrgID: org.ID, ActorDevice: "admin",
			PeerDevice: key, Direction: "recv", Result: "ok", Connection: "direct",
			OccurredAt: now(), ReceivedAt: now(),
		})
		_ = s.db.save()
		s.writeJSON(w, http.StatusOK, p)
	}
}

// ── API Token（V2.0 开发者生态）：仅存哈希、scope 最小化、可过期/撤销 ──

// authorize：管理员 token 或具备 scope 的 API token 双轨鉴权。
// API token 识别 `Bearer ph_...` 前缀，SHA-256 哈希比对；检查撤销/过期/scope。
// 失败时已写出 403；成功时 API token 会刷新 LastUsed。
func (s *server) authorize(w http.ResponseWriter, r *http.Request, org *Org, scope string) bool {
	auth := r.Header.Get("Authorization")
	if auth == "Bearer "+org.AdminToken {
		return true
	}
	if strings.HasPrefix(auth, "Bearer ph_") {
		plaintext := strings.TrimPrefix(auth, "Bearer ")
		sum := sha256.Sum256([]byte(plaintext))
		hash := hex.EncodeToString(sum[:])
		for _, t := range s.db.APITokens {
			if t.OrgID != org.ID || t.Hash != hash {
				continue
			}
			if t.Revoked {
				s.err(w, http.StatusForbidden, "token revoked")
				return false
			}
			if t.ExpiresAt != "" && t.ExpiresAt < now() {
				s.err(w, http.StatusForbidden, "token expired")
				return false
			}
			if !scopeAllowed(t.Scopes, scope) {
				s.err(w, http.StatusForbidden, "token missing scope: "+scope)
				return false
			}
			t.LastUsed = now()
			_ = s.db.save()
			return true
		}
	}
	s.err(w, http.StatusForbidden, "admin token invalid")
	return false
}

func scopeAllowed(scopes []string, need string) bool {
	for _, s := range scopes {
		if s == need {
			return true
		}
	}
	return false
}

// requireAdmin：管理员或具备 scope 的 API token（org 取路径参数 {id}）。
func (s *server) requireAdmin(w http.ResponseWriter, r *http.Request, scope string) (*Org, bool) {
	org, ok := s.db.Orgs[r.PathValue("id")]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return nil, false
	}
	if !s.authorize(w, r, org, scope) {
		return nil, false
	}
	return org, true
}

// 创建 API token（管理员）。明文只在创建响应出现一次。
// POST /v1/orgs/{id}/tokens {"name":"CI","scopes":["devices:read"],"expires_at":"2027-12-31T00:00:00Z"}
func (s *server) createAPIToken(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Name      string   `json:"name"`
		Scopes    []string `json:"scopes"`
		ExpiresAt string   `json:"expires_at"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.Name == "" {
		s.err(w, http.StatusBadRequest, "name required")
		return
	}
	if len(body.Scopes) == 0 {
		s.err(w, http.StatusBadRequest, "at least one scope required")
		return
	}
	for _, sc := range body.Scopes {
		if !validScopes[sc] {
			s.err(w, http.StatusBadRequest, "unknown scope: "+sc)
			return
		}
	}
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "tokens:write")
	if !ok {
		return
	}
	plaintext := "ph_" + randToken() + randToken()
	sum := sha256.Sum256([]byte(plaintext))
	t := &APIToken{
		ID: randToken()[:10], OrgID: org.ID, Name: body.Name,
		Hash:      hex.EncodeToString(sum[:]),
		Scopes:    append([]string{}, body.Scopes...),
		CreatedAt: now(), ExpiresAt: body.ExpiresAt,
	}
	s.db.APITokens[t.ID] = t
	_ = s.db.save()
	s.writeJSON(w, http.StatusCreated, map[string]any{
		"id": t.ID, "token": plaintext, "scopes": t.Scopes, "expires_at": t.ExpiresAt,
	})
}

// 列出 API token 元数据（管理员；不含哈希/明文）。
// GET /v1/orgs/{id}/tokens
func (s *server) listAPITokens(w http.ResponseWriter, r *http.Request) {
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "tokens:read")
	if !ok {
		return
	}
	out := []*APIToken{}
	for _, t := range s.db.APITokens {
		if t.OrgID == org.ID {
			out = append(out, t)
		}
	}
	s.writeJSON(w, http.StatusOK, out)
}

// 撤销 API token（管理员；幂等）。
// POST /v1/orgs/{id}/tokens/{tid}/revoke
func (s *server) revokeAPIToken(w http.ResponseWriter, r *http.Request) {
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.requireAdmin(w, r, "tokens:write")
	if !ok {
		return
	}
	t, ok := s.db.APITokens[r.PathValue("tid")]
	if !ok || t.OrgID != org.ID {
		s.err(w, http.StatusNotFound, "token not found")
		return
	}
	t.Revoked = true
	_ = s.db.save()
	s.writeJSON(w, http.StatusOK, map[string]any{"id": t.ID, "revoked": true})
}

// 单行字段截断（防超长输入撑大存储）。
func truncate(s string, n int) string {
	if len(s) <= n {
		return s
	}
	return s[:n]
}

func main() {
	addr := flag.String("addr", "127.0.0.1:8800", "监听地址")
	dataPath := flag.String("data", "control-data.json", "数据文件")
	flag.Parse()

	db, err := loadDB(*dataPath)
	if err != nil {
		log.Fatalf("加载数据失败: %v", err)
	}
	s := &server{db: db}

	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/orgs", s.createOrg)
	mux.HandleFunc("POST /v1/devices", s.registerDevice)
	mux.HandleFunc("GET /v1/devices", s.listDevices)
	mux.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	mux.HandleFunc("POST /v1/devices/{id}/revoke", s.deviceAction("revoke"))
	mux.HandleFunc("GET /v1/policies/effective", s.effectivePolicy)
	mux.HandleFunc("GET /v1/groups/effective", s.effectiveGroups)
	mux.HandleFunc("PUT /v1/orgs/{id}/policy", s.updatePolicy)
	mux.HandleFunc("PUT /v1/orgs/{id}/groups/{gid}/policy", s.scopePolicy("group"))
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}/policy", s.scopePolicy("group"))
	mux.HandleFunc("PUT /v1/orgs/{id}/devices/{device_id}/policy", s.scopePolicy("device"))
	mux.HandleFunc("DELETE /v1/orgs/{id}/devices/{device_id}/policy", s.scopePolicy("device"))
	mux.HandleFunc("PUT /v1/orgs/{id}/webhook", s.updateWebhook)
	mux.HandleFunc("POST /v1/audit", s.reportAudit)
	mux.HandleFunc("GET /v1/orgs/{id}/audit", s.listAudit)
	mux.HandleFunc("GET /v1/orgs/{id}/audit/export", s.exportAudit)
	mux.HandleFunc("POST /v1/orgs/{id}/groups", s.createGroup)
	mux.HandleFunc("GET /v1/orgs/{id}/groups", s.listGroups)
	mux.HandleFunc("POST /v1/orgs/{id}/groups/{gid}/devices", s.groupActions)
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}/devices/{device_id}", s.groupActions)
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}", s.groupActions)
	mux.HandleFunc("POST /v1/orgs/{id}/tokens", s.createAPIToken)
	mux.HandleFunc("GET /v1/orgs/{id}/tokens", s.listAPITokens)
	mux.HandleFunc("POST /v1/orgs/{id}/tokens/{tid}/revoke", s.revokeAPIToken)
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) {
		s.writeJSON(w, http.StatusOK, map[string]string{"status": "ok"})
	})

	// 写操作限流（设计稿 §3：token 维度 429 + Retry-After；PoC 内存固定窗口）
	limiter := newRateLimiter(120, time.Minute)

	log.Printf("Transora 控制面 PoC 监听 %s（数据: %s）", *addr, *dataPath)
	if err := http.ListenAndServe(*addr, limiter.wrap(mux)); err != nil {
		log.Fatal(err)
	}
}
