package cli

import (
	"errors"
	"reflect"
	"strings"
	"testing"
	"time"
)

// defaults 返回一组“只给目标、其余取默认值”的期望 Config，减少表驱动用例的重复。
func defaults(target string) Config {
	return Config{
		Target:   target,
		Count:    4,
		Size:     32,
		Timeout:  4000 * time.Millisecond,
		Interval: 1000 * time.Millisecond,
		Format:   FormatText,
	}
}

func TestParse(t *testing.T) {
	ms := func(v int) time.Duration { return time.Duration(v) * time.Millisecond }

	tests := []struct {
		name   string
		args   []string
		want   *Config  // 非 nil：期望成功且完整等于该 Config
		code   string   // want == nil 时：期望的 UsageError.Code
		msgHas []string // want == nil 时：Msg 必须包含的子串
		isHelp bool     // true：期望 errors.Is(err, ErrHelp)，且不得是 *UsageError；msgHas 此时对 Usage() 断言
	}{
		// ---------- 验收 2：只给裸值 → 全部默认值 ----------
		{
			name: "裸值只给目标时全部取默认值",
			args: []string{"example.com"},
			want: ptr(defaults("example.com")),
		},
		{
			name: "短写 -n -w -l 落到字段",
			args: []string{"-n", "10", "-w", "1000", "-l", "1024", "example.com"},
			want: &Config{Target: "example.com", Count: 10, Size: 1024, Timeout: ms(1000), Interval: ms(1000), Format: FormatText},
		},
		{
			name: "粘连短写 -n7 -l64 -w1500",
			args: []string{"-n7", "-l64", "-w1500", "example.com"},
			want: &Config{Target: "example.com", Count: 7, Size: 64, Timeout: ms(1500), Interval: ms(1000), Format: FormatText},
		},
		{
			name: "长参等号写法全量",
			args: []string{"--count=9", "--size=1400", "--timeout=2000", "--interval=250", "--format=ndjson", "--mode=icmp", "--run-id=abc-123", "--target=8.8.8.8"},
			want: &Config{Target: "8.8.8.8", Count: 9, Size: 1400, Timeout: ms(2000), Interval: ms(250), Format: FormatNDJSON, RunID: "abc-123"},
		},
		{
			name: "长参空格写法",
			args: []string{"--target", "8.8.8.8", "--count", "5", "--size", "56", "--timeout", "3000", "--interval", "500", "--format", "text", "--run-id", "r-1"},
			want: &Config{Target: "8.8.8.8", Count: 5, Size: 56, Timeout: ms(3000), Interval: ms(500), Format: FormatText, RunID: "r-1"},
		},
		{
			name: "-t 短写",
			args: []string{"-t", "example.com"},
			want: &Config{Target: "example.com", Count: 4, Size: 32, Timeout: ms(4000), Interval: ms(1000), Format: FormatText, Continuous: true},
		},
		{
			name: "--continuous 长写",
			args: []string{"example.com", "--continuous"},
			want: &Config{Target: "example.com", Count: 4, Size: 32, Timeout: ms(4000), Interval: ms(1000), Format: FormatText, Continuous: true},
		},
		// ---------- 验收 7：URL → host，去端口 ----------
		{
			name: "https URL 取 host",
			args: []string{"https://example.com/a"},
			want: ptr(defaults("example.com")),
		},
		{
			name: "http URL 取 host 并去端口",
			args: []string{"--target", "http://h.example:8080/x"},
			want: ptr(defaults("h.example")),
		},
		{
			name: "URL 主机名末尾点被去掉",
			args: []string{"http://example.com./x"},
			want: ptr(defaults("example.com")),
		},
		{
			name: "裸值末尾点被去掉",
			args: []string{"example.com."},
			want: ptr(defaults("example.com")),
		},
		{
			name: "-- 之后按裸值处理",
			args: []string{"--", "example.com"},
			want: ptr(defaults("example.com")),
		},
		// ---------- 边界闭区间（含端点应通过） ----------
		{
			name: "各参数下界可接受",
			args: []string{"-n", "1", "-l", "0", "-w", "100", "--interval", "200", "a.com"},
			want: &Config{Target: "a.com", Count: 1, Size: 0, Timeout: ms(100), Interval: ms(200), Format: FormatText},
		},
		{
			name: "各参数上界可接受",
			args: []string{"-n", "10000", "-l", "65500", "-w", "60000", "--interval", "60000", "a.com"},
			want: &Config{Target: "a.com", Count: 10000, Size: 65500, Timeout: ms(60000), Interval: ms(60000), Format: FormatText},
		},
		{
			name: "--run-id= 空值允许（表示由上游生成）",
			args: []string{"--target", "a.com", "--run-id="},
			want: ptr(defaults("a.com")),
		},

		// ---------- 验收 1：空参数 ----------
		{
			name:   "空参数",
			args:   nil,
			code:   CodeParamInvalid,
			msgHas: []string{"缺少目标"},
		},
		{
			name:   "只有选项没有目标",
			args:   []string{"-n", "4", "--format", "ndjson"},
			code:   CodeParamInvalid,
			msgHas: []string{"缺少目标"},
		},
		// ---------- 验收 4：越界 ----------
		{name: "-n 0 越界", args: []string{"-n", "0", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-n=0", "1..10000"}},
		{name: "-n 10001 越界", args: []string{"-n", "10001", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-n=10001", "1..10000"}},
		{name: "-l -1 越界", args: []string{"-l", "-1", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-l=-1", "0..65500"}},
		{name: "-l 65501 越界", args: []string{"-l", "65501", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-l=65501", "0..65500"}},
		{name: "-w 99 越界", args: []string{"-w", "99", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-w=99", "100..60000"}},
		{name: "-w 60001 越界", args: []string{"-w", "60001", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-w=60001", "100..60000"}},
		{name: "--interval 199 越界", args: []string{"--interval", "199", "a.com"}, code: CodeParamInvalid, msgHas: []string{"--interval=199", "200..60000"}},
		{name: "--interval 60001 越界", args: []string{"--interval", "60001", "a.com"}, code: CodeParamInvalid, msgHas: []string{"--interval=60001", "200..60000"}},
		// ---------- 验收 8 前段：非数字 ----------
		{name: "-n abc 非数字", args: []string{"-n", "abc", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-n=abc", "不是合法整数"}},
		{name: "-w 4s 非数字", args: []string{"-w", "4s", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-w=4s", "不是合法整数"}},
		// ---------- 验收 5：-n 与 -t 互斥 ----------
		{name: "-n 3 -t 互斥", args: []string{"-n", "3", "-t", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-n 与 -t 互斥"}},
		{name: "--count 3 --continuous 互斥", args: []string{"--count", "3", "a.com", "--continuous"}, code: CodeParamInvalid, msgHas: []string{"-n 与 -t 互斥"}},
		// ---------- 验收 6：多目标 ----------
		{name: "--target 出现两次", args: []string{"--target", "a.com", "--target", "b.com"}, code: CodeParamInvalid, msgHas: []string{"只支持单目标"}},
		{name: "两个裸值", args: []string{"a.com", "b.com"}, code: CodeParamInvalid, msgHas: []string{"只支持单目标"}},
		{name: "--target 加裸值", args: []string{"--target", "a.com", "b.com"}, code: CodeParamInvalid, msgHas: []string{"只支持单目标"}},
		// ---------- 验收 8：IPv6 与空目标 ----------
		{name: "--target ::1 是 IPv6", args: []string{"--target", "::1"}, code: CodeTargetInvalid, msgHas: []string{"IPv6"}},
		{name: "--target [::1] 是 IPv6", args: []string{"--target", "[::1]"}, code: CodeTargetInvalid, msgHas: []string{"IPv6"}},
		{name: "--target 空串", args: []string{"--target", ""}, code: CodeTargetInvalid, msgHas: []string{"目标为空"}},
		{name: "带 zone 的 IPv6", args: []string{"--target", "fe80::1%eth0"}, code: CodeTargetInvalid, msgHas: []string{"IPv6"}},
		{name: "URL 里的 bracket IPv6", args: []string{"--target", "http://[::1]:80/x"}, code: CodeTargetInvalid, msgHas: []string{"IPv6"}},
		{name: "目标含空格", args: []string{"--target", "a b.com"}, code: CodeTargetInvalid, msgHas: []string{"空白字符"}},
		{name: "目标含路径分隔符", args: []string{"example.com/a"}, code: CodeTargetInvalid, msgHas: []string{"非法字符"}},
		{name: "URL 缺主机名", args: []string{"--target", "http:///x"}, code: CodeTargetInvalid, msgHas: []string{"缺少主机名"}},
		// ---------- 验收 9：mode / format / 未知参数 ----------
		{name: "--mode tcp 不支持", args: []string{"--mode", "tcp", "a.com"}, code: CodeParamInvalid, msgHas: []string{"仅支持 icmp"}},
		{name: "--mode udp 不支持", args: []string{"--mode", "udp", "a.com"}, code: CodeParamInvalid, msgHas: []string{"仅支持 icmp"}},
		{name: "--mode trace 不支持", args: []string{"--mode=trace", "a.com"}, code: CodeParamInvalid, msgHas: []string{"仅支持 icmp"}},
		{name: "--format json 不支持", args: []string{"--format", "json", "a.com"}, code: CodeParamInvalid, msgHas: []string{"text | ndjson"}},
		{name: "--format 大小写不支持", args: []string{"--format", "NDJSON", "a.com"}, code: CodeParamInvalid, msgHas: []string{"text | ndjson"}},
		{name: "--mode 大小写不支持", args: []string{"--mode", "ICMP", "a.com"}, code: CodeParamInvalid, msgHas: []string{"仅支持 icmp"}},
		{name: "-i 不是受支持的短参", args: []string{"-i", "500", "a.com"}, code: CodeParamInvalid, msgHas: []string{"未知参数", "-i"}},
		{name: "--unknown 未知参数", args: []string{"--unknown", "1", "a.com"}, code: CodeParamInvalid, msgHas: []string{"未知参数", "--unknown"}},
		{name: "-x 未知短参", args: []string{"-x", "a.com"}, code: CodeParamInvalid, msgHas: []string{"未知参数", "-x"}},
		{name: "缺参数值时", args: []string{"a.com", "-n"}, code: CodeParamInvalid, msgHas: []string{"缺少取值"}},
		{name: "长参缺取值", args: []string{"--target"}, code: CodeParamInvalid, msgHas: []string{"缺少取值"}},
		{name: "布尔长参不接受取值", args: []string{"--continuous=1", "a.com"}, code: CodeParamInvalid, msgHas: []string{"不接受取值"}},

		// ---------- -h / --help：返回 ErrHelp，不是 UsageError ----------
		{name: "-h 返回 ErrHelp", args: []string{"-h"}, isHelp: true, msgHas: []string{"用法", "--target", "--interval", "--run-id"}},
		{name: "--help 返回 ErrHelp", args: []string{"--help"}, isHelp: true, msgHas: []string{"用法", "--format"}},

		// ---------- 校验顺序（先报先返回） ----------
		{name: "未知参数先于越界报出", args: []string{"-n", "0", "--bogus"}, code: CodeParamInvalid, msgHas: []string{"未知参数"}},
		{name: "目标格式先于数值范围报出", args: []string{"--target", "::1", "-n", "0"}, code: CodeTargetInvalid, msgHas: []string{"IPv6"}},
		{name: "数值范围先于互斥报出", args: []string{"-n", "0", "-t", "a.com"}, code: CodeParamInvalid, msgHas: []string{"-n=0"}},
	}

	for _, tt := range tests {
		tt := tt
		t.Run(tt.name, func(t *testing.T) {
			got, err := Parse(tt.args)

			if tt.want != nil {
				if err != nil {
					t.Fatalf("Parse(%q) 返回错误 %v，期望成功", tt.args, err)
				}
				if !reflect.DeepEqual(got, *tt.want) {
					t.Fatalf("Parse(%q)\n got = %+v\nwant = %+v", tt.args, got, *tt.want)
				}
				return
			}

			if err == nil {
				t.Fatalf("Parse(%q) 期望失败，实际成功：%+v", tt.args, got)
			}

			if tt.isHelp {
				if !errors.Is(err, ErrHelp) {
					t.Fatalf("Parse(%q) 的错误 = %v（%T），期望 errors.Is(err, cli.ErrHelp)", tt.args, err, err)
				}
				var helpErr *UsageError
				if errors.As(err, &helpErr) {
					t.Fatalf("Parse(%q) 返回了 *UsageError（Code=%q），-h 不得与参数错误混用", tt.args, helpErr.Code)
				}
				if got != (Config{}) {
					t.Fatalf("Parse(%q) 请求帮助时应返回零值 Config，实际 %+v", tt.args, got)
				}
				usage := Usage()
				for _, want := range tt.msgHas {
					if !strings.Contains(usage, want) {
						t.Fatalf("Usage() 缺少子串 %q", want)
					}
				}
				return
			}

			var ue *UsageError
			if !errors.As(err, &ue) {
				t.Fatalf("Parse(%q) 的错误类型 = %T，期望 *cli.UsageError", tt.args, err)
			}
			if ue.Code != tt.code {
				t.Fatalf("Parse(%q) Code = %q，期望 %q（Msg=%q）", tt.args, ue.Code, tt.code, ue.Msg)
			}
			if ue.Code != CodeParamInvalid && ue.Code != CodeTargetInvalid {
				t.Fatalf("Code = %q 不在冻结集合 {PARAM_INVALID, TARGET_INVALID} 内", ue.Code)
			}
			if !strings.Contains(ue.Msg, ue.Code) {
				// Error() 输出为 "CODE: Msg"，main 打印 err.Error() 时必须能带上错误码。
				if !strings.Contains(err.Error(), ue.Code) {
					t.Fatalf("err.Error() = %q 未包含错误码 %q", err.Error(), ue.Code)
				}
			}
			for _, want := range tt.msgHas {
				if !strings.Contains(ue.Msg, want) {
					t.Fatalf("Parse(%q) Msg = %q，缺少子串 %q", tt.args, ue.Msg, want)
				}
			}
		})
	}
}

// TestParseEmptyNeverPanics 单独兜一层：空参数与仅空串都不得 panic。
func TestParseEmptyNeverPanics(t *testing.T) {
	for _, args := range [][]string{nil, {}, {""}} {
		func() {
			defer func() {
				if p := recover(); p != nil {
					t.Fatalf("Parse(%q) panic: %v", args, p)
				}
			}()
			if _, err := Parse(args); err == nil {
				t.Fatalf("Parse(%q) 期望失败，实际成功", args)
			}
		}()
	}
}

// TestUsageListsAllFlags 保证 -h 打印的用法覆盖全部支持的参数（防止文档与实现漂移）。
func TestUsageListsAllFlags(t *testing.T) {
	usage := Usage()
	for _, flag := range []string{
		"--target", "-n", "--count", "-t", "--continuous",
		"-l", "--size", "-w", "--timeout", "--interval",
		"--format", "--mode", "--run-id", "-h", "--help",
	} {
		if !strings.Contains(usage, flag) {
			t.Errorf("Usage() 缺少参数 %s", flag)
		}
	}
}

// TestParseAttachedAndSeparatedEquivalence 同一取值用不同写法必须等价。
func TestParseAttachedAndSeparatedEquivalence(t *testing.T) {
	groups := [][][]string{
		{{"-n", "8", "a.com"}, {"-n8", "a.com"}, {"--count", "8", "a.com"}, {"--count=8", "a.com"}},
		{{"-l", "64", "a.com"}, {"-l64", "a.com"}, {"--size", "64", "a.com"}, {"--size=64", "a.com"}},
		{{"-w", "1500", "a.com"}, {"-w1500", "a.com"}, {"--timeout", "1500", "a.com"}, {"--timeout=1500", "a.com"}},
		{{"--interval", "600", "a.com"}, {"--interval=600", "a.com"}},
		{{"--target", "a.com"}, {"--target=a.com"}, {"a.com"}},
	}
	for _, group := range groups {
		var first Config
		for i, args := range group {
			cfg, err := Parse(args)
			if err != nil {
				t.Fatalf("Parse(%q) 返回错误：%v", args, err)
			}
			if i == 0 {
				first = cfg
				continue
			}
			if cfg != first {
				t.Fatalf("Parse(%q) = %+v，与 %q 的 %+v 不等价", args, cfg, group[0], first)
			}
		}
	}
}

func ptr(c Config) *Config { return &c }
