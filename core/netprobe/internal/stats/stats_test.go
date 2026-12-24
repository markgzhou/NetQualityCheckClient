package stats

import (
	"math"
	"testing"
	"time"
)

// ms 是测试内的毫秒换算辅助。
func ms(v int) time.Duration { return time.Duration(v) * time.Millisecond }

// us 是测试内的微秒换算辅助。
func us(v int) time.Duration { return time.Duration(v) * time.Microsecond }

// copySamples 深拷贝入参切片，用于校验 Summarize 不修改原始数据。
func copySamples(in []Sample) []Sample {
	out := make([]Sample, len(in))
	copy(out, in)
	return out
}

func equalSummary(t *testing.T, got, want Summary) {
	t.Helper()
	if got.Sent != want.Sent || got.Recv != want.Recv {
		t.Errorf("收发数: got Sent=%d Recv=%d, want Sent=%d Recv=%d",
			got.Sent, got.Recv, want.Sent, want.Recv)
	}
	if math.Abs(got.LossRate-want.LossRate) > 1e-9 {
		t.Errorf("LossRate: got %v, want %v", got.LossRate, want.LossRate)
	}
	if got.LossPercent != want.LossPercent {
		t.Errorf("LossPercent: got %d, want %d", got.LossPercent, want.LossPercent)
	}
	if got.Min != want.Min || got.Avg != want.Avg || got.Max != want.Max || got.P95 != want.P95 {
		t.Errorf("时长: got Min=%v Avg=%v Max=%v P95=%v; want Min=%v Avg=%v Max=%v P95=%v",
			got.Min, got.Avg, got.Max, got.P95, want.Min, want.Avg, want.Max, want.P95)
	}
	if got.HasRTT != want.HasRTT {
		t.Errorf("HasRTT: got %v, want %v", got.HasRTT, want.HasRTT)
	}
	// 均值必须落在最小值与最大值之间，不允许出现 avg < min 或 avg > max。
	if got.HasRTT && (got.Min > got.Avg || got.Avg > got.Max) {
		t.Errorf("Min/Avg/Max 顺序不满足 Min <= Avg <= Max: Min=%v Avg=%v Max=%v",
			got.Min, got.Avg, got.Max)
	}
}

// 验收 1：nil 样本 → Sent=0, Recv=0, LossRate=0, LossPercent=0, HasRTT=false，四个时长为 0。
func TestNilSamples(t *testing.T) {
	got := Summarize(nil)
	want := Summary{Sent: 0, Recv: 0, LossRate: 0, LossPercent: 0, HasRTT: false}
	equalSummary(t, got, want)
}

// 验收 2：4 个采样、3 个 OK（10/20/30ms）。
func TestMixedThreeOfFour(t *testing.T) {
	in := []Sample{
		{OK: true, RTT: ms(10)},
		{OK: false},
		{OK: true, RTT: ms(20)},
		{OK: true, RTT: ms(30)},
	}
	got := Summarize(in)
	want := Summary{
		Sent: 4, Recv: 3, LossRate: 0.25, LossPercent: 25,
		Min: ms(10), Avg: ms(20), Max: ms(30), P95: ms(30), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 验收 3：全失败（4 个 OK=false）。
func TestAllFail(t *testing.T) {
	in := []Sample{{OK: false}, {OK: false}, {OK: false}, {OK: false}}
	got := Summarize(in)
	want := Summary{Sent: 4, Recv: 0, LossRate: 1, LossPercent: 100, HasRTT: false}
	equalSummary(t, got, want)
}

// 验收 4：100 个 OK 样本（1..100ms）→ P95=95ms, Min=1ms, Max=100ms, Avg=50.5ms（纳秒精确除法）。
func Test100OKSamples(t *testing.T) {
	in := make([]Sample, 100)
	for i := 1; i <= 100; i++ {
		in[i-1] = Sample{OK: true, RTT: ms(i)}
	}
	got := Summarize(in)
	want := Summary{
		Sent: 100, Recv: 100, LossRate: 0, LossPercent: 0,
		Min: ms(1), Avg: ms(50) + time.Millisecond/2, Max: ms(100), P95: ms(95), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 验收 5：20 个样本（1..20ms）→ P95=19ms（rank=19），Avg=10.5ms（纳秒精确除法）。
func Test20OKSamples(t *testing.T) {
	in := make([]Sample, 20)
	for i := 1; i <= 20; i++ {
		in[i-1] = Sample{OK: true, RTT: ms(i)}
	}
	got := Summarize(in)
	want := Summary{
		Sent: 20, Recv: 20, LossRate: 0, LossPercent: 0,
		Min: ms(1), Avg: ms(10) + time.Millisecond/2, Max: ms(20), P95: ms(19), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 验收 6：8 个采样、7 个 OK → LossRate=0.125, LossPercent=13。
func TestEightSamplesSevenOK(t *testing.T) {
	in := []Sample{
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(10)},
		{OK: false},
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(10)},
	}
	got := Summarize(in)
	want := Summary{
		Sent: 8, Recv: 7, LossRate: 0.125, LossPercent: 13,
		Min: ms(10), Avg: ms(10), Max: ms(10), P95: ms(10), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 验收 7：入参不被修改：调用后原切片顺序与取值不变（深拷贝比对）。
func TestInputNotModified(t *testing.T) {
	in := []Sample{
		{OK: true, RTT: ms(30)},
		{OK: false},
		{OK: true, RTT: ms(10)},
		{OK: true, RTT: ms(20)},
		{OK: true, RTT: ms(15)},
	}
	before := copySamples(in)

	_ = Summarize(in)

	if len(in) != len(before) {
		t.Fatalf("入参长度被改变: got %d, want %d", len(in), len(before))
	}
	for i := range before {
		if in[i].OK != before[i].OK || in[i].RTT != before[i].RTT {
			t.Errorf("入参第 %d 项被修改: got %+v, want %+v", i, in[i], before[i])
		}
	}
}

// 验收 8：1 个 OK 样本（7ms）→ P95=7ms, Min=Avg=Max=7ms。
func TestSingleOKSample(t *testing.T) {
	in := []Sample{{OK: true, RTT: ms(7)}}
	got := Summarize(in)
	want := Summary{
		Sent: 1, Recv: 1, LossRate: 0, LossPercent: 0,
		Min: ms(7), Avg: ms(7), Max: ms(7), P95: ms(7), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 返工必修 2-1：两条相等的亚毫秒样本（1600µs = 1.6ms）→ 均值不得被截成 1ms。
func TestSubMsEqualSamples(t *testing.T) {
	in := []Sample{
		{OK: true, RTT: us(1600)},
		{OK: true, RTT: us(1600)},
	}
	got := Summarize(in)
	want := Summary{
		Sent: 2, Recv: 2, LossRate: 0, LossPercent: 0,
		Min: us(1600), Avg: us(1600), Max: us(1600), P95: us(1600), HasRTT: true,
	}
	equalSummary(t, got, want)
}

// 返工必修 2-2：亚毫秒混合样本（400µs / 2600µs）→ Avg=1.5ms（±1ns），不是逐样本截断后的 1ms。
func TestSubMsMixedSamples(t *testing.T) {
	in := []Sample{
		{OK: true, RTT: us(400)},
		{OK: true, RTT: us(2600)},
	}
	got := Summarize(in)

	if got.Sent != 2 || got.Recv != 2 {
		t.Errorf("收发数: got Sent=%d Recv=%d, want 2/2", got.Sent, got.Recv)
	}
	if got.Min != us(400) || got.Max != us(2600) || got.P95 != us(2600) {
		t.Errorf("Min/Max/P95: got Min=%v Max=%v P95=%v; want Min=400µs Max=2600µs P95=2600µs",
			got.Min, got.Max, got.P95)
	}
	wantAvg := us(1500) // 1.5ms
	if diff := got.Avg - wantAvg; diff < -1 || diff > 1 {
		t.Errorf("Avg: got %v, want %v (±1ns)", got.Avg, wantAvg)
	}
	if got.Avg == ms(1) {
		t.Errorf("Avg 被逐样本截断为 1ms，实际 Avg=%v", got.Avg)
	}
	if got.Min > got.Avg || got.Avg > got.Max {
		t.Errorf("Min/Avg/Max 顺序不满足 Min <= Avg <= Max: Min=%v Avg=%v Max=%v",
			got.Min, got.Avg, got.Max)
	}
}
