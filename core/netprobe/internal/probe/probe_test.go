package probe_test

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// loopback 与 TEST-NET-1 是本工作区允许访问的唯二网络目标（PM_host §7.2）。
const (
	loopbackTarget  = "127.0.0.1"
	blackholeTarget = "192.0.2.1"
)

// newPingerOrSkip 在本平台无法创建探测句柄时跳过用例（非 Windows 平台）
// 并打印原因，保证测试在别的平台仍可编译运行。
//
// 权限不足（Linux 非 root、ping_group_range=1 0）时 NewPinger 返回
// ErrPrivilegeRequired，这是运行环境的权限限制，不是探测逻辑回归；
// 依赖真实句柄的用例允许据此 SKIP，但 Windows 上仍必须真实执行，不得一律跳过。
func newPingerOrSkip(t *testing.T) probe.Pinger {
	t.Helper()
	p, err := probe.NewPinger()
	if err != nil {
		t.Skipf("NewPinger 不可用，跳过依赖真实 ICMP 的用例：%v（errors.Is(ErrInitFailed)=%v）", err, errors.Is(err, probe.ErrInitFailed))
	}
	t.Cleanup(func() {
		if cerr := p.Close(); cerr != nil {
			t.Errorf("Close() 返回错误：%v", cerr)
		}
	})
	return p
}

// 验收 1：NewPinger 可用，Close 可重入且不泄漏。
func TestNewPingerAndCloseIsIdempotent(t *testing.T) {
	p := newPingerOrSkip(t)
	if err := p.Close(); err != nil {
		t.Fatalf("首次 Close() 失败：%v", err)
	}
	if err := p.Close(); err != nil {
		t.Fatalf("第二次 Close() 应为幂等 no-op，实际返回：%v", err)
	}
}

// 验收 2：loopback 单包探测 → ok / RTT>0 / TTL>0 / Size 回填。
func TestPingLoopback(t *testing.T) {
	p := newPingerOrSkip(t)

	const size = 32
	for seq := 1; seq <= 3; seq++ {
		rep := p.Ping(context.Background(), probe.Request{
			Target:  loopbackTarget,
			Addr:    loopbackTarget,
			Seq:     seq,
			Size:    size,
			Timeout: time.Second,
		})
		t.Logf("seq=%d status=%s rtt=%v ttl=%d size=%d addr=%s err=%v",
			rep.Seq, rep.Status, rep.RTT, rep.TTL, rep.Size, rep.Addr, rep.Err)

		if rep.Status != probe.StatusOK {
			t.Fatalf("seq=%d 期望 StatusOK，实际 %q（err=%v）", seq, rep.Status, rep.Err)
		}
		if rep.RTT <= 0 {
			t.Fatalf("seq=%d StatusOK 时 RTT 必须 > 0，实际 %v", seq, rep.RTT)
		}
		if rep.TTL <= 0 {
			t.Fatalf("seq=%d StatusOK 时 TTL 必须 > 0，实际 %d", seq, rep.TTL)
		}
		if rep.Size != size {
			t.Fatalf("seq=%d Size 应回填请求的 %d，实际 %d", seq, size, rep.Size)
		}
		if rep.Err != nil {
			t.Fatalf("seq=%d StatusOK 时 Err 必须为 nil，实际 %v", seq, rep.Err)
		}
		if rep.Target != loopbackTarget || rep.Addr != loopbackTarget || rep.Seq != seq {
			t.Fatalf("seq=%d Target/Addr/Seq 未原样回填：%q/%q/%d", seq, rep.Target, rep.Addr, rep.Seq)
		}
		if rep.At.IsZero() {
			t.Fatalf("seq=%d At 不应为零值", seq)
		}
	}
}

// 验收 3 / 6：TEST-NET-1 必不通，结果只能是 timeout 或 unreachable，且不产生 Err。
func TestPingBlackhole(t *testing.T) {
	p := newPingerOrSkip(t)

	rep := p.Ping(context.Background(), probe.Request{
		Target:  blackholeTarget,
		Addr:    blackholeTarget,
		Seq:     1,
		Size:    32,
		Timeout: 300 * time.Millisecond,
	})
	t.Logf("status=%s rtt=%v ttl=%d err=%v", rep.Status, rep.RTT, rep.TTL, rep.Err)

	if rep.Status != probe.StatusTimeout && rep.Status != probe.StatusUnreachable {
		t.Fatalf("期望 timeout 或 unreachable，实际 %q（err=%v）", rep.Status, rep.Err)
	}
	if rep.RTT != 0 {
		t.Fatalf("非 ok 状态 RTT 必须为 0，实际 %v", rep.RTT)
	}
	if rep.Err != nil {
		t.Fatalf("timeout/unreachable 属于正常测量结果，Err 必须为 nil，实际 %v", rep.Err)
	}
}

// 验收 4：ResolveIPv4 的正例与反例。
func TestResolveIPv4(t *testing.T) {
	ok := []struct {
		in   string
		want string
	}{
		{"8.8.8.8", "8.8.8.8"},
		{"192.0.2.1", "192.0.2.1"},
		{"127.0.0.1", "127.0.0.1"},
		{"localhost", "127.0.0.1"}, // hosts 文件，不依赖外网 DNS
	}
	for _, c := range ok {
		got, err := probe.ResolveIPv4(c.in)
		if err != nil {
			t.Errorf("ResolveIPv4(%q) 期望 %q，实际报错 %v", c.in, c.want, err)
			continue
		}
		if got != c.want {
			t.Errorf("ResolveIPv4(%q) = %q，期望 %q", c.in, got, c.want)
		}
	}

	bad := []string{
		"",
		"   ",
		"::1",
		"[::1]",
		"2001:db8::1",
		"bad host name",
		"127.0.0.1:80",
		"example.com/path",
		"http://example.com",
		"-bad-.com",
		strings.Repeat("a", 64) + ".com",
	}
	for _, in := range bad {
		got, err := probe.ResolveIPv4(in)
		if err == nil {
			t.Errorf("ResolveIPv4(%q) 应返回错误，实际 = %q", in, got)
			continue
		}
		t.Logf("ResolveIPv4(%q) 正确报错：%v", in, err)
	}
}

// 验收 5：Close 之后 Ping 返回 StatusError 且不 panic。
func TestPingAfterClose(t *testing.T) {
	p := newPingerOrSkip(t)
	if err := p.Close(); err != nil {
		t.Fatalf("Close() 失败：%v", err)
	}
	defer func() {
		if r := recover(); r != nil {
			t.Fatalf("Close 之后 Ping 发生 panic：%v", r)
		}
	}()
	rep := p.Ping(context.Background(), probe.Request{
		Target:  loopbackTarget,
		Addr:    loopbackTarget,
		Seq:     1,
		Size:    32,
		Timeout: time.Second,
	})
	t.Logf("closed pinger: status=%s rtt=%v err=%v", rep.Status, rep.RTT, rep.Err)
	if rep.Status != probe.StatusError {
		t.Fatalf("Close 之后期望 StatusError，实际 %q", rep.Status)
	}
	if rep.Err == nil {
		t.Fatal("StatusError 时 Err 必须非 nil")
	}
	if rep.RTT != 0 {
		t.Fatalf("StatusError 时 RTT 必须为 0，实际 %v", rep.RTT)
	}
}

// 超时语义：ctx 已取消时不调用系统 API，直接 StatusError。
func TestPingContextCancelled(t *testing.T) {
	p := newPingerOrSkip(t)

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	start := time.Now()
	rep := p.Ping(ctx, probe.Request{
		Target:  loopbackTarget,
		Addr:    loopbackTarget,
		Seq:     1,
		Size:    32,
		Timeout: time.Second,
	})
	elapsed := time.Since(start)
	t.Logf("cancelled ctx: status=%s err=%v elapsed=%v", rep.Status, rep.Err, elapsed)

	if rep.Status != probe.StatusError {
		t.Fatalf("ctx 已取消时期望 StatusError，实际 %q", rep.Status)
	}
	if !errors.Is(rep.Err, context.Canceled) {
		t.Fatalf("Err 应 wrap context.Canceled，实际 %v", rep.Err)
	}
	if elapsed > 500*time.Millisecond {
		t.Fatalf("ctx 已取消时不应等待系统调用，实际耗时 %v", elapsed)
	}
}

// 参数边界：超出 0–65500 的载荷大小、非法 Addr 都应 StatusError 而不是 panic。
func TestPingInvalidRequest(t *testing.T) {
	p := newPingerOrSkip(t)

	cases := []struct {
		name string
		req  probe.Request
	}{
		{"size-too-large", probe.Request{Target: loopbackTarget, Addr: loopbackTarget, Seq: 1, Size: 65501, Timeout: time.Second}},
		{"size-negative", probe.Request{Target: loopbackTarget, Addr: loopbackTarget, Seq: 1, Size: -1, Timeout: time.Second}},
		{"addr-invalid", probe.Request{Target: loopbackTarget, Addr: "::1", Seq: 1, Size: 32, Timeout: time.Second}},
	}
	for _, c := range cases {
		rep := p.Ping(context.Background(), c.req)
		t.Logf("%s: status=%s err=%v", c.name, rep.Status, rep.Err)
		if rep.Status != probe.StatusError || rep.Err == nil {
			t.Errorf("%s 期望 StatusError 且 Err 非 nil，实际 status=%q err=%v", c.name, rep.Status, rep.Err)
		}
		if rep.RTT != 0 {
			t.Errorf("%s StatusError 时 RTT 必须为 0，实际 %v", c.name, rep.RTT)
		}
	}
}

// 载荷 0 字节（-l 0）不应崩溃；Windows 允许 0 载荷，应得到 ok。
func TestPingZeroPayload(t *testing.T) {
	p := newPingerOrSkip(t)

	rep := p.Ping(context.Background(), probe.Request{
		Target:  loopbackTarget,
		Addr:    loopbackTarget,
		Seq:     1,
		Size:    0,
		Timeout: time.Second,
	})
	t.Logf("size=0: status=%s rtt=%v ttl=%d size=%d err=%v", rep.Status, rep.RTT, rep.TTL, rep.Size, rep.Err)
	if rep.Status != probe.StatusOK {
		t.Fatalf("size=0 期望 StatusOK，实际 %q（err=%v）", rep.Status, rep.Err)
	}
	if rep.Size != 0 {
		t.Fatalf("size=0 时 Reply.Size 应为 0，实际 %d", rep.Size)
	}
}
