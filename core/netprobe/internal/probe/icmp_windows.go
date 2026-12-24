//go:build windows

package probe

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"sync"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
)

// iphlpapi 提供 IcmpCreateFile / IcmpSendEcho / IcmpCloseHandle。
// 两个系统 DLL 都用 NewLazySystemDLL 加载：只在 System32 系统目录下查找，避免 DLL 搜索顺序劫持。
var (
	iphlpapi            = windows.NewLazySystemDLL("iphlpapi.dll")
	procIcmpCreateFile  = iphlpapi.NewProc("IcmpCreateFile")
	procIcmpCloseHandle = iphlpapi.NewProc("IcmpCloseHandle")
	procIcmpSendEcho    = iphlpapi.NewProc("IcmpSendEcho")
)

// kernel32 只用于 QueryPerformanceCounter/Frequency：本机 time.Now() 分辨率约 0.5ms，
// 无法为 loopback 这种亚毫秒 RTT 兜底。
var (
	kernel32                    = windows.NewLazySystemDLL("kernel32.dll")
	procQueryPerformanceCounter = kernel32.NewProc("QueryPerformanceCounter")
	procQueryPerformanceFreq    = kernel32.NewProc("QueryPerformanceFrequency")
)

// Iphlpapi 返回的 ICMP 状态码（iphlpapi.h）。
const (
	ipSuccess             uint32 = 0
	ipBufTooSmall         uint32 = 11001
	ipDestNetUnreachable  uint32 = 11002
	ipDestHostUnreachable uint32 = 11003
	ipDestPortUnreachable uint32 = 11004
	ipReqTimedOut         uint32 = 11010
	ipTtlExpiredTransit   uint32 = 11013
)

// defaultTimeout 在调用方未给出（<=0）超时时兜底，与 tech-spec 3.1 的 -w 默认值一致。
const defaultTimeout = 4 * time.Second

// ipOptionInformation 对应 Windows 的 IP_OPTION_INFORMATION。
type ipOptionInformation struct {
	TTL         uint8
	TOS         uint8
	Flags       uint8
	OptionsSize uint8
	OptionsData *byte
}

// icmpEchoReply 对应 Windows 的 ICMP_ECHO_REPLY。
type icmpEchoReply struct {
	Address       uint32
	Status        uint32
	RoundTripTime uint32
	DataSize      uint16
	Reserved      uint16
	Data          *byte
	Options       ipOptionInformation
}

// qpcClock 是一个基于 QueryPerformanceCounter 的高精度秒表。
// 不可用时 available=false，调用方退化到 time.Now()。
type qpcClock struct {
	available bool
	freq      int64
}

// newQPCClock 探测 QPC 是否可用；不可用时返回零值（available=false），不 panic。
func newQPCClock() qpcClock {
	if err := kernel32.Load(); err != nil {
		return qpcClock{}
	}
	if err := procQueryPerformanceCounter.Find(); err != nil {
		return qpcClock{}
	}
	if err := procQueryPerformanceFreq.Find(); err != nil {
		return qpcClock{}
	}
	var freq int64
	if r, _, _ := procQueryPerformanceFreq.Call(uintptr(unsafe.Pointer(&freq))); r == 0 || freq <= 0 {
		return qpcClock{}
	}
	return qpcClock{available: true, freq: freq}
}

// now 读取当前计数值。
func (c qpcClock) now() (int64, bool) {
	if !c.available {
		return 0, false
	}
	var v int64
	if r, _, _ := procQueryPerformanceCounter.Call(uintptr(unsafe.Pointer(&v))); r == 0 {
		return 0, false
	}
	return v, true
}

// duration 把计数值差换算成 time.Duration（避免 tick*1e9 溢出）。
func (c qpcClock) duration(start, end int64) time.Duration {
	if !c.available || c.freq <= 0 || end <= start {
		return 0
	}
	ticks := end - start
	secs := ticks / c.freq
	rem := ticks % c.freq
	return time.Duration(secs)*time.Second + time.Duration(rem*int64(time.Second)/c.freq)
}

// pinger 是 IcmpCreateFile 返回句柄的持有者。
type pinger struct {
	mu     sync.Mutex
	handle windows.Handle
	closed bool
	clock  qpcClock
}

// 编译期断言：*pinger 实现 Pinger。
var _ Pinger = (*pinger)(nil)

// NewPinger 创建探测句柄。失败时返回的错误已 wrap ErrInitFailed（errors.Is 可判定）。
func NewPinger() (Pinger, error) {
	if err := iphlpapi.Load(); err != nil {
		return nil, fmt.Errorf("%w: load iphlpapi.dll: %v", ErrInitFailed, err)
	}
	for _, proc := range []*windows.LazyProc{procIcmpCreateFile, procIcmpSendEcho, procIcmpCloseHandle} {
		if err := proc.Find(); err != nil {
			return nil, fmt.Errorf("%w: find %s in iphlpapi.dll: %v", ErrInitFailed, proc.Name, err)
		}
	}
	h, _, callErr := procIcmpCreateFile.Call()
	if h == 0 || h == uintptr(windows.InvalidHandle) {
		return nil, fmt.Errorf("%w: IcmpCreateFile: %v", ErrInitFailed, errnoText(callErr))
	}
	return &pinger{handle: windows.Handle(h), clock: newQPCClock()}, nil
}

// Ping 发送一个 ICMP echo 请求并返回结果。
// ctx 已取消时不调用系统 API，直接返回 StatusError；单包超时由 IcmpSendEcho 自己负责。
func (p *pinger) Ping(ctx context.Context, req Request) Reply {
	start := time.Now()
	reply := Reply{
		Target: req.Target,
		Addr:   req.Addr,
		Seq:    req.Seq,
		Size:   req.Size,
		At:     start,
	}

	if err := ctx.Err(); err != nil {
		reply.Status = StatusError
		reply.Err = fmt.Errorf("probe: context done before send: %w", err)
		return reply
	}
	if req.Size < 0 || req.Size > maxPayloadSize {
		reply.Status = StatusError
		reply.Err = fmt.Errorf("probe: payload size %d out of range 0-%d", req.Size, maxPayloadSize)
		return reply
	}
	addr, err := probeAddr(req)
	if err != nil {
		reply.Status = StatusError
		reply.Err = err
		return reply
	}
	reply.Addr = addr
	dest := binary.LittleEndian.Uint32(net.ParseIP(addr).To4())

	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.handle == 0 {
		reply.Status = StatusError
		reply.Err = errors.New("probe: pinger is closed")
		return reply
	}

	// 固定 pattern 的载荷（递增字节），便于抓包时识别。
	payload := make([]byte, req.Size)
	for i := range payload {
		payload[i] = byte(i)
	}
	var payloadPtr unsafe.Pointer
	if len(payload) > 0 {
		payloadPtr = unsafe.Pointer(&payload[0])
	}

	// 回复缓冲区 = sizeof(ICMP_ECHO_REPLY) + 载荷 + 8（IP 头余量）；不足会返回 IP_GENERAL_FAILURE。
	replyBuf := make([]byte, int(unsafe.Sizeof(icmpEchoReply{}))+req.Size+8)

	startTicks, ticksOK := p.clock.now()
	n, _, callErr := procIcmpSendEcho.Call(
		uintptr(p.handle),
		uintptr(dest),
		uintptr(payloadPtr),
		uintptr(req.Size),
		0, // RequestOptions = NULL，即默认 TTL
		uintptr(unsafe.Pointer(&replyBuf[0])),
		uintptr(len(replyBuf)),
		uintptr(timeoutMillis(req.Timeout)),
	)
	endTicks, endOK := p.clock.now()

	if n == 0 {
		code := errnoCode(callErr)
		reply.Status = statusForCode(code)
		if reply.Status == StatusOK {
			// 返回 0 个回复且 GetLastError 也为 0：不能当作成功（否则会出现 ok+RTT=0），按异常处理。
			reply.Status = StatusError
		}
		if reply.Status == StatusError {
			reply.Err = fmt.Errorf("probe: IcmpSendEcho failed: %s (status %d)", statusText(code), code)
		}
		return reply
	}

	echo := (*icmpEchoReply)(unsafe.Pointer(&replyBuf[0]))
	reply.Status = statusForCode(echo.Status)
	switch reply.Status {
	case StatusOK:
		// RoundTripTime 单位是毫秒；Windows 对 loopback（以及任何亚毫秒 RTT）报 0，
		// 此时用 QPC 本地计时兜底，保证 StatusOK 的 RTT 有值且不为 0。
		rtt := time.Duration(echo.RoundTripTime) * time.Millisecond
		if rtt <= 0 && ticksOK && endOK {
			rtt = p.clock.duration(startTicks, endTicks)
		}
		if rtt <= 0 {
			rtt = time.Since(start)
		}
		reply.RTT = rtt
		reply.TTL = int(echo.Options.TTL)
	case StatusError:
		reply.Err = fmt.Errorf("probe: unexpected icmp reply status: %s (status %d)", statusText(echo.Status), echo.Status)
	}
	return reply
}

// Close 释放 ICMP 句柄，可重入。
func (p *pinger) Close() error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.handle == 0 {
		p.closed = true
		p.handle = 0
		return nil
	}
	h := p.handle
	p.handle = 0
	p.closed = true
	r, _, callErr := procIcmpCloseHandle.Call(uintptr(h))
	if r == 0 {
		return fmt.Errorf("probe: IcmpCloseHandle: %v", errnoText(callErr))
	}
	return nil
}

// probeAddr 选出可用作探测目标的 IPv4；Addr 为空时回退到解析 Target。
func probeAddr(req Request) (string, error) {
	addr := req.Addr
	if addr == "" {
		resolved, err := ResolveIPv4(req.Target)
		if err != nil {
			return "", fmt.Errorf("probe: no probe address: %w", err)
		}
		addr = resolved
	}
	ip := net.ParseIP(addr)
	if ip == nil || ip.To4() == nil {
		return "", fmt.Errorf("probe: %q is not a valid IPv4 address", addr)
	}
	return ip.To4().String(), nil
}

// statusForCode 把 ICMP 状态码严格映射为 Status（不在表内的码一律 StatusError）。
func statusForCode(code uint32) Status {
	switch code {
	case ipSuccess:
		return StatusOK
	case ipReqTimedOut:
		return StatusTimeout
	case ipDestNetUnreachable, ipDestHostUnreachable, ipDestPortUnreachable:
		return StatusUnreachable
	}
	return StatusError
}

// statusText 给状态码一个人读的名字，便于日志与 error 文本。
func statusText(code uint32) string {
	switch code {
	case ipSuccess:
		return "IP_SUCCESS"
	case ipBufTooSmall:
		return "IP_BUF_TOO_SMALL"
	case ipDestNetUnreachable:
		return "IP_DEST_NET_UNREACHABLE"
	case ipDestHostUnreachable:
		return "IP_DEST_HOST_UNREACHABLE"
	case ipDestPortUnreachable:
		return "IP_DEST_PORT_UNREACHABLE"
	case ipReqTimedOut:
		return "IP_REQ_TIMED_OUT"
	case ipTtlExpiredTransit:
		return "IP_TTL_EXPIRED_TRANSIT"
	}
	return syscall.Errno(code).Error()
}

// timeoutMillis 把 Duration 转成 IcmpSendEcho 需要的毫秒数（DWORD）。
func timeoutMillis(d time.Duration) uint32 {
	if d <= 0 {
		d = defaultTimeout
	}
	ms := d / time.Millisecond
	if ms < 1 {
		ms = 1
	}
	if ms > 0xFFFFFFFF {
		return 0xFFFFFFFF
	}
	return uint32(ms)
}

// errnoCode 从 LazyProc.Call 返回的 error 中取出 Win32 状态码，取不到返回 0。
func errnoCode(err error) uint32 {
	var errno syscall.Errno
	if errors.As(err, &errno) {
		return uint32(errno)
	}
	return 0
}

// errnoText 生成 "IP_REQ_TIMED_OUT (status 11010)" 这类可读文本。
func errnoText(err error) string {
	code := errnoCode(err)
	if code == 0 {
		if err == nil {
			return "unknown error (status 0)"
		}
		return err.Error()
	}
	return fmt.Sprintf("%s (status %d)", statusText(code), code)
}
