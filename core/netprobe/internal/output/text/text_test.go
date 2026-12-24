package text

import (
	"bytes"
	"strings"
	"testing"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// ms 便于在用例里写整毫秒。
func ms(v float64) time.Duration { return time.Duration(v * float64(time.Millisecond)) }

// TestHeader 逐字符对齐 ping.exe 首行。
func TestHeader(t *testing.T) {
	var buf bytes.Buffer
	Header(&buf, "weibo.cn", "111.13.134.24", 32)

	want := "Pinging weibo.cn [111.13.134.24] with 32 bytes of data:\n"
	if got := buf.String(); got != want {
		t.Fatalf("Header 输出 = %q，期望 %q", got, want)
	}
}

// TestPacket 覆盖四种状态；acceptance 1。
func TestPacket(t *testing.T) {
	tests := []struct {
		name string
		rep  probe.Reply
		want string
	}{
		{
			name: "OK 整毫秒四舍五入",
			rep: probe.Reply{
				Addr:   "111.13.134.24",
				Status: probe.StatusOK,
				RTT:    ms(23.4),
				TTL:    53,
				Size:   32,
			},
			want: "Reply from 111.13.134.24: bytes=32 time=23ms TTL=53\n",
		},
		{
			name: "OK 亚毫秒输出 <1ms",
			rep: probe.Reply{
				Addr:   "127.0.0.1",
				Status: probe.StatusOK,
				RTT:    420 * time.Microsecond,
				TTL:    128,
				Size:   64,
			},
			want: "Reply from 127.0.0.1: bytes=64 time=<1ms TTL=128\n",
		},
		{
			name: "OK 恰好 1ms 不退化成 <1ms",
			rep: probe.Reply{
				Addr:   "8.8.8.8",
				Status: probe.StatusOK,
				RTT:    time.Millisecond,
				TTL:    54,
				Size:   32,
			},
			want: "Reply from 8.8.8.8: bytes=32 time=1ms TTL=54\n",
		},
		{
			name: "OK RTT 为 0 时输出 0ms",
			rep: probe.Reply{
				Addr:   "127.0.0.1",
				Status: probe.StatusOK,
				RTT:    0,
				TTL:    128,
				Size:   32,
			},
			want: "Reply from 127.0.0.1: bytes=32 time=0ms TTL=128\n",
		},
		{
			name: "超时固定行",
			rep: probe.Reply{
				Addr:   "192.0.2.1",
				Status: probe.StatusTimeout,
			},
			want: "Request timed out.\n",
		},
		{
			name: "不可达用 rep.Addr",
			rep: probe.Reply{
				Addr:   "192.0.2.1",
				Status: probe.StatusUnreachable,
			},
			want: "Reply from 192.0.2.1: Destination host unreachable.\n",
		},
		{
			name: "StatusError 不写任何字节",
			rep: probe.Reply{
				Addr:   "192.0.2.1",
				Status: probe.StatusError,
				Err:    errTest("boom"),
			},
			want: "",
		},
	}

	for _, tt := range tests {
		tt := tt
		t.Run(tt.name, func(t *testing.T) {
			var buf bytes.Buffer
			Packet(&buf, tt.rep)
			if got := buf.String(); got != tt.want {
				t.Fatalf("Packet(%s) 输出 = %q，期望 %q", tt.rep.Status, got, tt.want)
			}
		})
	}
}

// TestFooterWithRTT acceptance 2 + 10：HasRTT 时三行齐全、Lost 来自 Sent-Recv、百分比来自 LossPercent。
func TestFooterWithRTT(t *testing.T) {
	var buf bytes.Buffer
	Footer(&buf, "example.com", Stats{
		Sent:        4,
		Recv:        3,
		LossPercent: 25,
		Min:         ms(23.2),
		Avg:         ms(24.4),
		Max:         ms(25.6),
		HasRTT:      true,
	})

	want := "\nPing statistics for example.com:\n" +
		"    Packets: Sent = 4, Received = 3, Lost = 1 (25% loss),\n" +
		"Approximate round trip times in milli-seconds:\n" +
		"    Minimum = 23ms, Maximum = 26ms, Average = 24ms\n"
	if got := buf.String(); got != want {
		t.Fatalf("Footer 输出 = %q，期望 %q", got, want)
	}
}

// TestFooterWithoutRTT acceptance 2：HasRTT=false 时不打印 Approximate 段。
func TestFooterWithoutRTT(t *testing.T) {
	var buf bytes.Buffer
	Footer(&buf, "192.0.2.1", Stats{
		Sent:        1,
		Recv:        0,
		LossPercent: 100,
		HasRTT:      false,
	})

	want := "\nPing statistics for 192.0.2.1:\n" +
		"    Packets: Sent = 1, Received = 0, Lost = 1 (100% loss),\n"
	got := buf.String()
	if got != want {
		t.Fatalf("Footer 输出 = %q，期望 %q", got, want)
	}
	if strings.Contains(got, "Approximate round trip times") {
		t.Fatalf("HasRTT=false 时不应出现 Approximate 段：%q", got)
	}
}

// TestFooterRecvZeroNoRTT 即使调用方误置 HasRTT=true，Recv=0 也不打印 RTT 段。
func TestFooterRecvZeroNoRTT(t *testing.T) {
	var buf bytes.Buffer
	Footer(&buf, "192.0.2.1", Stats{
		Sent:        2,
		Recv:        0,
		LossPercent: 100,
		Min:         ms(1),
		Avg:         ms(1),
		Max:         ms(1),
		HasRTT:      true,
	})

	got := buf.String()
	if strings.Contains(got, "Minimum") || strings.Contains(got, "Approximate") {
		t.Fatalf("Recv=0 时不应出现 RTT 段：%q", got)
	}
	if !strings.Contains(got, "Lost = 2 (100% loss),") {
		t.Fatalf("Lost 应按 Sent-Recv 计算：%q", got)
	}
}

// TestFullyMatchedRun 把 Header / Packet×4 / Footer 拼成 tech-spec 3.1 的完整样例。
func TestFullyMatchedRun(t *testing.T) {
	var buf bytes.Buffer
	Header(&buf, "example.com", "93.184.216.34", 32)
	Packet(&buf, probe.Reply{Addr: "93.184.216.34", Status: probe.StatusOK, RTT: ms(23), TTL: 54, Size: 32})
	Packet(&buf, probe.Reply{Addr: "93.184.216.34", Status: probe.StatusOK, RTT: ms(25), TTL: 54, Size: 32})
	Packet(&buf, probe.Reply{Addr: "93.184.216.34", Status: probe.StatusTimeout, Size: 32})
	Packet(&buf, probe.Reply{Addr: "93.184.216.34", Status: probe.StatusOK, RTT: ms(24), TTL: 54, Size: 32})
	Footer(&buf, "example.com", Stats{
		Sent: 4, Recv: 3, LossPercent: 25,
		Min: ms(23), Avg: ms(24), Max: ms(25), HasRTT: true,
	})

	want := "Pinging example.com [93.184.216.34] with 32 bytes of data:\n" +
		"Reply from 93.184.216.34: bytes=32 time=23ms TTL=54\n" +
		"Reply from 93.184.216.34: bytes=32 time=25ms TTL=54\n" +
		"Request timed out.\n" +
		"Reply from 93.184.216.34: bytes=32 time=24ms TTL=54\n" +
		"\n" +
		"Ping statistics for example.com:\n" +
		"    Packets: Sent = 4, Received = 3, Lost = 1 (25% loss),\n" +
		"Approximate round trip times in milli-seconds:\n" +
		"    Minimum = 23ms, Maximum = 25ms, Average = 24ms\n"
	if got := buf.String(); got != want {
		t.Fatalf("完整输出不匹配\n got = %q\nwant = %q", got, want)
	}
}

// errTest 是极简 error 实现，避免测试里引 fmt 只为造错。
type errTest string

func (e errTest) Error() string { return string(e) }
