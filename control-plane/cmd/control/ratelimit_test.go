package main

import (
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
)

func TestRateLimiterWindow(t *testing.T) {
	rl := newRateLimiter(3, time.Minute)
	now := time.Unix(0, 0)
	for i := 0; i < 3; i++ {
		if ok, _ := rl.allow("k", now); !ok {
			t.Fatalf("第 %d 次应放行", i+1)
		}
	}
	if ok, retry := rl.allow("k", now); ok || retry < 1 {
		t.Fatalf("超限应拒绝并给 Retry-After，得到 ok=%v retry=%d", ok, retry)
	}
	// 其他 key 不受影响
	if ok, _ := rl.allow("other", now); !ok {
		t.Error("不同 key 应独立计数")
	}
	// 窗口滚过后恢复
	if ok, _ := rl.allow("k", now.Add(time.Minute+time.Second)); !ok {
		t.Error("新窗口应放行")
	}
}

func TestRateLimitMiddleware(t *testing.T) {
	rl := newRateLimiter(2, time.Minute)
	h := rl.wrap(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusOK)
	}))
	post := func(auth string) *httptest.ResponseRecorder {
		req := httptest.NewRequest("POST", "/v1/audit", nil)
		if auth != "" {
			req.Header.Set("Authorization", "Bearer "+auth)
		}
		req.RemoteAddr = "127.0.0.1:12345"
		w := httptest.NewRecorder()
		h.ServeHTTP(w, req)
		return w
	}

	// 写操作按 token 计数：2 次后 429，并带 Retry-After
	if w := post("tok-a"); w.Code != http.StatusOK {
		t.Fatalf("首次应 200，得到 %d", w.Code)
	}
	if w := post("tok-a"); w.Code != http.StatusOK {
		t.Fatalf("第二次应 200，得到 %d", w.Code)
	}
	w := post("tok-a")
	if w.Code != http.StatusTooManyRequests {
		t.Fatalf("超限应 429，得到 %d", w.Code)
	}
	if w.Header().Get("Retry-After") == "" {
		t.Error("429 应带 Retry-After")
	}
	// 另一 token 不受影响
	if w := post("tok-b"); w.Code != http.StatusOK {
		t.Errorf("不同 token 应独立计数，得到 %d", w.Code)
	}
	// GET 读操作不参与写限流
	req := httptest.NewRequest("GET", "/v1/devices", nil)
	req.Header.Set("Authorization", "Bearer tok-a")
	req.RemoteAddr = "127.0.0.1:12345"
	w2 := httptest.NewRecorder()
	h.ServeHTTP(w2, req)
	if w2.Code != http.StatusOK {
		t.Errorf("GET 应放行，得到 %d", w2.Code)
	}
}
