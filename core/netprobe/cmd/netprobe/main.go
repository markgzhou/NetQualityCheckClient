// netprobe 是 NetQualityCheck 的 Go Sidecar：单目标 ICMP ping（MVP-A）。
//
// 本文件只负责装配：cli → probe → stats → output，并管好退出码、Ctrl+C 与 stderr 单行 JSON。
// 参数语义在 internal/cli，探测内核在 internal/probe，统计在 internal/stats，
// 文本与 NDJSON 渲染分别在 internal/output/text 与 internal/output/ndjson。
//
// 退出码（docs/tech-spec.md 3.1 与 shared/protocol/error-codes.md §3）：
//
//	0  正常结束（含 100% 丢包、含 -t / -n 被 Ctrl+C 结束、含 -h/--help）
//	2  参数非法（PARAM_INVALID / TARGET_INVALID）
//	3  运行环境不满足（ICMP_INIT_FAILED / ICMP_PRIVILEGE_REQUIRED）
//	1  目标无法解析（DNS_RESOLVE_FAILED）或其他未预期错误
package main

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"time"

	"netqualitycheck/netprobe/internal/cli"
	"netqualitycheck/netprobe/internal/output/ndjson"
	"netqualitycheck/netprobe/internal/output/text"
	"netqualitycheck/netprobe/internal/probe"
	"netqualitycheck/netprobe/internal/stats"
)

// 进程级诊断用的错误码（shared/protocol/error-codes.md §2）。
const (
	codeParamInvalid   = cli.CodeParamInvalid
	codeDNSResolve     = "DNS_RESOLVE_FAILED"
	codeICMPInitFailed = "ICMP_INIT_FAILED"
	// codeICMPPrivilegeRequired 对应权限不足：Linux 无 ping socket 权限且无 CAP_NET_RAW、macOS 无 root。
	codeICMPPrivilegeRequired = "ICMP_PRIVILEGE_REQUIRED"
	codeSidecarCrashed = "SIDECAR_CRASHED"
)

func main() {
	os.Exit(run(os.Args[1:], os.Stdout, os.Stderr))
}

// run 是可测的入口：所有输出走传入的 writer，不直接碰 os.Stdout / os.Stderr。
func run(args []string, stdout, stderr io.Writer) int {
	// 1) 参数。帮助不是错误：打印用法后 0 退出。
	cfg, err := cli.Parse(args)
	if err != nil {
		if errors.Is(err, cli.ErrHelp) {
			fmt.Fprintln(stdout, cli.Usage())
			return 0
		}
		var usageErr *cli.UsageError
		if errors.As(err, &usageErr) {
			return fatal(stderr, usageErr.Code, usageErr.Msg, 2)
		}
		return fatal(stderr, codeParamInvalid, err.Error(), 2)
	}

	// 2) 目标解析。
	addr, err := probe.ResolveIPv4(cfg.Target)
	if err != nil {
		return fatal(stderr, codeDNSResolve, err.Error(), 1)
	}

	// 3) ICMP 句柄。
	pinger, err := probe.NewPinger()
	if err != nil {
		code, exit := classifyPingerInitError(err)
		return fatal(stderr, code, err.Error(), exit)
	}
	defer func() { _ = pinger.Close() }()

	// 4) run_id：上层注入优先，否则本地生成 UUID v4。
	runID := cfg.RunID
	if runID == "" {
		id, err := newUUIDv4()
		if err != nil {
			return fatal(stderr, codeSidecarCrashed, "generate run_id: "+err.Error(), 1)
		}
		runID = id
	}

	// 5) Ctrl+C 取消。
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()

	// 6) 渲染器：text 先打首行；ndjson 拿到写句柄。
	useText := cfg.Format == cli.FormatText
	var ndWriter *ndjson.Writer
	if useText {
		text.Header(stdout, cfg.Target, addr, cfg.Size)
	} else {
		ndWriter = ndjson.New(stdout)
	}

	// 7) 探测循环。
	var (
		samples   []stats.Sample
		startedAt time.Time
	)

	for seq := 1; ; seq++ {
		if !cfg.Continuous && seq > cfg.Count {
			break
		}
		if cfg.Continuous && ctx.Err() != nil {
			break
		}

		rep := pinger.Ping(ctx, probe.Request{
			Target:  cfg.Target,
			Addr:    addr,
			Seq:     seq,
			Size:    cfg.Size,
			Timeout: cfg.Timeout,
		})

		if rep.Status == probe.StatusError {
			// Ctrl+C 恰好落在发包途中：按“被中断”收尾（打印统计、退出 0），不算进程失败。
			if ctx.Err() != nil {
				break
			}
			return fatal(stderr, codeSidecarCrashed, errorText(rep.Err), 1)
		}

		if seq == 1 {
			startedAt = rep.At
		}
		samples = append(samples, stats.Sample{OK: rep.Status == probe.StatusOK, RTT: rep.RTT})

		if useText {
			text.Packet(stdout, rep)
		} else if err := ndWriter.Tick(runID, cfg.Target, rep); err != nil {
			return fatal(stderr, codeSidecarCrashed, "write tick: "+err.Error(), 1)
		}

		// 最后一包之后不再等待：-n 4 在 4 个包之间只等 3 次。
		if !cfg.Continuous && seq >= cfg.Count {
			break
		}
		// Ctrl+C 必须能立刻打断等待，因此用 select 而不是 time.Sleep。
		select {
		case <-time.After(cfg.Interval):
		case <-ctx.Done():
		}
	}

	// 8) 汇总。
	sum := stats.Summarize(samples)
	finishedAt := time.Now()

	if useText {
		text.Footer(stdout, cfg.Target, text.Stats{
			Sent:        sum.Sent,
			Recv:        sum.Recv,
			LossPercent: sum.LossPercent,
			Min:         sum.Min,
			Avg:         sum.Avg,
			Max:         sum.Max,
			HasRTT:      sum.HasRTT,
		})
	} else if err := ndWriter.Summary(ndjson.Summary{
		RunID:      runID,
		Target:     cfg.Target,
		StartedAt:  startedAt,
		FinishedAt: finishedAt,
		Min:        sum.Min,
		Avg:        sum.Avg,
		P95:        sum.P95,
		HasRTT:     sum.HasRTT,
		LossRate:   sum.LossRate,
		Sent:       sum.Sent,
		Recv:       sum.Recv,
	}); err != nil {
		return fatal(stderr, codeSidecarCrashed, "write summary: "+err.Error(), 1)
	}

	// 9) 100% 丢包、被 Ctrl+C 中断都算正常结束。
	return 0
}

// stderrPayload 是进程级失败的单行 JSON 摘要；
// 交给 encoding/json 序列化，换行/引号由它转义，不手工拼字符串。
type stderrPayload struct {
	Level   string `json:"level"`
	Code    string `json:"code"`
	Message string `json:"message"`
}

// fatal 写一行 {"level":"fatal","code":"...","message":"..."} 到 stderr 并返回退出码。
//
// 用 json.Encoder 而不是手工拼串：换行/引号由它转义（message 里的 "\n\n用法：..." 会变成
// 单行 JSON 里的 \n），SetEscapeHTML(false) 避免把 <URL|域名|IPv4> 变成 \u003c...。
func fatal(stderr io.Writer, code, message string, exitCode int) int {
	enc := json.NewEncoder(stderr)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(stderrPayload{Level: "fatal", Code: code, Message: message})
	return exitCode
}

// classifyPingerInitError 把 NewPinger 的失败翻成 (错误码, 退出码)。
//
// 判别顺序固定：先判 ErrPrivilegeRequired（权限不足），再判 ErrInitFailed（初始化失败），
// 其余未识别错误一律兜底为 ICMP_INIT_FAILED。两类都走退出码 3。
func classifyPingerInitError(err error) (code string, exitCode int) {
	switch {
	case errors.Is(err, probe.ErrPrivilegeRequired):
		return codeICMPPrivilegeRequired, 3
	case errors.Is(err, probe.ErrInitFailed):
		return codeICMPInitFailed, 3
	default:
		return codeICMPInitFailed, 3
	}
}

// errorText 把可能为 nil 的 error 变成可放进 message 的文本。
func errorText(err error) string {
	if err == nil {
		return "probe: unknown error"
	}
	return err.Error()
}

// newUUIDv4 生成 RFC 4122 UUID v4（8-4-4-4-12，小写十六进制）。
// 只用 crypto/rand，不引第三方依赖。
func newUUIDv4() (string, error) {
	var b [16]byte
	if _, err := rand.Read(b[:]); err != nil {
		return "", err
	}
	b[6] = (b[6] & 0x0f) | 0x40 // version 4
	b[8] = (b[8] & 0x3f) | 0x80 // variant 10xx

	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:16]), nil
}
