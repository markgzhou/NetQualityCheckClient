// Package text 把一次探测运行渲染成仿 Windows ping.exe 的人读文本（写 stdout）。
//
// 契约来源：docs/tech-spec.md 3.1「输出规范 / --format text」与
// shared/protocol/samples/ping-text-output.txt。
//
// 职责边界：本包只做格式化，不做统计、不做探测、不吞错误。
// Stats 刻意不依赖 internal/stats——统计口径由调用方（cmd/netprobe）算好后按字段传进来。
// text 模式不打印 p95；p95 只出现在 --format ndjson 的 summary 事件里。
package text

import (
	"fmt"
	"io"
	"math"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// Stats 汇总入参。刻意不依赖 internal/stats：本包只负责格式化。
type Stats struct {
	Sent, Recv    int
	LossPercent   int           // 0..100，调用方已四舍五入
	Min, Avg, Max time.Duration // 仅 HasRTT 时有意义
	HasRTT        bool
}

// Header 打印首行。size 为载荷字节数。
func Header(w io.Writer, target, addr string, size int) {
	fmt.Fprintf(w, "Pinging %s [%s] with %d bytes of data:\n", target, addr, size)
}

// Packet 打印单个包的结果行。
//
// StatusError 什么都不写：本层不吞错误，进程级失败由 main 走 stderr + 退出码。
func Packet(w io.Writer, rep probe.Reply) {
	switch rep.Status {
	case probe.StatusOK:
		fmt.Fprintf(w, "Reply from %s: bytes=%d time=%s TTL=%d\n",
			rep.Addr, rep.Size, formatRTT(rep.RTT), rep.TTL)
	case probe.StatusTimeout:
		fmt.Fprint(w, "Request timed out.\n")
	case probe.StatusUnreachable:
		fmt.Fprintf(w, "Reply from %s: Destination host unreachable.\n", rep.Addr)
	default:
		// StatusError 与未知状态：本层不产出任何字节。
	}
}

// Footer 打印结束统计。
//
// 首行前的空行是格式的一部分（与 ping.exe 一致）；RTT 段仅在
// HasRTT && Recv > 0 时打印，全丢包时不出现。
func Footer(w io.Writer, target string, s Stats) {
	fmt.Fprintf(w, "\nPing statistics for %s:\n", target)
	fmt.Fprintf(w, "    Packets: Sent = %d, Received = %d, Lost = %d (%d%% loss),\n",
		s.Sent, s.Recv, s.Sent-s.Recv, s.LossPercent)

	if !s.HasRTT || s.Recv == 0 {
		return
	}
	fmt.Fprint(w, "Approximate round trip times in milli-seconds:\n")
	fmt.Fprintf(w, "    Minimum = %dms, Maximum = %dms, Average = %dms\n",
		roundMillis(s.Min), roundMillis(s.Max), roundMillis(s.Avg))
}

// formatRTT 把 RTT 渲染成 ping.exe 风格的时间串：
// 0 < rtt < 1ms 固定为 "<1ms"（亚毫秒在本机 loopback 上是常态），其余取整毫秒。
func formatRTT(d time.Duration) string {
	if d > 0 && d < time.Millisecond {
		return "<1ms"
	}
	return fmt.Sprintf("%dms", roundMillis(d))
}

// roundMillis 把 Duration 四舍五入成整毫秒（0.6ms → 1，23.4ms → 23）。
func roundMillis(d time.Duration) int64 {
	return int64(math.Round(float64(d) / float64(time.Millisecond)))
}
