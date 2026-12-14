package main

import (
	"encoding/json"
	"net/http"
	"testing"
)

// 设备组（服务端）测试：创建/成员管理/删除/鉴权。

func newGroupTestMux(t *testing.T) (*server, http.Handler) {
	t.Helper()
	db := &DB{
		path: t.TempDir() + "/db.json",
		Orgs: map[string]*Org{}, Devices: map[string]*Device{},
		Policies: map[string]*Policy{}, Groups: map[string]*Group{},
		GroupPolicies: map[string]*Policy{}, DevicePolicies: map[string]*Policy{},
	}
	s := &server{db: db}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/orgs", s.createOrg)
	mux.HandleFunc("POST /v1/devices", s.registerDevice)
	mux.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	mux.HandleFunc("GET /v1/policies/effective", s.effectivePolicy)
	mux.HandleFunc("GET /v1/groups/effective", s.effectiveGroups)
	mux.HandleFunc("PUT /v1/orgs/{id}/policy", s.updatePolicy)
	mux.HandleFunc("PUT /v1/orgs/{id}/groups/{gid}/policy", s.scopePolicy("group"))
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}/policy", s.scopePolicy("group"))
	mux.HandleFunc("PUT /v1/orgs/{id}/devices/{device_id}/policy", s.scopePolicy("device"))
	mux.HandleFunc("DELETE /v1/orgs/{id}/devices/{device_id}/policy", s.scopePolicy("device"))
	mux.HandleFunc("POST /v1/orgs/{id}/groups", s.createGroup)
	mux.HandleFunc("GET /v1/orgs/{id}/groups", s.listGroups)
	mux.HandleFunc("POST /v1/orgs/{id}/groups/{gid}/devices", s.groupActions)
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}/devices/{device_id}", s.groupActions)
	mux.HandleFunc("DELETE /v1/orgs/{id}/groups/{gid}", s.groupActions)
	return s, mux
}

func TestGroupLifecycle(t *testing.T) {
	_, mux := newGroupTestMux(t)
	orgID, adminToken, _, _ := setupOrgWithDevice(t, mux)
	// 第二个设备
	w := doJSON(t, mux, "POST", "/v1/devices", adminToken, map[string]string{
		"org_id": orgID, "device_id": "dev-b", "display_name": "B", "platform": "linux",
	})
	var devB struct {
		DeviceToken string `json:"device_token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &devB)

	// 创建分组
	w = doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": "研发部"})
	if w.Code != http.StatusCreated {
		t.Fatalf("创建分组失败: %d %s", w.Code, w.Body.String())
	}
	var group Group
	_ = json.Unmarshal(w.Body.Bytes(), &group)
	if group.Name != "研发部" || group.OrgID != orgID || len(group.DeviceIDs) != 0 {
		t.Errorf("分组字段不正确: %+v", group)
	}
	// 重名 → 409
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": "研发部"}); w.Code != http.StatusConflict {
		t.Errorf("重名应 409，得到 %d", w.Code)
	}

	// 加成员（幂等）
	for i := 0; i < 2; i++ {
		w = doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices", adminToken, map[string]string{"device_id": "dev-b"})
		if w.Code != http.StatusOK {
			t.Fatalf("加成员失败: %d %s", w.Code, w.Body.String())
		}
	}
	_ = json.Unmarshal(w.Body.Bytes(), &group)
	if len(group.DeviceIDs) != 1 || group.DeviceIDs[0] != "dev-b" {
		t.Errorf("成员应去重为 1 个: %+v", group.DeviceIDs)
	}

	// 非本组织设备 → 400
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices", adminToken, map[string]string{"device_id": "nope"}); w.Code != http.StatusBadRequest {
		t.Errorf("未知设备应 400，得到 %d", w.Code)
	}

	// 列表
	w = doJSON(t, mux, "GET", "/v1/orgs/"+orgID+"/groups", adminToken, nil)
	var groups []Group
	if err := json.Unmarshal(w.Body.Bytes(), &groups); err != nil || len(groups) != 1 {
		t.Fatalf("列表应有 1 组: %v %s", err, w.Body.String())
	}

	// 移除成员
	w = doJSON(t, mux, "DELETE", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices/dev-b", adminToken, nil)
	if w.Code != http.StatusOK {
		t.Errorf("移除成员应 200，得到 %d", w.Code)
	}
	_ = json.Unmarshal(w.Body.Bytes(), &group)
	if len(group.DeviceIDs) != 0 {
		t.Errorf("成员应清空: %+v", group.DeviceIDs)
	}

	// 删除分组
	if w := doJSON(t, mux, "DELETE", "/v1/orgs/"+orgID+"/groups/"+group.ID, adminToken, nil); w.Code != http.StatusOK {
		t.Errorf("删除分组应 200，得到 %d", w.Code)
	}
	if w := doJSON(t, mux, "GET", "/v1/orgs/"+orgID+"/groups", adminToken, nil); w.Code != http.StatusOK || !bytesNoGroup(t, w.Body.Bytes()) {
		t.Error("删除后列表应为空")
	}

	// 设备 token 不能管理分组
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", devB.DeviceToken, map[string]string{"name": "x"}); w.Code != http.StatusForbidden {
		t.Errorf("设备 token 应 403，得到 %d", w.Code)
	}
}

func bytesNoGroup(t *testing.T, b []byte) bool {
	t.Helper()
	var groups []Group
	if err := json.Unmarshal(b, &groups); err != nil {
		t.Fatalf("解析失败: %v %s", err, b)
	}
	return len(groups) == 0
}

func TestGroupCrossOrgIsolation(t *testing.T) {
	_, mux := newGroupTestMux(t)
	org1, admin1, _, _ := setupOrgWithDevice(t, mux)
	// 第二个组织用自己的管理员
	w := doJSON(t, mux, "POST", "/v1/orgs", "", map[string]string{"name": "另一组织"})
	var org2 struct {
		OrgID      string `json:"org_id"`
		AdminToken string `json:"admin_token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &org2)

	// org1 建组
	w = doJSON(t, mux, "POST", "/v1/orgs/"+org1+"/groups", admin1, map[string]string{"name": "g1"})
	var group Group
	_ = json.Unmarshal(w.Body.Bytes(), &group)

	// org2 管理员访问 org1 的分组 → 403（org 校验先行）
	if w := doJSON(t, mux, "GET", "/v1/orgs/"+org1+"/groups", org2.AdminToken, nil); w.Code != http.StatusForbidden {
		t.Errorf("跨组织访问应 403，得到 %d", w.Code)
	}
	// org2 用自己路径访问 org1 的组 ID → 404
	if w := doJSON(t, mux, "DELETE", "/v1/orgs/"+org2.OrgID+"/groups/"+group.ID, org2.AdminToken, nil); w.Code != http.StatusNotFound {
		t.Errorf("跨组织组 ID 应 404，得到 %d", w.Code)
	}
}
