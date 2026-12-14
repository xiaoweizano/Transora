package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// API Token 生命周期测试：创建（哈希存储/明文只现一次）→ 鉴权 → scope 越权 → 过期/撤销。

func newTokenTestMux(t *testing.T) http.Handler {
	t.Helper()
	db := &DB{
		path: t.TempDir() + "/db.json",
		Orgs: map[string]*Org{}, Devices: map[string]*Device{},
		Policies: map[string]*Policy{}, Groups: map[string]*Group{},
		GroupPolicies: map[string]*Policy{}, DevicePolicies: map[string]*Policy{},
		APITokens: map[string]*APIToken{},
	}
	s := &server{db: db}
	m := http.NewServeMux()
	m.HandleFunc("POST /v1/orgs", s.createOrg)
	m.HandleFunc("POST /v1/devices", s.registerDevice)
	m.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	m.HandleFunc("GET /v1/devices", s.listDevices)
	m.HandleFunc("PUT /v1/orgs/{id}/policy", s.updatePolicy)
	m.HandleFunc("GET /v1/orgs/{id}/audit", s.listAudit)
	m.HandleFunc("POST /v1/orgs/{id}/tokens", s.createAPIToken)
	m.HandleFunc("GET /v1/orgs/{id}/tokens", s.listAPITokens)
	m.HandleFunc("POST /v1/orgs/{id}/tokens/{tid}/revoke", s.revokeAPIToken)
	return m
}

func TestAPITokenLifecycle(t *testing.T) {
	mux := newTokenTestMux(t)
	orgID, adminToken, _, _ := setupOrgWithDevice(t, mux)

	// 创建（未知 scope 拒绝）
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/tokens", adminToken, map[string]any{
		"name": "CI", "scopes": []string{"bogus"},
	}); w.Code != http.StatusBadRequest {
		t.Errorf("未知 scope 应 400，得到 %d", w.Code)
	}
	w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/tokens", adminToken, map[string]any{
		"name": "CI", "scopes": []string{"devices:read"},
	})
	if w.Code != http.StatusCreated {
		t.Fatalf("创建失败: %d %s", w.Code, w.Body.String())
	}
	var created struct {
		ID    string `json:"id"`
		Token string `json:"token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &created)
	if !strings.HasPrefix(created.Token, "ph_") {
		t.Errorf("明文应带 ph_ 前缀: %s", created.Token)
	}

	// 明文可读设备列表（devices:read）
	req := httptest.NewRequest("GET", "/v1/devices?org_id="+orgID, nil)
	req.Header.Set("Authorization", "Bearer "+created.Token)
	w2 := httptest.NewRecorder()
	mux.ServeHTTP(w2, req)
	if w2.Code != http.StatusOK {
		t.Errorf("token 读设备列表应 200，得到 %d %s", w2.Code, w2.Body.String())
	}

	// scope 越权：devices:read 不能改策略
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", created.Token, map[string]any{
		"relay_allowed": true, "external_devices": false, "max_file_bytes": 1024,
		"max_files_per_task": 3, "allowed_platforms": []string{"windows"},
	}); w.Code != http.StatusForbidden {
		t.Errorf("越权应 403，得到 %d", w.Code)
	}

	// 撤销后失效（幂等撤销本身仍 200）
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/tokens/"+created.ID+"/revoke", adminToken, nil); w.Code != http.StatusOK {
		t.Errorf("撤销失败: %d", w.Code)
	}
	req = httptest.NewRequest("GET", "/v1/devices?org_id="+orgID, nil)
	req.Header.Set("Authorization", "Bearer "+created.Token)
	w2 = httptest.NewRecorder()
	mux.ServeHTTP(w2, req)
	if w2.Code != http.StatusForbidden {
		t.Errorf("撤销后应 403，得到 %d", w2.Code)
	}
}

func TestAPITokenHashOnlyAndExpiry(t *testing.T) {
	mux := newTokenTestMux(t)
	orgID, adminToken, _, _ := setupOrgWithDevice(t, mux)

	w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/tokens", adminToken, map[string]any{
		"name": "过期", "scopes": []string{"audit:read"},
		"expires_at": "2000-01-01T00:00:00Z",
	})
	var created struct {
		Token string `json:"token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &created)

	// 列表元数据不含哈希/明文
	if w := doJSON(t, mux, "GET", "/v1/orgs/"+orgID+"/tokens", adminToken, nil); w.Code != 200 {
		t.Fatalf("列表失败: %d", w.Code)
	} else if body := w.Body.String(); strings.Contains(body, created.Token) || strings.Contains(body, `"hash"`) {
		t.Errorf("列表不得包含明文/哈希: %s", body)
	}

	// 过期 token → 403
	req := httptest.NewRequest("GET", "/v1/orgs/"+orgID+"/audit", nil)
	req.Header.Set("Authorization", "Bearer "+created.Token)
	w2 := httptest.NewRecorder()
	mux.ServeHTTP(w2, req)
	if w2.Code != http.StatusForbidden {
		t.Errorf("过期 token 应 403，得到 %d", w2.Code)
	}
}
