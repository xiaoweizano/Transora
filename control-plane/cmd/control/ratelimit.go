package main

import (
	"fmt"
	"net"
	"net/http"
	"strconv"
	"sync"
	"time"
)

// 固定窗口限流（PoC）：按 Bearer token 维度；无 token 时按远端 IP。
// 设计稿 docs/design/control-plane.md §3：按 token/组织维度 429 + Retry-After。
// 正式实现换集中式限流（Redis/网关）；此处为标准库零依赖的内存版。

type rateBucket struct {
	start time.Time
	count int
}

type rateLimiter struct {
	mu      sync.Mutex
	limit   int
	window  time.Duration
	buckets map[string]*rateBucket
}

func newRateLimiter(limit int, window time.Duration) *rateLimiter {
	return &rateLimiter{limit: limit, window: window, buckets: map[string]*rateBucket{}}
}

// allow 判断 key 是否放行；拒绝时返回建议的 Retry-After 秒数。
func (rl *rateLimiter) allow(key string, now time.Time) (bool, int) {
	rl.mu.Lock()
	defer rl.mu.Unlock()
	b, ok := rl.buckets[key]
	if !ok || now.Sub(b.start) >= rl.window {
		rl.buckets[key] = &rateBucket{start: now, count: 1}
		return true, 0
	}
	if b.count >= rl.limit {
		retry := int(rl.window.Seconds() - now.Sub(b.start).Seconds())
		if retry < 1 {
			retry = 1
		}
		return false, retry
	}
	b.count++
	return true, 0
}

// key 取 Bearer token（管理员/设备 token 各自计数）；无 token 回退远端 IP。
func rateKey(r *http.Request) string {
	if auth := r.Header.Get("Authorization"); auth != "" {
		return "auth:" + auth
	}
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		return "ip:" + r.RemoteAddr
	}
	return "ip:" + host
}

// wrap 包装 handler：超限返回 429 + Retry-After（仅对写操作限流；GET 读操作放行）。
func (rl *rateLimiter) wrap(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet || r.Method == http.MethodHead {
			next.ServeHTTP(w, r)
			return
		}
		if ok, retry := rl.allow(rateKey(r), time.Now()); !ok {
			w.Header().Set("Retry-After", strconv.Itoa(retry))
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusTooManyRequests)
			_, _ = fmt.Fprintf(w, `{"error":"rate limited","retry_after":%d}`, retry)
			return
		}
		next.ServeHTTP(w, r)
	})
}
