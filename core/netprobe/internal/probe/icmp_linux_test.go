package probe_test

import (
	"context"
	"errors"
	"testing"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// 本文件是 Linux ICMP 实现（icmp_linux.go）的配套用例。与 probe_test.go 同属 probe_test 包：
// NewPinger 在当前平台不可用时（如无 ICMP 权限）由 newPingerOrSkip 统一 t.Skipf，保证别的平台仍可编译运行。
// 网络目标只允许 loopback（127.0.0.1）与 TEST-NET-1（192.0.2.1）。

// 验收：loopback 单包探测 → ok / RTT>0 / TTL>0 / Size 回填 / 字段原样回填。
func TestLinuxPingLoopback(t *testing.T) {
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

// 验收：seq 过滤——相邻两个不同 seq 的请求，应答的 seq 必须各自匹配，不串包。
func TestLinuxPingSeqMatching(t *testing.T) {
	p := newPingerOrSkip(t)

	for _, seq := range []int{10, 11, 12} {
		rep := p.Ping(context.Background(), probe.Request{
			Target:  loopbackTarget,
			Addr:    loopbackTarget,
			Seq:     seq,
			Size:    32,
			Timeout: time.Second,
		})
		t.Logf("seq=%d status=%s rtt=%v ttl=%d err=%v", rep.Seq, rep.Status, rep.RTT, rep.TTL, rep.Err)
		if rep.Status != probe.StatusOK {
			t.Fatalf("seq=%d 期望 StatusOK，实际 %q（err=%v）", seq, rep.Status, rep.Err)
		}
		if rep.Seq != seq {
			t.Fatalf("应答 seq 串包：请求 %d，应答 %d", seq, rep.Seq)
		}
	}
}

// 验收：TEST-NET-1 必不通，结果只能是 timeout 或 unreachable，且不产生 Err。
func TestLinuxPingBlackhole(t *testing.T) {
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
	if rep.TTL != 0 {
		t.Fatalf("非 ok 状态 TTL 必须为 0，实际 %d", rep.TTL)
	}
	if rep.Err != nil {
		t.Fatalf("timeout/unreachable 属于正常测量结果，Err 必须为 nil，实际 %v", rep.Err)
	}
}

// 验收：Close 之后 Ping 返回 StatusError 且不 panic。
func TestLinuxPingAfterClose(t *testing.T) {
	p, err := probe.NewPinger()
	if err != nil {
		t.Skipf("NewPinger() 不可用，跳过：%v", err)
	}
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

// 验收：ctx 已取消时不调用系统 API，直接 StatusError。
func TestLinuxPingContextCancelled(t *testing.T) {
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

// 验收：载荷 0 字节（-l 0）不应崩溃；loopback 应得到 ok。
func TestLinuxPingZeroPayload(t *testing.T) {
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

// 验收：参数边界——超出 0–65500 的载荷大小、非法 Addr 都应 StatusError 而不是 panic。
func TestLinuxPingInvalidRequest(t *testing.T) {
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
