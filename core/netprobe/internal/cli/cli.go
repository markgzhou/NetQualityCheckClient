// Package cli 负责 netprobe 的命令行参数解析与校验（MVP-A，单目标 ICMP Ping）。
//
// 本包只做“字符串 → Config”的转换与取值合法性判断：不做 DNS、不碰网络、不做输出渲染。
// 任何不合规输入都返回 *UsageError，Code 只会是 PARAM_INVALID 或 TARGET_INVALID
// （见 shared/protocol/error-codes.md），main 据此返回退出码 2。
//
// 唯一例外是 -h / --help：它不是错误，Parse 返回可判别的 ErrHelp，
// main 打印 Usage() 后以退出码 0 结束（tech-spec 3.1，2026-12-20 定稿）。
package cli

import (
	"errors"
	"fmt"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// 参数字面量常量，避免散落魔法值。
const (
	CodeParamInvalid  = "PARAM_INVALID"
	CodeTargetInvalid = "TARGET_INVALID"

	// FormatText / FormatNDJSON 是 --format 仅有的两个合法值。
	FormatText   = "text"
	FormatNDJSON = "ndjson"

	// ModeICMP 是 MVP 唯一支持的探测模式，其余为后续版本预留值。
	ModeICMP = "icmp"

	defaultCount    = 4
	defaultSize     = 32
	defaultTimeout  = 4000 * time.Millisecond
	defaultInterval = 1000 * time.Millisecond

	minCount    = 1
	maxCount    = 10000
	minSize     = 0
	maxSize     = 65500
	minTimeout  = 100
	maxTimeout  = 60000
	minInterval = 200
	maxInterval = 60000
)

// Config 一次运行的完整参数（默认值见 tech-spec 3.1）。
type Config struct {
	Target     string        // 必填；URL 已提取为 host，IPv4/域名原样
	Count      int           // -n，默认 4，1–10000
	Continuous bool          // -t，与 Count 互斥
	Size       int           // -l，默认 32，0–65500
	Timeout    time.Duration // -w，默认 4000ms，100–60000ms
	Interval   time.Duration // --interval，默认 1000ms，200–60000ms
	Format     string        // "text" | "ndjson"，默认 "text"
	RunID      string        // 可为空（空表示由上游/探测层生成）
}

// ErrHelp 表示用户请求用法帮助；它不是错误，main 打印 cli.Usage() 后以 0 退出。
var ErrHelp = errors.New("cli: help requested")

// UsageError 参数类错误；Code 只能是 "PARAM_INVALID" 或 "TARGET_INVALID"
// （与 shared/protocol/error-codes.md 一致），main 据此返回退出码 2。
type UsageError struct {
	Code string
	Msg  string
}

func (e *UsageError) Error() string {
	if e == nil {
		return "<nil>"
	}
	if e.Msg == "" {
		return e.Code
	}
	return e.Code + ": " + e.Msg
}

func paramErr(format string, a ...any) *UsageError {
	return &UsageError{Code: CodeParamInvalid, Msg: fmt.Sprintf(format, a...)}
}

func targetErr(raw, reason string) *UsageError {
	return &UsageError{Code: CodeTargetInvalid, Msg: fmt.Sprintf("目标 %q 不合法：%s", raw, reason)}
}

// Usage 是 -h / --help 与参数错误时可读的完整用法文本。
func Usage() string {
	return strings.TrimSpace(`
netprobe — 单目标 ICMP 网络质量探测（MVP-A）

用法：
  netprobe <目标> [选项]
  netprobe --target <URL|域名|IPv4> [选项]

目标（单值，二选一写法）：
  --target <v>         目标 URL / 域名 / IPv4；也可直接写裸值（只能有一个）
                       URL 会自动提取主机名（去端口），IPv6 目标当前不支持

选项：
  -n, --count <N>      发包次数，1–10000，默认 4；与 -t 互斥
  -t, --continuous     连续探测直到 Ctrl+C；与 -n 互斥
  -l, --size <N>       echo 载荷字节数，0–65500，默认 32
  -w, --timeout <ms>   单包超时（毫秒），100–60000，默认 4000
      --interval <ms>  相邻两次发包间隔（毫秒），200–60000，默认 1000
      --format <fmt>   输出格式：text | ndjson，默认 text
      --mode <mode>    探测模式：icmp（当前版本仅支持 icmp）
      --run-id <uuid>  运行 ID，由上层注入，可省略
  -h, --help           显示本帮助

退出码：
  0  正常结束（含 100% 丢包、含 -t 被 Ctrl+C 结束）
  2  参数非法（PARAM_INVALID / TARGET_INVALID）
  3  运行环境不满足（ICMP_INIT_FAILED / ICMP_PRIVILEGE_REQUIRED）
  1  目标无法解析（DNS_RESOLVE_FAILED）或其他未预期错误

平台说明：
  Windows 免管理员；Linux 优先免 root 的 ping socket，否则需 root 或 CAP_NET_RAW；macOS 需 root
`)
}

// Parse 解析参数并校验；任何不合规都返回 *UsageError。
// 唯一例外是 -h / --help：返回 ErrHelp（可用 errors.Is 判别），main 据此打印用法并 exit 0。
// 不得返回 nil, nil 之外的模糊结果；成功时必须填好所有默认值。
func Parse(args []string) (Config, error) {
	raw, err := scan(args)
	if err != nil {
		return Config{}, err
	}

	cfg := Config{
		Count:    defaultCount,
		Size:     defaultSize,
		Timeout:  defaultTimeout,
		Interval: defaultInterval,
		Format:   FormatText,
	}

	// 2) 缺目标。
	if len(raw.targets) == 0 {
		return Config{}, paramErr("缺少目标：请用 --target <URL|域名|IPv4> 或裸值指定，且只支持一个目标\n\n%s", Usage())
	}
	// A 档单目标：--target 出现两次，或裸值多于一个，或两者混用。
	if len(raw.targets) > 1 {
		return Config{}, paramErr("只支持单目标（A 档），实际收到 %d 个：%s", len(raw.targets), quoteList(raw.targets))
	}

	// 3) 目标规范化。
	target, err := normalizeTarget(raw.targets[0])
	if err != nil {
		return Config{}, err
	}
	cfg.Target = target

	// 4) 数值型参数（含非数字）。
	if raw.count != nil {
		v, err := parseIntParam("-n", *raw.count, minCount, maxCount)
		if err != nil {
			return Config{}, err
		}
		cfg.Count = v
	}
	if v, err := parseMilliseconds("-w", raw.timeout, minTimeout, maxTimeout); err != nil {
		return Config{}, err
	} else if raw.timeout != nil {
		cfg.Timeout = v
	}
	if raw.size != nil {
		v, err := parseIntParam("-l", *raw.size, minSize, maxSize)
		if err != nil {
			return Config{}, err
		}
		cfg.Size = v
	}
	if v, err := parseMilliseconds("--interval", raw.interval, minInterval, maxInterval); err != nil {
		return Config{}, err
	} else if raw.interval != nil {
		cfg.Interval = v
	}

	// 5) -n 与 -t 互斥。
	cfg.Continuous = raw.continuous
	if raw.continuous && raw.count != nil {
		return Config{}, paramErr("-n 与 -t 互斥：-n %s 指定发包次数，-t 为连续探测，二者只能选一个", *raw.count)
	}

	// 6) --mode：MVP 只接受 icmp（字面量匹配，大小写不支持）。
	if raw.mode != nil && *raw.mode != ModeICMP {
		return Config{}, paramErr("--mode=%s 不被支持：当前版本仅支持 icmp（tcp / udp / trace 为后续版本预留）", *raw.mode)
	}

	// 7) --format：仅 text / ndjson（字面量匹配）。
	if raw.format != nil {
		switch *raw.format {
		case FormatText:
			cfg.Format = FormatText
		case FormatNDJSON:
			cfg.Format = FormatNDJSON
		default:
			return Config{}, paramErr("--format=%s 不被支持：允许值 text | ndjson", *raw.format)
		}
	}

	// --run-id 原样保存，不校验格式（由上层注入）。
	if raw.runID != nil {
		cfg.RunID = *raw.runID
	}

	return cfg, nil
}

// rawArgs 是 tokenize 阶段的产物：值保持原始字符串，所有语义校验推迟到 Parse 主体，
// 以保证“先报先返回”的固定顺序（未知参数 → 缺目标 → 目标格式 → 数值范围 → 互斥 → 模式 → 格式）。
type rawArgs struct {
	targets    []string // --target 的值 + 裸值，按出现顺序
	count      *string
	continuous bool
	size       *string
	timeout    *string
	interval   *string
	format     *string
	mode       *string
	runID      *string
}

func scan(args []string) (*rawArgs, error) {
	r := &rawArgs{}
	for i := 0; i < len(args); i++ {
		arg := args[i]

		switch {
		case arg == "--":
			// 之后全部按裸值处理。
			r.targets = append(r.targets, args[i+1:]...)
			i = len(args)

		case strings.HasPrefix(arg, "--"):
			name, value, hasValue := strings.Cut(arg[2:], "=")
			needValue := func() (string, error) {
				if hasValue {
					return value, nil
				}
				if i+1 >= len(args) {
					return "", paramErr("参数 --%s 缺少取值\n\n%s", name, Usage())
				}
				i++
				return args[i], nil
			}

			switch name {
			case "help":
				if hasValue {
					return nil, paramErr("参数 %s 不接受取值", arg)
				}
				return nil, helpRequested()
			case "target":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.targets = append(r.targets, v)
			case "count":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.count = &v
			case "continuous":
				if hasValue {
					return nil, paramErr("参数 %s 不接受取值", arg)
				}
				r.continuous = true
			case "size":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.size = &v
			case "timeout":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.timeout = &v
			case "interval":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.interval = &v
			case "format":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.format = &v
			case "mode":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.mode = &v
			case "run-id":
				v, err := needValue()
				if err != nil {
					return nil, err
				}
				r.runID = &v
			default:
				return nil, paramErr("未知参数 %q\n\n%s", arg, Usage())
			}

		case len(arg) > 1 && arg[0] == '-':
			short := arg[1]
			rest := arg[2:] // 可能为空、也可能是粘连值（-n4 / -n=4）

			attached := func() (string, error) {
				v := strings.TrimPrefix(rest, "=")
				if v != "" || strings.HasPrefix(rest, "=") {
					return v, nil
				}
				if i+1 >= len(args) {
					return "", paramErr("参数 -%c 缺少取值\n\n%s", short, Usage())
				}
				i++
				return args[i], nil
			}

			switch short {
			case 'h':
				if rest != "" {
					return nil, paramErr("参数 %q 不接受取值", arg)
				}
				return nil, helpRequested()
			case 't':
				if rest != "" {
					return nil, paramErr("参数 %q 不接受取值", arg)
				}
				r.continuous = true
			case 'n':
				v, err := attached()
				if err != nil {
					return nil, err
				}
				r.count = &v
			case 'l':
				v, err := attached()
				if err != nil {
					return nil, err
				}
				r.size = &v
			case 'w':
				v, err := attached()
				if err != nil {
					return nil, err
				}
				r.timeout = &v
			default:
				return nil, paramErr("未知参数 %q\n\n%s", arg, Usage())
			}

		default:
			r.targets = append(r.targets, arg)
		}
	}
	return r, nil
}

// helpRequested 是 -h / --help 的返回哨兵：不是错误，调用方按 ErrHelp 判别后 exit 0。
func helpRequested() error {
	return ErrHelp
}

func quoteList(items []string) string {
	parts := make([]string, len(items))
	for i, s := range items {
		parts[i] = strconv.Quote(s)
	}
	return strings.Join(parts, ", ")
}

// parseIntParam 解析整数并做闭区间校验；非数字与越界都按 PARAM_INVALID 返回，
// 消息统一为“参数=值，允许范围”。
func parseIntParam(name, raw string, min, max int) (int, error) {
	v, err := strconv.Atoi(raw)
	if err != nil {
		return 0, paramErr("%s=%s 不是合法整数，允许范围 %d..%d", name, raw, min, max)
	}
	if v < min || v > max {
		return 0, paramErr("%s=%d，允许范围 %d..%d", name, v, min, max)
	}
	return v, nil
}

// parseMilliseconds 把“毫秒整数”转成 time.Duration（入参为 nil 时返回 0 表示未给出）。
func parseMilliseconds(name string, raw *string, min, max int) (time.Duration, error) {
	if raw == nil {
		return 0, nil
	}
	v, err := parseIntParam(name, *raw, min, max)
	if err != nil {
		return 0, err
	}
	return time.Duration(v) * time.Millisecond, nil
}

// normalizeTarget 把用户输入规范成可直接落进 Config.Target 的主机名/IPv4。
//
// 规则（tech-spec 3.1 / 本卡校验规则 3）：
//   - 形如 scheme://host[:port]/path 的 URL 取 host 并去端口；
//   - 去掉末尾的根点（example.com. → example.com）；
//   - IPv6 字面量（::1、[::1]、带 zone 的）→ TARGET_INVALID；
//   - 空串、含空格或主机名字符集之外的字符 → TARGET_INVALID。
func normalizeTarget(raw string) (string, error) {
	host := raw

	if strings.Contains(host, "://") {
		u, err := url.Parse(host)
		if err != nil {
			return "", targetErr(raw, "URL 无法解析")
		}
		host = u.Hostname()
		if host == "" {
			return "", targetErr(raw, "URL 中缺少主机名")
		}
	}

	if strings.HasPrefix(host, "[") || strings.Contains(host, ":") {
		return "", targetErr(raw, "当前版本不支持 IPv6 目标，请改用域名或 IPv4")
	}

	host = strings.TrimRight(host, ".")
	if host == "" {
		return "", targetErr(raw, "目标为空")
	}

	for _, ch := range host {
		if isHostChar(ch) {
			continue
		}
		if ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' {
			return "", targetErr(raw, "不能包含空白字符")
		}
		return "", targetErr(raw, fmt.Sprintf("包含非法字符 %q", string(ch)))
	}

	return host, nil
}

func isHostChar(ch rune) bool {
	switch {
	case ch >= 'a' && ch <= 'z':
		return true
	case ch >= 'A' && ch <= 'Z':
		return true
	case ch >= '0' && ch <= '9':
		return true
	case ch == '.' || ch == '-':
		return true
	default:
		return false
	}
}
