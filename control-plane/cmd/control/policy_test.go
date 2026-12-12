package main

import (
	"encoding/json"
	"net/http"
	"testing"
)

// 策略写入 → 设备拉取闭环测试。

func TestUpdatePolicyAndEffectiveFetch(t *testing.T) {
	db := &DB{path: t.TempDir() + "/db.json", Orgs: map[string]*Org{}, Devices: map[string]*Device{}, Policies: map[string]*Policy{}}
	s := &server{db: db}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/orgs", s.createOrg)
	mux.HandleFunc("POST /v1/devices", s.registerDevice)
	mux.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	mux.HandleFunc("PUT /v1/orgs/{id}/policy", s.updatePolicy)
	mux.HandleFunc("GET /v1/policies/effective", s.effectivePolicy)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)

	// 管理员更新策略
	body := map[string]any{
		"relay_allowed": false, "relay_urls": []string{"https://relay.corp.example"},
		"external_devices": false, "max_file_bytes": 1024,
		"max_files_per_task": 3, "allowed_platforms": []string{"windows"},
	}
	w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", adminToken, body)
	if w.Code != http.StatusOK {
		t.Fatalf("更新策略失败: %d %s", w.Code, w.Body.String())
	}
	var updated Policy
	_ = json.Unmarshal(w.Body.Bytes(), &updated)
	if updated.MaxFilesPerTask != 3 || updated.RelayAllowed || updated.Version != 2 {
		t.Errorf("策略未按更新生效（version 应递增到 2）: %+v", updated)
	}

	// 设备拉取生效策略 → 与更新一致
	w = doJSON(t, mux, "GET", "/v1/policies/effective", deviceToken, nil)
	var eff Policy
	if err := json.Unmarshal(w.Body.Bytes(), &eff); err != nil {
		t.Fatalf("拉取失败: %v %s", err, w.Body.String())
	}
	if eff.MaxFileBytes != 1024 || eff.MaxFilesPerTask != 3 || len(eff.AllowedPlatforms) != 1 {
		t.Errorf("设备拉到的策略不一致: %+v", eff)
	}
}

func TestUpdatePolicyAuthAndValidation(t *testing.T) {
	db := &DB{path: t.TempDir() + "/db.json", Orgs: map[string]*Org{}, Devices: map[string]*Device{}, Policies: map[string]*Policy{}}
	s := &server{db: db}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/orgs", s.createOrg)
	mux.HandleFunc("POST /v1/devices", s.registerDevice)
	mux.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	mux.HandleFunc("PUT /v1/orgs/{id}/policy", s.updatePolicy)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)

	good := map[string]any{
		"relay_allowed": true, "external_devices": false,
		"max_file_bytes": 1024, "max_files_per_task": 3,
		"allowed_platforms": []string{"windows"},
	}
	// 设备 token 不能改策略
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", deviceToken, good); w.Code != http.StatusForbidden {
		t.Errorf("设备 token 应 403，得到 %d", w.Code)
	}
	// 非法字段 → 400
	for name, patch := range map[string]func(map[string]any){
		"empty platforms": func(m map[string]any) { m["allowed_platforms"] = []string{} },
		"zero max file":   func(m map[string]any) { m["max_file_bytes"] = 0 },
		"huge file count": func(m map[string]any) { m["max_files_per_task"] = 999999 },
	} {
		m := map[string]any{}
		for k, v := range good {
			m[k] = v
		}
		patch(m)
		if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", adminToken, m); w.Code != http.StatusBadRequest {
			t.Errorf("%s 应 400，得到 %d", name, w.Code)
		}
	}
	// 未知组织
	if w := doJSON(t, mux, "PUT", "/v1/orgs/nope/policy", adminToken, good); w.Code != http.StatusNotFound {
		t.Errorf("未知组织应 404，得到 %d", w.Code)
	}
	// 成功更新 → 版本递增 + 管理操作记入审计
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", adminToken, good); w.Code != http.StatusOK {
		t.Fatalf("合法策略应更新成功: %d %s", w.Code, w.Body.String())
	}
	if len(s.db.Audit) == 0 {
		t.Error("策略更新应产生审计事件")
	}
	if got := s.db.Policies[orgID].Version; got != 2 {
		t.Errorf("版本应递增到 2，得到 %d", got)
	}
}
