// Package ndjson 把一次探测运行写成 NDJSON 事件流（一行一个 JSON 对象，写 stdout）。
//
// 契约来源：docs/tech-spec.md 3.4（事件结构）与 3.4.1（精度换算口径）、
// shared/protocol/ndjson.schema.json（字段级冻结）、shared/protocol/samples/*.ndjson（样式样例）。
//
// 职责边界：本包只做「结构体 → 一行 JSON」的格式化，不算统计、不做缓冲、不判定 run 终态。
// 字段名与键序由结构体字段顺序冻结（encoding/json 按字段顺序输出），
// 可空字段一律用指针表达，nil 即 null，绝不用 0 占位。
package ndjson

import (
	"encoding/json"
	"io"
	"math"
	"time"

	"netqualitycheck/netprobe/internal/probe"
)

// protocol 是 MVP 唯一产出的探测协议（tcp / udp 为 Schema 预留值）。
const protocol = "icmp"

// schemaVersion 是 NDJSON 事件的协议版本号，必须与 Rust 侧
// contract.rs::SCHEMA_VERSION 保持一致（samples/*.ndjson 每行都带 "schema_version":1）。
const schemaVersion = 1

// Summary 汇总入参。刻意不依赖 internal/stats：本包只负责格式化，
// 统计由调用方（cmd/netprobe）算好后按字段传进来。
type Summary struct {
	RunID      string
	Target     string
	StartedAt  time.Time     // 零值表示「无采样」，输出 null
	FinishedAt time.Time     // created_at / finished_at 都用它
	Min        time.Duration // 以下四项仅在 HasRTT 时有意义
	Avg        time.Duration
	P95        time.Duration
	HasRTT     bool    // false → min_ms / avg_ms / p95_ms 全部 null
	LossRate   float64 // 0..1
	Sent       int
	Recv       int
}

// Writer 串行写 NDJSON 事件；非并发安全，由调用方保证单 goroutine 使用。
type Writer struct {
	w io.Writer
}

// New 创建写向 w 的 Writer。
func New(w io.Writer) *Writer { return &Writer{w: w} }

// tickEvent 对应 Schema 的 tickEvent：键序 = 结构体字段顺序。
type tickEvent struct {
	Type          string   `json:"type"`
	SchemaVersion int      `json:"schema_version"`
	RunID         string   `json:"run_id"`
	Timestamp     int64    `json:"timestamp"`
	Target        string   `json:"target"`
	Protocol      string   `json:"protocol"`
	Status        string   `json:"status"`
	RTTMs         *float64 `json:"rtt_ms"` // 非 ok 恒 null
	TTL           *int     `json:"ttl"`    // 未知恒 null
}

// summaryEvent 对应 Schema 的 runSummary。error 恒为 null：
// Go 只发 status = "completed" 的汇总，failed 由 Rust 补 error 后改写。
type summaryEvent struct {
	Type          string      `json:"type"`
	SchemaVersion int         `json:"schema_version"`
	RunID         string      `json:"run_id"`
	Target        string      `json:"target"`
	Protocol      string      `json:"protocol"`
	Status        string      `json:"status"`
	CreatedAt     int64       `json:"created_at"`
	StartedAt     *int64      `json:"started_at"`
	FinishedAt    int64       `json:"finished_at"`
	MinMs         *float64    `json:"min_ms"`
	AvgMs         *float64    `json:"avg_ms"`
	P95Ms         *float64    `json:"p95_ms"`
	LossRate      float64     `json:"loss_rate"`
	SamplesSent   int         `json:"samples_sent"`
	SamplesRecv   int         `json:"samples_recv"`
	Error         *errorEvent `json:"error"`
}

// errorEvent 对应 Schema 的 probeError；runID / target 为 nil 时输出 null。
type errorEvent struct {
	Type          string  `json:"type"`
	SchemaVersion int     `json:"schema_version"`
	RunID         *string `json:"run_id"`
	Timestamp     int64   `json:"timestamp"`
	Target        *string `json:"target"`
	Code          string  `json:"code"`
	Message       string  `json:"message"`
	Recoverable   bool    `json:"recoverable"`
}

// Tick 写一行 type:"tick" 事件（rep 为一次单包探测结果）。
func (w *Writer) Tick(runID, target string, rep probe.Reply) error {
	ev := tickEvent{
		Type:          "tick",
		SchemaVersion: schemaVersion,
		RunID:         runID,
		Timestamp:     rep.At.UnixMilli(),
		Target:        target, // 用户输入形态，不是解析后的 IP
		Protocol:      protocol,
		Status:        string(rep.Status),
	}
	if rep.Status == probe.StatusOK {
		ev.RTTMs = float64Ptr(round3(durationMillis(rep.RTT)))
		if rep.TTL > 0 {
			ttl := rep.TTL
			ev.TTL = &ttl
		}
	}
	return w.write(ev)
}

// Summary 写一行 type:"summary" 汇总事件。
func (w *Writer) Summary(s Summary) error {
	ev := summaryEvent{
		Type:          "summary",
		SchemaVersion: schemaVersion,
		RunID:         s.RunID,
		Target:        s.Target,
		Protocol:      protocol,
		Status:        "completed", // cancelled / aborted 是 Rust 侧权威终态，Go 不管
		CreatedAt:     s.FinishedAt.UnixMilli(),
		FinishedAt:    s.FinishedAt.UnixMilli(),
		LossRate:      round6(s.LossRate),
		SamplesSent:   s.Sent,
		SamplesRecv:   s.Recv,
	}
	if !s.StartedAt.IsZero() {
		ev.StartedAt = int64Ptr(s.StartedAt.UnixMilli())
	}
	if s.HasRTT {
		// 三个值同生同死：没有 ok 样本就整组 null，不写 0。
		ev.MinMs = float64Ptr(round3(durationMillis(s.Min)))
		ev.AvgMs = float64Ptr(round3(durationMillis(s.Avg)))
		ev.P95Ms = float64Ptr(round3(durationMillis(s.P95)))
	}
	return w.write(ev)
}

// Error 写一行 type:"error" 事件；runID / target 传 nil 表示该维度不适用。
func (w *Writer) Error(runID, target *string, code, message string, recoverable bool) error {
	return w.write(errorEvent{
		Type:          "error",
		SchemaVersion: schemaVersion,
		RunID:         runID,
		Timestamp:     time.Now().UnixMilli(),
		Target:        target,
		Code:          code,
		Message:       message,
		Recoverable:   recoverable,
	})
}

// write 把一个事件编码成紧凑单行写进底层 w；编码或写入失败原样返回给调用方。
// 每次调用新建 Encoder：保证 SetEscapeHTML(false) 一定生效，且本层不引入 bufio 缓冲
// （Encode 结束即写到底层 w，行已落地）。
func (w *Writer) write(ev any) error {
	enc := json.NewEncoder(w.w)
	enc.SetEscapeHTML(false) // 避免 & > < 被转成 \u0026 \u003e \u003c
	return enc.Encode(ev)
}

// durationMillis 把 time.Duration 换算成毫秒浮点（纳秒精度不丢）。
func durationMillis(d time.Duration) float64 {
	return float64(d) / float64(time.Millisecond)
}

// round3 按 tech-spec 3.4.1 保留 3 位小数：round(ms*1000)/1000。
func round3(v float64) float64 {
	return normalizeZero(math.Round(v*1000) / 1000)
}

// round6 给 loss_rate 保留 6 位小数，去掉浮点尾数。
func round6(v float64) float64 {
	return normalizeZero(math.Round(v*1e6) / 1e6)
}

// normalizeZero 把 -0 归一成 0，避免 JSON 里出现 "-0"。
func normalizeZero(v float64) float64 {
	if v == 0 {
		return 0
	}
	return v
}

func float64Ptr(v float64) *float64 { return &v }

func int64Ptr(v int64) *int64 { return &v }
