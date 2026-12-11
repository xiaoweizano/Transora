// Transora 控制面 PoC（V2.0，设计稿对应的可运行原型）。
//
// 范围（docs/design/control-plane.md §9）：组织 / 设备审批 / 策略拉取 三接口闭环。
// 存储用 JSON 文件 + 内存缓存（PoC 用途；正式实现按设计稿换 PostgreSQL + 迁移）。
// 鉴权简化：组织管理员 token 与设备 token 由注册时生成（正式实现换 OIDC）。
//
// 运行：go run ./cmd/control -addr 127.0.0.1:8800 -data ./control-data.json
package main

import (
	"crypto/rand"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"sync"
	"time"
)

// ── 数据模型 ──

type Org struct {
	ID         string `json:"id"`
	Name       string `json:"name"`
	AdminToken string `json:"-"` // 管理员令牌（不序列化到导出）
	CreatedAt  string `json:"created_at"`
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

type DB struct {
	mu       sync.Mutex
	path     string
	Orgs     map[string]*Org    `json:"orgs"`
	Devices  map[string]*Device `json:"devices"`
	Policies map[string]*Policy `json:"policies"` // org_id → policy
}

func loadDB(path string) (*DB, error) {
	db := &DB{path: path, Orgs: map[string]*Org{}, Devices: map[string]*Device{}, Policies: map[string]*Policy{}}
	if b, err := os.ReadFile(path); err == nil {
		if err := json.Unmarshal(b, db); err != nil {
			return nil, err
		}
	}
	return db, nil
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
	if r.Header.Get("Authorization") != "Bearer "+org.AdminToken {
		s.err(w, http.StatusForbidden, "admin token invalid")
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
		if !ok || r.Header.Get("Authorization") != "Bearer "+org.AdminToken {
			s.err(w, http.StatusForbidden, "admin token invalid")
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
			s.writeJSON(w, http.StatusOK, s.db.Policies[dev.OrgID])
			return
		}
	}
	s.err(w, http.StatusUnauthorized, "unknown device token")
}

// 设备列表（管理员）
// GET /v1/devices?org_id=
func (s *server) listDevices(w http.ResponseWriter, r *http.Request) {
	orgID := r.URL.Query().Get("org_id")
	s.db.mu.Lock()
	defer s.db.mu.Unlock()
	org, ok := s.db.Orgs[orgID]
	if !ok {
		s.err(w, http.StatusNotFound, "org not found")
		return
	}
	if r.Header.Get("Authorization") != "Bearer "+org.AdminToken {
		s.err(w, http.StatusForbidden, "admin token invalid")
		return
	}
	out := []*Device{}
	for _, d := range s.db.Devices {
		if d.OrgID == orgID {
			out = append(out, d)
		}
	}
	s.writeJSON(w, http.StatusOK, out)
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
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) {
		s.writeJSON(w, http.StatusOK, map[string]string{"status": "ok"})
	})

	log.Printf("Transora 控制面 PoC 监听 %s（数据: %s）", *addr, *dataPath)
	if err := http.ListenAndServe(*addr, mux); err != nil {
		log.Fatal(err)
	}
}
