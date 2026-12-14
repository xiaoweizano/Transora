package main

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
)

// 审计链路测试：组织/设备准备 → 上报（鉴权/白名单/归属）→ 管理员查询过滤。

func newAuditTestServer(t *testing.T) (*server, http.Handler) {
	t.Helper()
	db := &DB{path: t.TempDir() + "/db.json", Orgs: map[string]*Org{}, Devices: map[string]*Device{}, Policies: map[string]*Policy{}}
	s := &server{db: db}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/orgs", s.createOrg)
	mux.HandleFunc("POST /v1/devices", s.registerDevice)
	mux.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	mux.HandleFunc("POST /v1/devices/{id}/revoke", s.deviceAction("revoke"))
	mux.HandleFunc("POST /v1/audit", s.reportAudit)
	mux.HandleFunc("GET /v1/orgs/{id}/audit", s.listAudit)
	mux.HandleFunc("GET /v1/orgs/{id}/audit/export", s.exportAudit)
	return s, mux
}

func doJSON(t *testing.T, h http.Handler, method, path, token string, body any) *httptest.ResponseRecorder {
	t.Helper()
	var buf bytes.Buffer
	if body != nil {
		if err := json.NewEncoder(&buf).Encode(body); err != nil {
			t.Fatal(err)
		}
	}
	req := httptest.NewRequest(method, path, &buf)
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	return w
}

// 准备：组织 + 已审批设备，返回 (orgID, adminToken, deviceID, deviceToken)。
func setupOrgWithDevice(t *testing.T, h http.Handler) (string, string, string, string) {
	t.Helper()
	w := doJSON(t, h, "POST", "/v1/orgs", "", map[string]string{"name": "审计组织"})
	var org struct {
		OrgID      string `json:"org_id"`
		AdminToken string `json:"admin_token"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &org); err != nil {
		t.Fatalf("创建组织失败: %v %s", err, w.Body.String())
	}
	w = doJSON(t, h, "POST", "/v1/devices", org.AdminToken, map[string]string{
		"org_id": org.OrgID, "device_id": "dev-a", "display_name": "A", "platform": "windows",
	})
	var dev struct {
		DeviceToken string `json:"device_token"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &dev); err != nil {
		t.Fatalf("注册设备失败: %v %s", err, w.Body.String())
	}
	if w := doJSON(t, h, "POST", "/v1/devices/dev-a/approve", org.AdminToken, nil); w.Code != 200 {
		t.Fatalf("审批失败: %s", w.Body.String())
	}
	return org.OrgID, org.AdminToken, "dev-a", dev.DeviceToken
}

func validEvent() map[string]any {
	return map[string]any{
		"actor_device": "dev-a", "peer_device": "dev-b", "direction": "send",
		"bytes": 1024, "file_count": 2, "result": "ok", "connection": "direct",
		"occurred_at": "2026-12-12T07:00:00Z",
	}
}

func TestAuditReportAndQuery(t *testing.T) {
	_, h := newAuditTestServer(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, h)

	// 上报 2 条（一条 ok、一条 rejected）
	okEv, rejEv := validEvent(), validEvent()
	rejEv["result"] = "rejected"
	rejEv["direction"] = "recv"
	w := doJSON(t, h, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{okEv, rejEv}})
	if w.Code != http.StatusAccepted {
		t.Fatalf("上报应成功: %d %s", w.Code, w.Body.String())
	}

	// 管理员查询：全部
	w = doJSON(t, h, "GET", "/v1/orgs/"+orgID+"/audit", adminToken, nil)
	var all []AuditEvent
	if err := json.Unmarshal(w.Body.Bytes(), &all); err != nil || len(all) != 2 {
		t.Fatalf("应查到 2 条: %v %s", err, w.Body.String())
	}
	// 服务端字段：org 归属、actor 以设备 token 身份为准、received_at 非空
	for _, e := range all {
		if e.OrgID != orgID || e.ActorDevice != "dev-a" || e.ReceivedAt == "" || e.ID == "" {
			t.Errorf("服务端字段不正确: %+v", e)
		}
	}
	// 新→旧排序：最后上报的 rejected 在首位
	if all[0].Result != "rejected" {
		t.Errorf("应按新→旧返回，首位得到 %s", all[0].Result)
	}

	// 过滤 result=ok
	w = doJSON(t, h, "GET", "/v1/orgs/"+orgID+"/audit?result=ok", adminToken, nil)
	var filtered []AuditEvent
	if err := json.Unmarshal(w.Body.Bytes(), &filtered); err != nil || len(filtered) != 1 || filtered[0].Result != "ok" {
		t.Fatalf("result 过滤失败: %s", w.Body.String())
	}
}

func TestAuditRejectsUntrustedAndInvalid(t *testing.T) {
	_, h := newAuditTestServer(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, h)

	// 无/错 token → 403
	if w := doJSON(t, h, "POST", "/v1/audit", "bad", map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusForbidden {
		t.Errorf("错误 token 应 403，得到 %d", w.Code)
	}
	// 枚举越界 → 400
	bad := validEvent()
	bad["direction"] = "sideways"
	if w := doJSON(t, h, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{bad}}); w.Code != http.StatusBadRequest {
		t.Errorf("非法枚举应 400，得到 %d", w.Code)
	}
	// 空白名单之外字段不报错但被丢弃（隐私：不存储未知字段）
	extra := validEvent()
	extra["file_name"] = "机密合同.pdf"
	extra["path"] = "/secret/x"
	if w := doJSON(t, h, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{extra}}); w.Code != http.StatusAccepted {
		t.Errorf("未知字段应被忽略而非拒绝: %d", w.Code)
	}
	w := doJSON(t, h, "GET", "/v1/orgs/"+orgID+"/audit", adminToken, nil)
	if bytes.Contains(w.Body.Bytes(), []byte("机密合同")) || bytes.Contains(w.Body.Bytes(), []byte("/secret/x")) {
		t.Error("文件名/路径不得出现在审计存储中（隐私约束）")
	}
	// 查询鉴权
	if w := doJSON(t, h, "GET", "/v1/orgs/"+orgID+"/audit", deviceToken, nil); w.Code != http.StatusForbidden {
		t.Errorf("设备 token 不能查审计，应 403，得到 %d", w.Code)
	}
	// 批量上限
	big := make([]any, maxAuditBatch+1)
	for i := range big {
		big[i] = validEvent()
	}
	if w := doJSON(t, h, "POST", "/v1/audit", deviceToken, map[string]any{"events": big}); w.Code != http.StatusBadRequest {
		t.Errorf("超批量应 400，得到 %d", w.Code)
	}
}

func TestAuditExportCSVAndAuth(t *testing.T) {
	_, h := newAuditTestServer(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, h)

	// 两条事件
	for i := 0; i < 2; i++ {
		if w := doJSON(t, h, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusAccepted {
			t.Fatalf("上报失败: %d", w.Code)
		}
	}

	// CSV 导出
	req := httptest.NewRequest("GET", "/v1/orgs/"+orgID+"/audit/export?format=csv", nil)
	req.Header.Set("Authorization", "Bearer "+adminToken)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != http.StatusOK {
		t.Fatalf("CSV 导出失败: %d %s", w.Code, w.Body.String())
	}
	if ct := w.Header().Get("Content-Type"); !bytes.Contains([]byte(ct), []byte("text/csv")) {
		t.Errorf("Content-Type 应为 text/csv，得到 %s", ct)
	}
	lines := bytes.Split(bytes.TrimSpace(w.Body.Bytes()), []byte("\n"))
	if len(lines) != 3 { // header + 2 行
		t.Fatalf("CSV 应有 3 行（表头+2 事件），得到 %d: %s", len(lines), w.Body.String())
	}
	header := string(lines[0])
	for _, col := range []string{"actor_device", "peer_device", "result", "occurred_at"} {
		if !bytes.Contains([]byte(header), []byte(col)) {
			t.Errorf("CSV 表头缺少列 %s: %s", col, header)
		}
	}
	if bytes.Contains(w.Body.Bytes(), []byte("file_name")) || bytes.Contains(w.Body.Bytes(), []byte("path")) {
		t.Error("导出不得包含文件名/路径字段（隐私约束）")
	}

	// JSON 导出（默认）
	req = httptest.NewRequest("GET", "/v1/orgs/"+orgID+"/audit/export", nil)
	req.Header.Set("Authorization", "Bearer "+adminToken)
	w = httptest.NewRecorder()
	h.ServeHTTP(w, req)
	var rows []AuditEvent
	if err := json.Unmarshal(w.Body.Bytes(), &rows); err != nil || len(rows) != 2 {
		t.Fatalf("JSON 导出应有 2 条: %v %s", err, w.Body.String())
	}

	// 非法 format → 400；设备 token → 403
	req = httptest.NewRequest("GET", "/v1/orgs/"+orgID+"/audit/export?format=xlsx", nil)
	req.Header.Set("Authorization", "Bearer "+adminToken)
	w = httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != http.StatusBadRequest {
		t.Errorf("非法 format 应 400，得到 %d", w.Code)
	}
	req = httptest.NewRequest("GET", "/v1/orgs/"+orgID+"/audit/export?format=csv", nil)
	req.Header.Set("Authorization", "Bearer "+deviceToken)
	w = httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != http.StatusForbidden {
		t.Errorf("设备 token 导出应 403，得到 %d", w.Code)
	}
}

func TestAuditOnlyApprovedDevices(t *testing.T) {
	s, h := newAuditTestServer(t)
	orgID, adminToken, _, _ := setupOrgWithDevice(t, h)
	// 新注册未审批设备
	w := doJSON(t, h, "POST", "/v1/devices", adminToken, map[string]string{
		"org_id": orgID, "device_id": "dev-p", "display_name": "P", "platform": "linux",
	})
	var dev struct {
		DeviceToken string `json:"device_token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &dev)
	if w := doJSON(t, h, "POST", "/v1/audit", dev.DeviceToken, map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusForbidden {
		t.Errorf("未审批设备上报应 403，得到 %d", w.Code)
	}
	// 撤销后同样拒绝
	if w := doJSON(t, h, "POST", "/v1/devices/dev-a/revoke", adminToken, nil); w.Code != 200 {
		t.Fatalf("撤销失败: %s", w.Body.String())
	}
	if w := doJSON(t, h, "POST", "/v1/audit", s.db.Devices["dev-a"].DeviceToken, map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusForbidden {
		t.Errorf("已撤销设备上报应 403，得到 %d", w.Code)
	}
}
