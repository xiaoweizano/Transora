package main

import (
	"encoding/json"
	"net/http"
	"testing"
)

// 设备视角分组查询：只返回本设备所属、仅审批设备可用。

func TestEffectiveGroups(t *testing.T) {
	_, mux := newGroupTestMux(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)
	// 建组并加入 dev-a
	w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": "研发部"})
	var group Group
	_ = json.Unmarshal(w.Body.Bytes(), &group)
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups/"+group.ID+"/devices", adminToken, map[string]string{"device_id": "dev-a"}); w.Code != 200 {
		t.Fatal("加成员失败")
	}
	// 另建一个不含 dev-a 的组
	if w := doJSON(t, mux, "POST", "/v1/orgs/"+orgID+"/groups", adminToken, map[string]string{"name": "市场部"}); w.Code != http.StatusCreated {
		t.Fatal("建组失败")
	}

	// 设备视角：只见所属组
	w = doJSON(t, mux, "GET", "/v1/groups/effective", deviceToken, nil)
	if w.Code != http.StatusOK {
		t.Fatalf("查询失败: %d %s", w.Code, w.Body.String())
	}
	var groups []map[string]string
	if err := json.Unmarshal(w.Body.Bytes(), &groups); err != nil {
		t.Fatal(err)
	}
	if len(groups) != 1 || groups[0]["id"] != group.ID || groups[0]["name"] != "研发部" {
		t.Errorf("应只含所属组: %v", groups)
	}

	// 无 token → 401；未审批设备 → 403
	if w := doJSON(t, mux, "GET", "/v1/groups/effective", "", nil); w.Code != http.StatusUnauthorized {
		t.Errorf("无 token 应 401，得到 %d", w.Code)
	}
	w = doJSON(t, mux, "POST", "/v1/devices", adminToken, map[string]string{
		"org_id": orgID, "device_id": "dev-p", "display_name": "P", "platform": "linux",
	})
	var pend struct {
		DeviceToken string `json:"device_token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &pend)
	if w := doJSON(t, mux, "GET", "/v1/groups/effective", pend.DeviceToken, nil); w.Code != http.StatusForbidden {
		t.Errorf("未审批设备应 403，得到 %d", w.Code)
	}
}
