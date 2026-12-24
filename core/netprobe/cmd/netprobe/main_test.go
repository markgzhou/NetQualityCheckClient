package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"testing"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// runCapture 调 run 并把两个输出通道都收进 buffer。
func runCapture(args ...string) (code int, stdout, stderr string) {
	var out, errOut bytes.Buffer
	code = run(args, &out, &errOut)
	return code, out.String(), errOut.String()
}

// requireICMP 在 ICMP 不可用的平台上跳过“真发包”的用例（本机 Windows 应可用）。
func requireICMP(t *testing.T) {
	t.Helper()
	p, err := probe.NewPinger()
	if err != nil {
		t.Skipf("本环境无法初始化 ICMP，跳过真发包用例：%v", err)
	}
	if cerr := p.Close(); cerr != nil {
		t.Logf("关闭探测句柄返回：%v", cerr)
	}
}

// decodeFatal 断言 stderr 是“合法 + 单行 + level/code 符合预期”的 JSON 摘要（acceptance 11）。
func decodeFatal(t *testing.T, stderr, wantCode string) map[string]any {
	t.Helper()

	if stderr == "" {
		t.Fatalf("stderr 为空，期望一行 fatal JSON")
	}
	trimmed := strings.TrimSuffix(stderr, "\n")
	if strings.ContainsAny(trimmed, "\r\n") {
		t.Fatalf("stderr 必须是单行 JSON，实际 = %q", stderr)
	}

	var payload map[string]any
	if err := json.Unmarshal([]byte(trimmed), &payload); err != nil {
		t.Fatalf("stderr 不是合法 JSON：%v；原文 = %q", err, stderr)
	}
	if got := payload["level"]; got != "fatal" {
		t.Fatalf("stderr.level = %v，期望 fatal", got)
	}
	if got := payload["code"]; got != wantCode {
		t.Fatalf("stderr.code = %v，期望 %s；原文 = %q", got, wantCode, stderr)
	}
	if _, ok := payload["message"].(string); !ok {
		t.Fatalf("stderr.message 必须是字符串；原文 = %q", stderr)
	}
	return payload
}

// TestRunHelp acceptance 3：-h → 0，stdout 含用法，stderr 为空。
func TestRunHelp(t *testing.T) {
	for _, args := range [][]string{{"-h"}, {"--help"}} {
		code, stdout, stderr := runCapture(args...)
		if code != 0 {
			t.Fatalf("run(%q) = %d，期望 0（stderr=%q）", args, code, stderr)
		}
		if !strings.Contains(stdout, "用法：") {
			t.Fatalf("run(%q) stdout 缺少「用法：」，实际 = %q", args, stdout)
		}
		if !strings.Contains(stdout, "--target") {
			t.Fatalf("run(%q) stdout 不像用法文本：%q", args, stdout)
		}
		if stderr != "" {
			t.Fatalf("run(%q) stderr 应为空，实际 = %q", args, stderr)
		}
	}
}

// TestRunNoArgs acceptance 4：无参数 → 2，stderr 合法单行 JSON，code = PARAM_INVALID。
func TestRunNoArgs(t *testing.T) {
	code, stdout, stderr := runCapture()
	if code != 2 {
		t.Fatalf("run(nil) = %d，期望 2", code)
	}
	if stdout != "" {
		t.Fatalf("参数错误时 stdout 必须为空，实际 = %q", stdout)
	}
	decodeFatal(t, stderr, "PARAM_INVALID")
}

// TestRunCountZero acceptance 5：-n 0 越界 → 2。
func TestRunCountZero(t *testing.T) {
	code, stdout, stderr := runCapture("-n", "0", "127.0.0.1")
	if code != 2 {
		t.Fatalf("run(-n 0) = %d，期望 2", code)
	}
	if stdout != "" {
		t.Fatalf("参数错误时 stdout 必须为空，实际 = %q", stdout)
	}
	decodeFatal(t, stderr, "PARAM_INVALID")
}

// TestRunTargetInvalid 目标非法仍走 2，但 code 为 TARGET_INVALID。
func TestRunTargetInvalid(t *testing.T) {
	code, _, stderr := runCapture("--target", "::1")
	if code != 2 {
		t.Fatalf("run(--target ::1) = %d，期望 2", code)
	}
	decodeFatal(t, stderr, "TARGET_INVALID")
}

// TestRunLoopback acceptance 6：-n 2 -w 1000 127.0.0.1 → 0，首行与统计齐全。
func TestRunLoopback(t *testing.T) {
	requireICMP(t)

	code, stdout, stderr := runCapture("-n", "2", "-w", "1000", "127.0.0.1")
	if code != 0 {
		t.Fatalf("run(loopback) = %d，期望 0（stderr=%q）", code, stderr)
	}
	if stderr != "" {
		t.Fatalf("正常运行时 stderr 必须为空，实际 = %q", stderr)
	}

	lines := strings.Split(stdout, "\n")
	if want := "Pinging 127.0.0.1 [127.0.0.1] with 32 bytes of data:"; lines[0] != want {
		t.Fatalf("首行 = %q，期望 %q", lines[0], want)
	}
	for _, want := range []string{
		"Sent = 2",
		"Received = 2",
		"Lost = 0 (0% loss),",
		"Reply from 127.0.0.1: bytes=32",
	} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("stdout 缺少 %q:\n%s", want, stdout)
		}
	}
}

// TestRunUnreachable acceptance 7：TEST-NET-1 全丢包 → 0，timeout 行与 100% loss。
func TestRunUnreachable(t *testing.T) {
	requireICMP(t)

	code, stdout, stderr := runCapture("-n", "1", "-w", "300", "192.0.2.1")
	if code != 0 {
		t.Fatalf("run(192.0.2.1) = %d，期望 0（stderr=%q）", code, stderr)
	}
	if stderr != "" {
		t.Fatalf("100%% 丢包不是错误，stderr 必须为空，实际 = %q", stderr)
	}
	for _, want := range []string{
		"Request timed out.",
		"Lost = 1 (100% loss),",
	} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("stdout 缺少 %q:\n%s", want, stdout)
		}
	}
	if strings.Contains(stdout, "Approximate round trip times") {
		t.Fatalf("全丢包时不应出现 RTT 段：\n%s", stdout)
	}
}

// TestRunIntervalCountBoundary acceptance 8：-n 2 --interval 200 → 0，且确实等了 1 次间隔。
func TestRunIntervalCountBoundary(t *testing.T) {
	requireICMP(t)

	start := time.Now()
	code, stdout, stderr := runCapture("-n", "2", "--interval", "200", "127.0.0.1")
	elapsed := time.Since(start)

	if code != 0 {
		t.Fatalf("run(-n 2 --interval 200) = %d，期望 0（stderr=%q）", code, stderr)
	}
	if stderr != "" {
		t.Fatalf("stderr 必须为空，实际 = %q", stderr)
	}
	if got := strings.Count(stdout, "Reply from"); got != 2 {
		t.Fatalf("应答行数 = %d，期望 2:\n%s", got, stdout)
	}
	// 2 个包之间只等 1 次：不应为 0（没等）也不应为 2×interval（多等一次）。
	if elapsed < 100*time.Millisecond {
		t.Fatalf("耗时 %v 过短，间隔未生效", elapsed)
	}
	if elapsed > 2*time.Second {
		t.Fatalf("耗时 %v 过长，疑似多等了一次间隔", elapsed)
	}
}

// TestNewUUIDv4 校验版本位、变体位与 8-4-4-4-12 形状。
func TestNewUUIDv4(t *testing.T) {
	pattern := regexp.MustCompile(`^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$`)

	seen := make(map[string]bool, 64)
	for i := 0; i < 64; i++ {
		id, err := newUUIDv4()
		if err != nil {
			t.Fatalf("newUUIDv4 返回错误：%v", err)
		}
		if !pattern.MatchString(id) {
			t.Fatalf("UUID %q 不符合 v4 形状", id)
		}
		if seen[id] {
			t.Fatalf("UUID %q 重复，随机源可疑", id)
		}
		seen[id] = true
	}
}

// TestRunInvalidFormat --format 非法值 → 2 + PARAM_INVALID（不进入探测分支）。
func TestRunInvalidFormat(t *testing.T) {
	code, stdout, stderr := runCapture("--format", "json", "127.0.0.1")
	if code != 2 {
		t.Fatalf("run(--format json) = %d，期望 2", code)
	}
	if stdout != "" {
		t.Fatalf("参数错误时 stdout 必须为空，实际 = %q", stdout)
	}
	decodeFatal(t, stderr, "PARAM_INVALID")
}

// TestClassifyPingerInitError 覆盖 classifyPingerInitError 三条分支：
// wrap 后的 ErrPrivilegeRequired、wrap 后的 ErrInitFailed、任意其它错误兜底。
func TestClassifyPingerInitError(t *testing.T) {
	tests := []struct {
		name     string
		err      error
		wantCode string
		wantExit int
	}{
		{
			name:     "wrap 后的 ErrPrivilegeRequired",
			err:      fmt.Errorf("probe: privilege: %w", probe.ErrPrivilegeRequired),
			wantCode: codeICMPPrivilegeRequired,
			wantExit: 3,
		},
		{
			name:     "wrap 后的 ErrInitFailed",
			err:      fmt.Errorf("probe: init: %w", probe.ErrInitFailed),
			wantCode: codeICMPInitFailed,
			wantExit: 3,
		},
		{
			name:     "任意其它错误兜底为 ICMP_INIT_FAILED",
			err:      errors.New("some unrelated failure"),
			wantCode: codeICMPInitFailed,
			wantExit: 3,
		},
	}

	for _, tt := range tests {
		tt := tt
		t.Run(tt.name, func(t *testing.T) {
			gotCode, gotExit := classifyPingerInitError(tt.err)
			if gotCode != tt.wantCode {
				t.Errorf("classifyPingerInitError(%v) code = %q，期望 %q", tt.err, gotCode, tt.wantCode)
			}
			if gotExit != tt.wantExit {
				t.Errorf("classifyPingerInitError(%v) exit = %d，期望 %d", tt.err, gotExit, tt.wantExit)
			}
		})
	}
}
