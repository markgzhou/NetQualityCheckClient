// Package probe 提供单包 ICMP 探测内核。
//
// 本包的职责边界：接收一个已解析（或可解析）的 IPv4 目标、载荷字节数与单包超时，
// 返回一次探测结果 Reply。CLI 参数解析、输出格式、统计与多目标调度均不在本包内。
package probe

import (
	"context"
	"errors"
	"fmt"
	"net"
	"strings"
	"time"
)

// Status 一次单包探测的结果状态。
type Status string

const (
	// StatusOK 收到回显应答（IP_SUCCESS）。
	StatusOK Status = "ok"
	// StatusTimeout 请求超时（IP_REQ_TIMED_OUT），属于正常测量结果而非错误。
	StatusTimeout Status = "timeout"
	// StatusUnreachable 目标网络 / 主机 / 端口不可达。
	StatusUnreachable Status = "unreachable"
	// StatusError 探测无法进行（句柄已关闭、缓冲区不足、上下文取消等），Err 必有值。
	StatusError Status = "error"
)

// maxPayloadSize 是 echo 载荷的最大字节数。
// IcmpSendEcho 的 RequestSize 为 WORD，65500 已在范围内且给 IP/ICMP 头留足余量。
const maxPayloadSize = 65500

// lookupTimeout 限制 ResolveIPv4 中域名解析的最长等待时间。
const lookupTimeout = 5 * time.Second

// Request 一次单包探测请求。
type Request struct {
	Target  string        // 用户原始输入（URL/域名/IPv4），原样回填到 Reply.Target
	Addr    string        // 已解析的 IPv4 点分十进制，如 "8.8.8.8"
	Seq     int           // 从 1 开始
	Size    int           // 载荷字节数 0–65500
	Timeout time.Duration // 单包超时
}

// Reply 一次单包探测结果。
type Reply struct {
	Target string
	Addr   string
	Seq    int
	Status Status
	RTT    time.Duration // 仅 StatusOK 有意义；其余状态必须为 0
	TTL    int           // 0 表示未知
	Size   int
	At     time.Time
	Err    error // 仅 StatusError 非 nil
}

// Pinger 是一个 ICMP 探测句柄：先用 NewPinger 创建，用完必须 Close。
// 单个 Pinger 可被同一 goroutine 顺序调用；Close 之后调用 Ping 返回 StatusError，不会 panic。
type Pinger interface {
	Ping(ctx context.Context, req Request) Reply
	Close() error
}

// ErrInitFailed 表示 ICMP 句柄/系统调用无法初始化（对应错误码 ICMP_INIT_FAILED）。
var ErrInitFailed = errors.New("icmp init failed")

// ErrPrivilegeRequired 表示当前用户没有创建 ICMP 套接字的权限（对应错误码 ICMP_PRIVILEGE_REQUIRED）。
// 平台实现返回它时**只 wrap 本错误，不再 wrap ErrInitFailed**，调用方先判本错误。
var ErrPrivilegeRequired = errors.New("icmp privilege required")

// ResolveIPv4 把域名或 IPv4 字面量解析成点分十进制 IPv4。
// 非法输入或 IPv6 字面量必须返回错误（调用方据此报 TARGET_INVALID）。
func ResolveIPv4(target string) (string, error) {
	host := strings.TrimSpace(target)
	if host == "" {
		return "", errors.New("probe: target is empty")
	}
	// URL 由调用方先剥掉 scheme 与路径；这里出现分隔符或冒号（IPv6 / host:port）一律判非法。
	if strings.Contains(host, ":") {
		return "", fmt.Errorf("probe: %q is not an IPv4 address or domain name", target)
	}
	if strings.ContainsAny(host, " \t\r\n/\\?#@,;\"'<>[]{}|%") {
		return "", fmt.Errorf("probe: %q contains illegal characters", target)
	}
	if ip := net.ParseIP(host); ip != nil {
		v4 := ip.To4()
		if v4 == nil {
			return "", fmt.Errorf("probe: %q is not an IPv4 address", target)
		}
		return v4.String(), nil
	}
	if err := validateHostname(host); err != nil {
		return "", fmt.Errorf("probe: invalid target %q: %w", target, err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), lookupTimeout)
	defer cancel()
	ips, err := net.DefaultResolver.LookupIP(ctx, "ip", host)
	if err != nil {
		return "", fmt.Errorf("probe: resolve %q: %w", target, err)
	}
	for _, ip := range ips {
		if v4 := ip.To4(); v4 != nil {
			return v4.String(), nil
		}
	}
	return "", fmt.Errorf("probe: %q has no IPv4 (A) record", target)
}

// validateHostname 只做字符集与长度校验，不做 DNS 查询。
func validateHostname(host string) error {
	if len(host) > 253 {
		return errors.New("hostname longer than 253 characters")
	}
	labels := strings.Split(host, ".")
	for _, label := range labels {
		if label == "" {
			return errors.New("empty label")
		}
		if len(label) > 63 {
			return errors.New("label longer than 63 characters")
		}
		if strings.HasPrefix(label, "-") || strings.HasSuffix(label, "-") {
			return fmt.Errorf("label %q starts or ends with hyphen", label)
		}
		for _, r := range label {
			isLower := r >= 'a' && r <= 'z'
			isUpper := r >= 'A' && r <= 'Z'
			isDigit := r >= '0' && r <= '9'
			if !isLower && !isUpper && !isDigit && r != '-' {
				return fmt.Errorf("label %q contains illegal character %q", label, r)
			}
		}
	}
	return nil
}
