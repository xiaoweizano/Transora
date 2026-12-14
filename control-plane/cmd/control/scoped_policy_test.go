package main

import (
	"encoding/json"
	"net/http"
	"testing"
)

// 作用域策略合并测试：device > group > org；清除回退；多组确定性。

func TestScopedPolicyMerge(t *testing.T) {
	_, mux := newGroupTestMux(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)
	// 注册并审批第二台设备（加入组）
	if w := doJSON(t, mux, "POST", "/v1/devices", adminToken, map[string]string{
		"org_id": orgID, "device_id": "dev-b", "display_name": "B", "platform": "linux",
	}); w.Code != http.StatusCreated {
		t.Fatalf("注册失败: %s", w.Body.String())
	}
	if w := doJSON(t, mux, "POST", "/v1/devices/dev-b/approve", adminToken, nil); w.Code != 200 {
		t.Fatalf("审批失败")
	}
	// 组
	w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": "g"})
	var group Group
	_ = json.Unmarshal(w.Body.Bytes(), &group)
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices", adminToken, map[string]string{"device_id": "dev-b"}); w.Code != 200 {
		t.Fatalf("加成员失败")
	}

	// 组织级策略
	orgPolicy := map[string]any{
		"relay_allowed": true, "external_devices": false,
		"max_file_bytes": 4096, "max_files_per_task": 10,
		"allowed_platforms": []string{"windows"},
	}
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/policy", adminToken, orgPolicy); w.Code != 200 {
		t.Fatalf("组织策略失败")
	}

	// dev-a（无覆盖）→ org 生效
	w = doJSON(t, mux, "GET", "/v1/policies/effective", deviceToken, nil)
	var eff map[string]any
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "org" || eff["max_file_bytes"].(float64) != 4096 {
		t.Errorf("dev-a 应 org 生效: %v", eff)
	}

	// 组级覆盖 → dev-b 组生效
	groupPolicy := map[string]any{
		"relay_allowed": false, "external_devices": false,
		"max_file_bytes": 1024, "max_files_per_task": 3,
		"allowed_platforms": []string{"linux"},
	}
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/policy", adminToken, groupPolicy); w.Code != 200 {
		t.Fatalf("组策略失败: %s", w.Body.String())
	}

	// dev-b 拉取（deviceToken 是 dev-a 的；需要 dev-b token —— 经 db 直取）
	// 这里用第二台设备 token 从注册响应拿（重新走注册接口拿 token）
	w = doJSON(t, mux, "POST", "/v1/devices", adminToken, map[string]string{
		"org_id": orgID, "device_id": "dev-b2", "display_name": "B2", "platform": "linux",
	})
	var devB2 struct {
		DeviceToken string `json:"device_token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &devB2)
	if w := doJSON(t, mux, "POST", "/v1/devices/dev-b2/approve", adminToken, nil); w.Code != 200 {
		t.Fatal("审批失败")
	}
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices", adminToken, map[string]string{"device_id": "dev-b2"}); w.Code != 200 {
		t.Fatal("加成员失败")
	}

	w = doJSON(t, mux, "GET", "/v1/policies/effective", devB2.DeviceToken, nil)
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "group" || eff["max_file_bytes"].(float64) != 1024 || eff["relay_allowed"] != false {
		t.Errorf("dev-b2 应 group 生效: %v", eff)
	}

	// 设备级覆盖最高优先
	devicePolicy := map[string]any{
		"relay_allowed": true, "external_devices": true,
		"max_file_bytes": 999, "max_files_per_task": 1,
		"allowed_platforms": []string{"linux"},
	}
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/devices/dev-b2/policy", adminToken, devicePolicy); w.Code != 200 {
		t.Fatalf("设备策略失败: %s", w.Body.String())
	}
	w = doJSON(t, mux, "GET", "/v1/policies/effective", devB2.DeviceToken, nil)
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "device" || eff["max_file_bytes"].(float64) != 999 {
		t.Errorf("dev-b2 应 device 生效: %v", eff)
	}

	// 清除设备覆盖 → 回退 group
	if w := doJSON(t, mux, "DELETE", "/v1/orgs/"+orgID+"/devices/dev-b2/policy", adminToken, nil); w.Code != 200 {
		t.Fatalf("清除失败: %s", w.Body.String())
	}
	w = doJSON(t, mux, "GET", "/v1/policies/effective", devB2.DeviceToken, nil)
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "group" {
		t.Errorf("清除后应回退 group: %v", eff)
	}

	// 清除组覆盖 → 回退 org
	if w := doJSON(t, mux, "DELETE", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/policy", adminToken, nil); w.Code != 200 {
		t.Fatalf("清除组策略失败")
	}
	w = doJSON(t, mux, "GET", "/v1/policies/effective", devB2.DeviceToken, nil)
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "org" || eff["max_file_bytes"].(float64) != 4096 {
		t.Errorf("清除后应回退 org: %v", eff)
	}
}

func TestScopedPolicyMultiGroupDeterministic(t *testing.T) {
	_, mux := newGroupTestMux(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)
	// 两个组都含 dev-a，各有策略：生效者应为组 ID 字典序较小者
	policyA := map[string]any{
		"relay_allowed": true, "external_devices": false,
		"max_file_bytes": 111, "max_files_per_task": 1,
		"allowed_platforms": []string{"windows"},
	}
	policyB := map[string]any{
		"relay_allowed": true, "external_devices": false,
		"max_file_bytes": 222, "max_files_per_task": 2,
		"allowed_platforms": []string{"windows"},
	}
	mkGroup := func(name string, policy map[string]any) string {
		w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": name})
		var g Group
		_ = json.Unmarshal(w.Body.Bytes(), &g)
		if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+g.ID+"/devices", adminToken, map[string]string{"device_id": "dev-a"}); w.Code != 200 {
			t.Fatal("加成员失败")
		}
		if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/groups/"+g.ID+"/policy", adminToken, policy); w.Code != 200 {
			t.Fatal("组策略失败")
		}
		return g.ID
	}
	g1 := mkGroup("组一", policyA)
	_ = mkGroup("组二", policyB)

	w := doJSON(t, mux, "GET", "/v1/policies/effective", deviceToken, nil)
	var eff map[string]any
	_ = json.Unmarshal(w.Body.Bytes(), &eff)
	if eff["effective_scope"] != "group" {
		t.Fatalf("应 group 生效: %v", eff)
	}
	// 字典序较小的组 ID 的策略生效
	smaller := g1
	w = doJSON(t, mux, "GET", "/v1/orgs/"+orgID+"/groups", adminToken, nil)
	var groups []Group
	_ = json.Unmarshal(w.Body.Bytes(), &groups)
	want := 111.0
	for _, g := range groups {
		if g.ID < smaller {
			want = 222.0
			break
		}
	}
	// g1 是"组一"的 ID；若 g1 不是字典序最小，生效的应是另一组（222）
	if eff["max_file_bytes"].(float64) != want {
		t.Errorf("多组应取字典序最小组策略: want %v got %v", want, eff["max_file_bytes"])
	}
}
