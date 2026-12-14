package main

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// Webhook：配置鉴权 + 审计事件投递 + HMAC 签名校验。

func newWebhookTestMux(t *testing.T) http.Handler {
	t.Helper()
	db := &DB{
		path: t.TempDir() + "/db.json",
		Orgs: map[string]*Org{}, Devices: map[string]*Device{},
		Policies: map[string]*Policy{}, Groups: map[string]*Group{},
	}
	s := &server{db: db}
	m := http.NewServeMux()
	m.HandleFunc("POST /v1/orgs", s.createOrg)
	m.HandleFunc("POST /v1/devices", s.registerDevice)
	m.HandleFunc("POST /v1/devices/{id}/approve", s.deviceAction("approve"))
	m.HandleFunc("PUT /v1/orgs/{id}/webhook", s.updateWebhook)
	m.HandleFunc("POST /v1/audit", s.reportAudit)
	return m
}

func TestWebhookConfigValidation(t *testing.T) {
	mux := newWebhookTestMux(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)

	// 非法 URL → 400
	for _, bad := range []string{"ftp://x/y", "not-a-url", ""} {
		if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/webhook", adminToken, map[string]string{"url": bad}); w.Code != http.StatusBadRequest {
			t.Errorf("URL %q 应 400，得到 %d", bad, w.Code)
		}
	}
	// 设备 token → 403
	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/webhook", deviceToken, map[string]string{"url": "https://hooks.example.com/x"}); w.Code != http.StatusForbidden {
		t.Errorf("设备 token 配置 webhook 应 403，得到 %d", w.Code)
	}
	// 合法配置 → 200 且不回显密钥
	w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/webhook", adminToken, map[string]string{
		"url": "https://hooks.example.com/x", "secret": "s3cret",
	})
	if w.Code != http.StatusOK {
		t.Fatalf("配置 webhook 失败: %d %s", w.Code, w.Body.String())
	}
	if got := w.Body.String(); !strings.Contains(got, `"secret_set":true`) || strings.Contains(got, "s3cret") {
		t.Errorf("响应不应回显明文密钥: %s", got)
	}
}

func TestWebhookDeliverySignature(t *testing.T) {
	mux := newWebhookTestMux(t)
	orgID, adminToken, _, deviceToken := setupOrgWithDevice(t, mux)

	// 假 Webhook 接收端
	type received struct {
		ts, sig string
		body    []byte
	}
	got := make(chan received, 1)
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		got <- received{
			ts:   r.Header.Get("X-Transora-Timestamp"),
			sig:  r.Header.Get("X-Transora-Signature"),
			body: body,
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer hook.Close()

	if w := doJSON(t, mux, "PUT", "/v1/orgs/"+orgID+"/webhook", adminToken, map[string]string{
		"url": hook.URL, "secret": "s3cret",
	}); w.Code != http.StatusOK {
		t.Fatalf("配置 webhook 失败: %d", w.Code)
	}

	// 上报一条事件 → 异步投递
	if w := doJSON(t, mux, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusAccepted {
		t.Fatalf("上报失败: %d", w.Code)
	}
	select {
	case rec := <-got:
		// 签名 = HMAC-SHA256(secret, timestamp + "." + body)
		mac := hmac.New(sha256.New, []byte("s3cret"))
		mac.Write([]byte(rec.ts + "."))
		mac.Write(rec.body)
		want := "sha256=" + hex.EncodeToString(mac.Sum(nil))
		if rec.sig != want {
			t.Errorf("签名不匹配: got %s want %s", rec.sig, want)
		}
		if rec.ts == "" {
			t.Error("缺少时间戳头")
		}
		// 载荷结构
		var payload struct {
			OrgID  string        `json:"org_id"`
			Events []*AuditEvent `json:"events"`
		}
		if err := json.Unmarshal(rec.body, &payload); err != nil || payload.OrgID != orgID || len(payload.Events) != 1 {
			t.Errorf("载荷不正确: %v %s", err, string(rec.body))
		}
		if payload.Events[0].ActorDevice != "dev-a" || payload.Events[0].Result != "ok" {
			t.Errorf("事件字段不正确: %+v", payload.Events[0])
		}
	case <-time.After(5 * time.Second):
		t.Fatal("5 秒内未收到 webhook 投递")
	}
}

func TestWebhookSkippedWhenUnset(t *testing.T) {
	mux := newWebhookTestMux(t)
	_, _, _, deviceToken := setupOrgWithDevice(t, mux)
	// 未配置 webhook：上报仍成功（不阻塞、不报错）
	if w := doJSON(t, mux, "POST", "/v1/audit", deviceToken, map[string]any{"events": []any{validEvent()}}); w.Code != http.StatusAccepted {
		t.Errorf("未配置 webhook 时上报应正常: %d", w.Code)
	}
}
