// Package stats 提供纯函数统计汇总：输入一串采样（成功/失败 + RTT），
// 输出 min / avg / max / p95 / 收发数 / 丢包率。
//
// 本包零内部依赖，不 import internal/probe，仅使用标准库；纯函数，
// 无全局状态、无 time.Now()、无随机。
package stats

import (
	"math"
	"sort"
	"time"
)

// Sample 一个采样点。OK=false 时 RTT 无意义（必须忽略，禁止当 0 计入平均）。
type Sample struct {
	OK  bool
	RTT time.Duration
}

// Summary 统计结果，字段与 tech-spec 3.4 的 RunSummary 口径一致。
type Summary struct {
	Sent, Recv    int           // 发包数 / 收包数（Recv 只计 OK 样本）
	LossRate      float64       // 0..1，= 1 - Recv/Sent；Sent=0 时固定 0
	LossPercent   int           // LossRate*100 四舍五入（0.125 → 13，0.25 → 25）
	Min, Avg, Max time.Duration // 仅统计 OK 样本
	P95           time.Duration // 最近秩法第 95 百分位，仅 OK 样本
	HasRTT        bool          // 至少有一个 OK 样本
}

// Summarize 按 tech-spec 3.4 口径汇总；不得修改入参切片。
func Summarize(samples []Sample) Summary {
	s := Summary{Sent: len(samples)}

	// OK 样本的 RTT 拷贝一份，排序在副本上进行，绝不触碰入参切片。
	okRTTs := make([]time.Duration, 0, s.Sent)
	var sumNs int64

	for _, sp := range samples {
		if sp.OK {
			s.Recv++
			okRTTs = append(okRTTs, sp.RTT)
			sumNs += int64(sp.RTT)
		}
	}

	if s.Sent == 0 {
		s.LossRate = 0
	} else {
		s.LossRate = 1 - float64(s.Recv)/float64(s.Sent)
	}
	s.LossPercent = int(math.Round(s.LossRate * 100))

	if s.Recv == 0 {
		// Recv == 0 时 Min/Avg/Max/P95 全为 0，HasRTT = false。
		return s
	}

	sort.Slice(okRTTs, func(i, j int) bool { return okRTTs[i] < okRTTs[j] })

	n := len(okRTTs)
	s.Min = okRTTs[0]
	s.Max = okRTTs[n-1]
	// 平均按纳秒精确整数除法；统计层不做任何毫秒截断（毫秒换算只发生在输出层）。
	s.Avg = time.Duration(sumNs / int64(n))
	// 最近秩法：rank = ceil(0.95 * n)，取值 sorted[rank-1]。
	rank := int(math.Ceil(0.95 * float64(n)))
	s.P95 = okRTTs[rank-1]
	s.HasRTT = true

	return s
}
