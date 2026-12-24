package ndjson

import (
	"bytes"
	"encoding/json"
	"errors"
	"math"
	"sort"
	"strings"
	"testing"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// at 是测试用的固定采样时刻：epoch 毫秒 1797645600000（与 shared/protocol/samples 同量级）。
func at() time.Time { return time.UnixMilli(1797645600000) }

// mustLine 断言缓冲区里恰好一行、且以单个 \n 结尾，返回不含换行的那一行。
func mustLine(t *testing.T, buf *bytes.Buffer) string {
	t.Helper()
	s := buf.String()
	if n := strings.Count(s, "\n"); n != 1 {
		t.Fatalf("want exactly 1 newline, got %d in %q", n, s)
	}
	if !strings.HasSuffix(s, "\n") {
		t.Fatalf("line must end with \\n, got %q", s)
	}
	if strings.Contains(s, "\r") {
		t.Fatalf("line must not contain CR, got %q", s)
	}
	if strings.ContainsRune(s, '\ufeff') {
		t.Fatalf("line must not start with BOM, got %q", s)
	}
	if !strings.HasPrefix(s, "{") {
		t.Fatalf("line must start with '{', got %q", s)
	}
	return strings.TrimSuffix(s, "\n")
}

// assertIdentical 逐字符比较整行。
func assertIdentical(t *testing.T, got, want string) {
	t.Helper()
	if got != want {
		t.Fatalf("line mismatch\n got: %s\nwant: %s", got, want)
	}
}

// assertNoSpace 断言行内没有空格（message 带空格的用例不适用本断言）。
func assertNoSpace(t *testing.T, line string) {
	t.Helper()
	if strings.Contains(line, " ") {
		t.Fatalf("line must not contain spaces, got %q", line)
	}
}

// assertKeys 断言 JSON 对象的键集合与 Schema 冻结的键完全一致（多一个少一个都算失败）。
func assertKeys(t *testing.T, line string, want []string) {
	t.Helper()
	var obj map[string]any
	if err := json.Unmarshal([]byte(line), &obj); err != nil {
		t.Fatalf("line is not valid JSON: %v (%q)", err, line)
	}
	got := make([]string, 0, len(obj))
	for k := range obj {
		got = append(got, k)
	}
	sort.Strings(got)
	sortedWant := append([]string(nil), want...)
	sort.Strings(sortedWant)
	if strings.Join(got, ",") != strings.Join(sortedWant, ",") {
		t.Fatalf("key set mismatch\n got: %v\nwant: %v\nline: %s", got, sortedWant, line)
	}
}

var (
	tickKeys    = []string{"type", "schema_version", "run_id", "timestamp", "target", "protocol", "status", "rtt_ms", "ttl"}
	summaryKeys = []string{
		"type", "schema_version", "run_id", "target", "protocol", "status",
		"created_at", "started_at", "finished_at",
		"min_ms", "avg_ms", "p95_ms", "loss_rate",
		"samples_sent", "samples_recv", "error",
	}
	errorKeys = []string{"type", "schema_version", "run_id", "timestamp", "target", "code", "message", "recoverable"}
)

// 验收 1：正常包逐字符比对，rtt_ms 必须是 12.3。
func TestTickOK(t *testing.T) {
	var buf bytes.Buffer
	rep := probe.Reply{Addr: "1.2.3.4", Status: probe.StatusOK, RTT: 12300 * time.Microsecond, TTL: 53, Size: 32, At: at()}
	if err := New(&buf).Tick("rid-1", "1.2.3.4", rep); err != nil {
		t.Fatalf("Tick returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"tick","schema_version":1,"run_id":"rid-1","timestamp":1797645600000,"target":"1.2.3.4","protocol":"icmp","status":"ok","rtt_ms":12.3,"ttl":53}`
	assertIdentical(t, line, want)
	assertNoSpace(t, line)
	assertKeys(t, line, tickKeys)
}

// R2.1：三种事件的 schema_version 都必须为 1，且紧跟在 type 之后（即第二个键）。
func TestSchemaVersionConstant(t *testing.T) {
	var buf bytes.Buffer
	w := New(&buf)
	if err := w.Tick("rid-1", "1.2.3.4", probe.Reply{Status: probe.StatusOK, RTT: time.Millisecond, TTL: 64, At: at()}); err != nil {
		t.Fatalf("Tick: %v", err)
	}
	if err := w.Summary(Summary{RunID: "rid-1", Target: "1.2.3.4", FinishedAt: at(), HasRTT: true}); err != nil {
		t.Fatalf("Summary: %v", err)
	}
	if err := w.Error(nil, nil, "ICMP_INIT_FAILED", "x", false); err != nil {
		t.Fatalf("Error: %v", err)
	}
	lines := strings.Split(strings.TrimSuffix(buf.String(), "\n"), "\n")
	wantType := []string{`"type":"tick"`, `"type":"summary"`, `"type":"error"`}
	if len(lines) != len(wantType) {
		t.Fatalf("want %d lines, got %d: %q", len(wantType), len(lines), buf.String())
	}
	for i, line := range lines {
		var obj map[string]any
		if err := json.Unmarshal([]byte(line), &obj); err != nil {
			t.Fatalf("line %d not JSON: %v (%q)", i, err, line)
		}
		v, ok := obj["schema_version"]
		if !ok {
			t.Fatalf("line %d missing schema_version: %q", i, line)
		}
		if n, isNum := v.(float64); !isNum || n != 1 {
			t.Fatalf("line %d schema_version must be 1, got %#v in %q", i, v, line)
		}
		iType := strings.Index(line, wantType[i])
		iVer := strings.Index(line, `"schema_version":`)
		if iType < 0 || iVer < 0 {
			t.Fatalf("line %d missing type/schema_version: %q", i, line)
		}
		// 紧邻 type 之后：中间只隔一个逗号，即 schema_version 是第二个键。
		if iVer != iType+len(wantType[i])+1 {
			t.Fatalf("line %d: schema_version must be the 2nd key right after type, got %q", i, line)
		}
	}
}

// 验收 2：超时包的 rtt_ms / ttl 都必须 null，不能用 0 填充。
func TestTickTimeoutUsesNull(t *testing.T) {
	var buf bytes.Buffer
	rep := probe.Reply{Addr: "203.0.113.7", Status: probe.StatusTimeout, RTT: 0, TTL: 0, Size: 32, At: at()}
	if err := New(&buf).Tick("rid-1", "203.0.113.7", rep); err != nil {
		t.Fatalf("Tick returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"tick","schema_version":1,"run_id":"rid-1","timestamp":1797645600000,"target":"203.0.113.7","protocol":"icmp","status":"timeout","rtt_ms":null,"ttl":null}`
	assertIdentical(t, line, want)
	assertNoSpace(t, line)
	assertKeys(t, line, tickKeys)
}

// 验收 3：亚毫秒 RTT 保留 3 位小数（460µs → 0.46）。
func TestTickSubMillisecond(t *testing.T) {
	var buf bytes.Buffer
	rep := probe.Reply{Status: probe.StatusOK, RTT: 460 * time.Microsecond, TTL: 128, At: at()}
	if err := New(&buf).Tick("rid-1", "127.0.0.1", rep); err != nil {
		t.Fatalf("Tick returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"tick","schema_version":1,"run_id":"rid-1","timestamp":1797645600000,"target":"127.0.0.1","protocol":"icmp","status":"ok","rtt_ms":0.46,"ttl":128}`
	assertIdentical(t, line, want)
}

// 验收 4：target 保持入参形态，解析后的 addr 不得出现在 tick 行里。
func TestTickKeepsInputTarget(t *testing.T) {
	var buf bytes.Buffer
	rep := probe.Reply{Addr: "203.0.113.9", Status: probe.StatusOK, RTT: 5 * time.Millisecond, TTL: 51, At: at()}
	if err := New(&buf).Tick("rid", "weibo.cn", rep); err != nil {
		t.Fatalf("Tick returned error: %v", err)
	}
	line := mustLine(t, &buf)
	if !strings.Contains(line, `"target":"weibo.cn"`) {
		t.Fatalf("target must stay in input form, got %q", line)
	}
	if strings.Contains(line, "203.0.113.9") {
		t.Fatalf("resolved addr must not appear in tick, got %q", line)
	}
}

// ok 但 TTL 未知（0）时 ttl 必须是 null，而不是 0。
func TestTickOKWithUnknownTTL(t *testing.T) {
	var buf bytes.Buffer
	rep := probe.Reply{Status: probe.StatusOK, RTT: 2 * time.Millisecond, TTL: 0, At: at()}
	if err := New(&buf).Tick("rid-1", "1.2.3.4", rep); err != nil {
		t.Fatalf("Tick returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"tick","schema_version":1,"run_id":"rid-1","timestamp":1797645600000,"target":"1.2.3.4","protocol":"icmp","status":"ok","rtt_ms":2,"ttl":null}`
	assertIdentical(t, line, want)
}

// 非 ok 状态即使带着脏 RTT / TTL，也必须全部输出 null。
func TestTickNonOKStatusNeverLeaksValues(t *testing.T) {
	for _, st := range []probe.Status{probe.StatusTimeout, probe.StatusUnreachable, probe.StatusError} {
		var buf bytes.Buffer
		rep := probe.Reply{Status: st, RTT: 5 * time.Millisecond, TTL: 64, At: at()}
		if err := New(&buf).Tick("rid-1", "1.2.3.4", rep); err != nil {
			t.Fatalf("Tick returned error: %v", err)
		}
		line := mustLine(t, &buf)
		if !strings.Contains(line, `"status":"`+string(st)+`"`) {
			t.Fatalf("wrong status in %q", line)
		}
		if !strings.Contains(line, `"rtt_ms":null`) || !strings.Contains(line, `"ttl":null`) {
			t.Fatalf("status %q must null rtt_ms and ttl, got %q", st, line)
		}
		assertKeys(t, line, tickKeys)
	}
}

// 验收 5：有 RTT 的汇总；StartedAt 零值 → null。
func TestSummaryWithRTT(t *testing.T) {
	var buf bytes.Buffer
	s := Summary{
		RunID:      "rid-1",
		Target:     "example.com",
		FinishedAt: time.UnixMilli(1797645660005),
		Min:        10 * time.Millisecond,
		Avg:        15500 * time.Microsecond,
		P95:        20 * time.Millisecond,
		HasRTT:     true,
		LossRate:   0.2,
		Sent:       5,
		Recv:       4,
	}
	if err := New(&buf).Summary(s); err != nil {
		t.Fatalf("Summary returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"summary","schema_version":1,"run_id":"rid-1","target":"example.com","protocol":"icmp","status":"completed","created_at":1797645660005,"started_at":null,"finished_at":1797645660005,"min_ms":10,"avg_ms":15.5,"p95_ms":20,"loss_rate":0.2,"samples_sent":5,"samples_recv":4,"error":null}`
	assertIdentical(t, line, want)
	assertNoSpace(t, line)
	assertKeys(t, line, summaryKeys)
}

// StartedAt 有值时必须回填 epoch 毫秒。
func TestSummaryStartedAt(t *testing.T) {
	var buf bytes.Buffer
	s := Summary{
		RunID:      "rid-1",
		Target:     "example.com",
		StartedAt:  time.UnixMilli(1797645600000),
		FinishedAt: time.UnixMilli(1797645660000),
		Min:        time.Millisecond,
		Avg:        2 * time.Millisecond,
		P95:        3 * time.Millisecond,
		HasRTT:     true,
		LossRate:   0,
		Sent:       3,
		Recv:       3,
	}
	if err := New(&buf).Summary(s); err != nil {
		t.Fatalf("Summary returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"summary","schema_version":1,"run_id":"rid-1","target":"example.com","protocol":"icmp","status":"completed","created_at":1797645660000,"started_at":1797645600000,"finished_at":1797645660000,"min_ms":1,"avg_ms":2,"p95_ms":3,"loss_rate":0,"samples_sent":3,"samples_recv":3,"error":null}`
	assertIdentical(t, line, want)
}

// 验收 6：无 RTT 时三个 *_ms 全 null，loss_rate 按原值输出（保留 6 位）。
func TestSummaryWithoutRTT(t *testing.T) {
	var buf bytes.Buffer
	s := Summary{
		RunID:      "rid-1",
		Target:     "203.0.113.7",
		FinishedAt: time.UnixMilli(1797645660000),
		HasRTT:     false,
		LossRate:   0.6666666666, // round6 → 0.666667
		Sent:       3,
		Recv:       0,
	}
	if err := New(&buf).Summary(s); err != nil {
		t.Fatalf("Summary returned error: %v", err)
	}
	line := mustLine(t, &buf)
	want := `{"type":"summary","schema_version":1,"run_id":"rid-1","target":"203.0.113.7","protocol":"icmp","status":"completed","created_at":1797645660000,"started_at":null,"finished_at":1797645660000,"min_ms":null,"avg_ms":null,"p95_ms":null,"loss_rate":0.666667,"samples_sent":3,"samples_recv":0,"error":null}`
	assertIdentical(t, line, want)
	assertKeys(t, line, summaryKeys)
}

// 验收 7：error 的 run_id / target 指针为 nil 时输出 null。
func TestErrorNilContext(t *testing.T) {
	var buf bytes.Buffer
	before := time.Now().UnixMilli()
	if err := New(&buf).Error(nil, nil, "ICMP_INIT_FAILED", "load-iphlpapi-failed", false); err != nil {
		t.Fatalf("Error returned error: %v", err)
	}
	line := mustLine(t, &buf)
	assertNoSpace(t, line)
	assertKeys(t, line, errorKeys)
	if !strings.HasPrefix(line, `{"type":"error","schema_version":1,"run_id":null,"timestamp":`) {
		t.Fatalf("unexpected head: %q", line)
	}
	if !strings.Contains(line, `"target":null,"code":"ICMP_INIT_FAILED","message":"load-iphlpapi-failed","recoverable":false}`) {
		t.Fatalf("unexpected tail: %q", line)
	}
	var obj struct {
		Timestamp int64 `json:"timestamp"`
	}
	if err := json.Unmarshal([]byte(line), &obj); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if obj.Timestamp < before || obj.Timestamp > time.Now().UnixMilli() {
		t.Fatalf("timestamp %d not within [%d, now]", obj.Timestamp, before)
	}
}

// 验收 7（续）：非 nil 指针原值输出。
func TestErrorWithContext(t *testing.T) {
	var buf bytes.Buffer
	runID, target := "rid-1", "no-such-host.example"
	err := New(&buf).Error(&runID, &target, "DNS_RESOLVE_FAILED", "lookup-failed", true)
	if err != nil {
		t.Fatalf("Error returned error: %v", err)
	}
	line := mustLine(t, &buf)
	if !strings.HasPrefix(line, `{"type":"error","schema_version":1,"run_id":"rid-1","timestamp":`) {
		t.Fatalf("unexpected head: %q", line)
	}
	if !strings.Contains(line, `"target":"no-such-host.example","code":"DNS_RESOLVE_FAILED"`) {
		t.Fatalf("unexpected middle: %q", line)
	}
	if !strings.HasSuffix(line, `"recoverable":true}`) {
		t.Fatalf("unexpected tail: %q", line)
	}
	assertKeys(t, line, errorKeys)
}

// 验收 9 的豁免用例：message 里的空格保留，但 & > < 不得被 HTML 转义。
func TestNoHTMLEscaping(t *testing.T) {
	var buf bytes.Buffer
	if err := New(&buf).Error(nil, nil, "STREAM_PARSE_FAILED", "a & b > c < d", true); err != nil {
		t.Fatalf("Error returned error: %v", err)
	}
	line := mustLine(t, &buf)
	if strings.Contains(line, `\u0026`) || strings.Contains(line, `\u003e`) || strings.Contains(line, `\u003c`) {
		t.Fatalf("HTML must not be escaped, got %q", line)
	}
	if !strings.Contains(line, `"message":"a & b > c < d"`) {
		t.Fatalf("message not preserved, got %q", line)
	}
}

// 多次调用 → 每行一个对象，行间没有空行。
func TestMultipleLinesNoBlankLine(t *testing.T) {
	var buf bytes.Buffer
	w := New(&buf)
	if err := w.Tick("rid-1", "1.2.3.4", probe.Reply{Status: probe.StatusOK, RTT: time.Millisecond, TTL: 64, At: at()}); err != nil {
		t.Fatalf("Tick: %v", err)
	}
	if err := w.Tick("rid-1", "1.2.3.4", probe.Reply{Status: probe.StatusTimeout, At: at()}); err != nil {
		t.Fatalf("Tick: %v", err)
	}
	if err := w.Summary(Summary{RunID: "rid-1", Target: "1.2.3.4", FinishedAt: at()}); err != nil {
		t.Fatalf("Summary: %v", err)
	}
	lines := strings.Split(strings.TrimSuffix(buf.String(), "\n"), "\n")
	if len(lines) != 3 {
		t.Fatalf("want 3 lines, got %d: %q", len(lines), buf.String())
	}
	for i, l := range lines {
		if l == "" {
			t.Fatalf("line %d is blank", i)
		}
		var obj map[string]any
		if err := json.Unmarshal([]byte(l), &obj); err != nil {
			t.Fatalf("line %d not JSON: %v", i, err)
		}
	}
	if buf.String() != strings.Join(lines, "\n")+"\n" {
		t.Fatalf("unexpected framing: %q", buf.String())
	}
}

// errWriter 永远返回错误，用于验证写失败不被吞掉。
type errWriter struct{ err error }

func (e errWriter) Write(p []byte) (int, error) { return 0, e.err }

func TestWriteErrorPropagated(t *testing.T) {
	boom := errors.New("boom")
	w := New(errWriter{err: boom})
	if err := w.Tick("rid-1", "1.2.3.4", probe.Reply{Status: probe.StatusOK, RTT: time.Millisecond, At: at()}); !errors.Is(err, boom) {
		t.Fatalf("Tick should return write error, got %v", err)
	}
	if err := w.Summary(Summary{RunID: "rid-1", Target: "1.2.3.4", FinishedAt: at()}); !errors.Is(err, boom) {
		t.Fatalf("Summary should return write error, got %v", err)
	}
	if err := w.Error(nil, nil, "ICMP_INIT_FAILED", "x", false); !errors.Is(err, boom) {
		t.Fatalf("Error should return write error, got %v", err)
	}
}

// 精度工具函数的边界。
func TestRounding(t *testing.T) {
	cases := []struct {
		name string
		got  float64
		want float64
	}{
		{"12.2999999ms→12.3", round3(12.2999999), 12.3},
		{"0.46ms", round3(0.46), 0.46},
		{"0ms", round3(0), 0},
		{"0.0004ms→0", round3(0.0004), 0},
		{"0.1+0.2→0.3", round6(0.1 + 0.2), 0.3},
		{"1/3→0.333333", round6(1.0 / 3.0), 0.333333},
	}
	for _, c := range cases {
		if c.got != c.want {
			t.Errorf("%s: got %v want %v", c.name, c.got, c.want)
		}
	}
	// -0 必须归一成 0，JSON 里不能出现 "-0"。
	if s := jsonNumber(round3(math.Copysign(0, -1))); s != "0" {
		t.Fatalf("negative zero must render as 0, got %q", s)
	}
	if s := jsonNumber(round6(math.Copysign(0, -1))); s != "0" {
		t.Fatalf("negative zero must render as 0, got %q", s)
	}
}

// jsonNumber 用 encoding/json 渲染一个浮点数，便于断言不会输出 -0。
func jsonNumber(v float64) string {
	b, err := json.Marshal(v)
	if err != nil {
		return "err"
	}
	return string(b)
}
