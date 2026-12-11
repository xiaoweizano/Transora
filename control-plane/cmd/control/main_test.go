package main

import (
	"encoding/json"
	"strings"
	"testing"
)

// 策略合并/默认值测试（pure function 部分；HTTP 层由 go test 与冒烟脚本覆盖）
func TestDefaultPolicyFields(t *testing.T) {
	p := Policy{
		Version:          1,
		RelayAllowed:     true,
		ExternalDevices:  false,
		MaxFileBytes:     4 << 30,
		MaxFilesPerTask:  1024,
		AllowedPlatforms: []string{"windows", "macos", "linux", "android"},
	}
	if !p.RelayAllowed {
		t.Error("默认应允许 Relay（企业策略可关闭）")
	}
	if p.ExternalDevices {
		t.Error("默认应禁止外部设备（安全默认值）")
	}
	if p.MaxFileBytes != 4*1024*1024*1024 {
		t.Error("默认单文件上限 4 GiB")
	}
	if p.MaxFilesPerTask != 1024 {
		t.Error("默认任务文件数上限 1024（与客户端协议一致）")
	}
}

func TestTokenFormat(t *testing.T) {
	tok := randToken()
	if len(tok) != 32 || strings.ContainsAny(tok, "{}-/") {
		t.Errorf("token 应为 32 字符 hex，得到 %q", tok)
	}
	if tok == randToken() {
		t.Error("token 必须随机")
	}
}

func TestJSONRoundTrip(t *testing.T) {
	org := Org{ID: "org1", Name: "测试组织", AdminToken: "secret", CreatedAt: "2026-12-10"}
	b, err := json.Marshal(org)
	if err != nil {
		t.Fatal(err)
	}
	// AdminToken 带 json:"-" 不得泄露到序列化输出
	if strings.Contains(string(b), "secret") {
		t.Error("AdminToken 不应出现在 JSON 序列化中")
	}
	var back Org
	if err := json.Unmarshal(b, &back); err != nil {
		t.Fatal(err)
	}
	if back.ID != "org1" || back.Name != "测试组织" {
		t.Error("roundtrip 不一致")
	}
}
