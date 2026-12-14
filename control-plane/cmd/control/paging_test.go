package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
)

func newPagingTestMux(t *testing.T) http.Handler {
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
	mux.HandleFunc("GET /v1/devices", s.listDevices)
	return mux
}

func TestListDevicesPaging(t *testing.T) {
	mux := newPagingTestMux(t)
	orgID, adminToken, _, _ := setupOrgWithDevice(t, mux) // dev-a
	for _, id := range []string{"dev-b", "dev-c", "dev-d", "dev-e"} {
		if w := doJSON(t, mux, "POST", "/v1/devices", adminToken, map[string]string{
			"org_id": orgID, "device_id": id, "display_name": id, "platform": "linux",
		}); w.Code != http.StatusCreated {
			t.Fatalf("注册 %s 失败: %s", id, w.Body.String())
		}
	}

	page := func(query string) (items []Device, total int, limit, offset int) {
		req := httptest.NewRequest("GET", "/v1/devices?org_id="+orgID+query, nil)
		req.Header.Set("Authorization", "Bearer "+adminToken)
		w := httptest.NewRecorder()
		mux.ServeHTTP(w, req)
		if w.Code != http.StatusOK {
			t.Fatalf("列表失败: %d %s", w.Code, w.Body.String())
		}
		var resp struct {
			Items  []Device `json:"items"`
			Total  int      `json:"total"`
			Limit  int      `json:"limit"`
			Offset int      `json:"offset"`
		}
		if err := json.Unmarshal(w.Body.Bytes(), &resp); err != nil {
			t.Fatal(err)
		}
		return resp.Items, resp.Total, resp.Limit, resp.Offset
	}

	// 默认：50 条/页，共 5 台
	items, total, limit, offset := page("")
	if total != 5 || len(items) != 5 || limit != 50 || offset != 0 {
		t.Errorf("默认分页不正确: total=%d len=%d limit=%d offset=%d", total, len(items), limit, offset)
	}
	// 确定性排序：按设备 ID 升序
	for i := 1; i < len(items); i++ {
		if items[i-1].ID >= items[i].ID {
			t.Errorf("应升序排列: %s >= %s", items[i-1].ID, items[i].ID)
		}
	}

	// 第二页：limit=2 offset=2
	items, total, _, offset = page("&limit=2&offset=2")
	if total != 5 || len(items) != 2 || offset != 2 || items[0].ID != "dev-c" {
		t.Errorf("第二页不正确: total=%d items=%v", total, items)
	}

	// 越界 offset：返回空、total 不变
	items, total, _, offset = page("&offset=99")
	if len(items) != 0 || total != 5 || offset != 5 {
		t.Errorf("越界应空页且 offset 夹到 total: len=%d total=%d offset=%d", len(items), total, offset)
	}

	// 非法/负数参数回退默认
	items, _, limit, _ = page("&limit=abc&offset=-5")
	if limit != 50 || len(items) != 5 {
		t.Errorf("非法参数应回退默认: limit=%d len=%d", limit, len(items))
	}
}
