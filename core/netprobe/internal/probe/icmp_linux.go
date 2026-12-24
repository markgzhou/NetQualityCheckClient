//go:build linux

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

	"golang.org/x/sys/unix"
)

// Linux ICMP 探测实现。语义对齐 icmp_windows.go：NewPinger / Ping / Close 三件套，
// Reply 字段口径与 Windows 版一致。套接字选择顺序（冻结契约，不得变更）：
//  ① SOCK_DGRAM + IPPROTO_ICMP（ping socket，可能免 root）；
//  ② ① 返回 EPERM/EACCES/EPROTONOSUPPORT 时再试 SOCK_RAW + IPPROTO_ICMP（需 root/CAP_NET_RAW）；
//  ③ 两者都无权 → 只 wrap ErrPrivilegeRequired。
//
// 本文件包级类型与函数一律带 linux 前缀，与 icmp_packet.go 中的中性命名 helper
// （如 icmpChecksum）区分开；校验和等平台无关逻辑直接复用共享实现。

const (
	linuxICMPEchoReply   = 0
	linuxICMPEchoRequest = 8
	linuxICMPDestUnreach = 3

	linuxIcmpHeaderLen = 8
	linuxPollSliceMs   = 200
	linuxRecvBufSize   = 65535

	// linuxDefaultTimeout 与 Windows defaultTimeout 口径一致：调用方未给超时（<=0）时兜底 4 s。
	linuxDefaultTimeout = 4 * time.Second
)

// linuxReplyKind 表示解析一条入站报文后的处置。
type linuxReplyKind int

const (
	linuxReplyDrop    linuxReplyKind = iota // 不匹配本请求，丢弃继续等
	linuxReplyOK                            // 匹配本次 echo 请求的应答
	linuxReplyUnreach                       // 目标不可达（ICMP type 3）
)

// linuxPinger 持有一个 ICMP 套接字；mu 保证 Ping 与 Close 互斥（同 Windows 版的 sync.Mutex）。
type linuxPinger struct {
	mu     sync.Mutex
	fd     int
	dgram  bool // true = ping socket(SOCK_DGRAM)；false = raw socket(SOCK_RAW)
	id     uint16
	closed bool
}

// 编译期断言：*linuxPinger 实现 Pinger。
var _ Pinger = (*linuxPinger)(nil)

// NewPinger 按 ① dgram → ② raw 的顺序创建套接字。
func NewPinger() (Pinger, error) {
	// ① ping socket（可能免 root）。
	fd, errDgram := unix.Socket(unix.AF_INET, unix.SOCK_DGRAM, unix.IPPROTO_ICMP)
	if errDgram == nil {
		unix.CloseOnExec(fd)
		// dgram 收包不含 IP 头，TTL 必须经 IP_RECVTTL 控制消息取。
		if serr := unix.SetsockoptInt(fd, unix.IPPROTO_IP, unix.IP_RECVTTL, 1); serr != nil {
			unix.Close(fd)
			return nil, fmt.Errorf("%w: setsockopt IP_RECVTTL: %v", ErrInitFailed, serr)
		}
		return &linuxPinger{fd: fd, dgram: true, id: uint16(unix.Getpid()), closed: false}, nil
	}
	if !linuxPrivilegeErr(errDgram) {
		return nil, fmt.Errorf("%w: SOCK_DGRAM IPPROTO_ICMP: %v", ErrInitFailed, errDgram)
	}

	// ② raw socket（需 root 或 CAP_NET_RAW）。
	fd, errRaw := unix.Socket(unix.AF_INET, unix.SOCK_RAW, unix.IPPROTO_ICMP)
	if errRaw == nil {
		unix.CloseOnExec(fd)
		return &linuxPinger{fd: fd, dgram: false, id: uint16(unix.Getpid()), closed: false}, nil
	}
	if !linuxPrivilegeErr(errRaw) {
		return nil, fmt.Errorf("%w: SOCK_RAW IPPROTO_ICMP: %v", ErrInitFailed, errRaw)
	}

	// ③ 两者都无权：只 wrap ErrPrivilegeRequired，不叠加 wrap ErrInitFailed。
	return nil, fmt.Errorf("%w: GOOS=linux; 需要 root 或 CAP_NET_RAW（或放开 net.ipv4.ping_group_range）; dgram socket: %v; raw socket: %v",
		ErrPrivilegeRequired, errDgram, errRaw)
}

// Ping 发送一个 ICMP echo 请求并等待匹配的应答。
// ctx 已取消时不发系统调用，直接返回 StatusError（与 Windows 版一致）。
func (p *linuxPinger) Ping(ctx context.Context, req Request) Reply {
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
	addr, err := linuxProbeAddr(req)
	if err != nil {
		reply.Status = StatusError
		reply.Err = err
		return reply
	}
	reply.Addr = addr

	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.fd < 0 {
		reply.Status = StatusError
		reply.Err = errors.New("probe: pinger is closed")
		return reply
	}

	// 构造 echo 请求：type=8, code=0, checksum, id, seq, payload（递增字节，与 Windows 一致）。
	msg := make([]byte, linuxIcmpHeaderLen+req.Size)
	msg[0] = linuxICMPEchoRequest
	msg[1] = 0
	binary.BigEndian.PutUint16(msg[4:6], p.id)
	binary.BigEndian.PutUint16(msg[6:8], uint16(req.Seq))
	for i := 0; i < req.Size; i++ {
		msg[linuxIcmpHeaderLen+i] = byte(i)
	}
	if !p.dgram {
		// raw 套接字：内核不改写 ICMP 头，校验和必须自己算（复用 icmp_packet.go 的共享实现）。
		binary.BigEndian.PutUint16(msg[2:4], icmpChecksum(msg))
	}

	dest := net.ParseIP(addr).To4()
	sa := &unix.SockaddrInet4{Port: 0, Addr: [4]byte(dest)}
	if err := unix.Sendto(p.fd, msg, 0, sa); err != nil {
		reply.Status = StatusError
		reply.Err = fmt.Errorf("probe: sendto: %w", err)
		return reply
	}

	timeout := req.Timeout
	if timeout <= 0 {
		timeout = linuxDefaultTimeout
	}
	deadline := start.Add(timeout)

	recvBuf := make([]byte, linuxRecvBufSize)
	oobBuf := make([]byte, 256)

	for {
		if err := ctx.Err(); err != nil {
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: context done: %w", err)
			return reply
		}
		if remaining := time.Until(deadline); remaining <= 0 {
			// 超时：RTT=0、TTL=0、Err=nil，属于正常测量结果。
			reply.Status = StatusTimeout
			return reply
		}

		// 等待切成 ≤200 ms 的小片，每片前先检查 ctx，保证 ctx 取消能提前返回。
		slice := linuxPollSliceMs
		if ms := int(time.Until(deadline) / time.Millisecond); ms < slice {
			slice = ms
		}
		if slice < 1 {
			slice = 1
		}
		fds := []unix.PollFd{{Fd: int32(p.fd), Events: unix.POLLIN}}
		if _, perr := unix.Poll(fds, slice); perr != nil {
			if errors.Is(perr, syscall.EINTR) {
				continue // EINTR 重试，不能当超时
			}
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: poll: %w", perr)
			return reply
		}
		if fds[0].Revents&(unix.POLLIN|unix.POLLERR) == 0 {
			continue
		}

		rn, oobn, _, _, rerr := unix.Recvmsg(p.fd, recvBuf, oobBuf, 0)
		if rerr != nil {
			if errors.Is(rerr, syscall.EINTR) {
				continue
			}
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: recvmsg: %w", rerr)
			return reply
		}

		kind, ttl := p.linuxParseReply(recvBuf[:rn], oobBuf[:oobn], req)
		switch kind {
		case linuxReplyOK:
			reply.Status = StatusOK
			reply.RTT = time.Since(start) // 纳秒精度，不逐样本截成毫秒
			if reply.RTT <= 0 {
				reply.RTT = time.Since(start)
			}
			reply.TTL = ttl
			return reply
		case linuxReplyUnreach:
			// 不可达：RTT=0、TTL=0、Err=nil。
			reply.Status = StatusUnreachable
			return reply
		default:
			// 不匹配（别人的 echo request、TTL 超时、id/seq/载荷不符等）：丢弃继续等。
			continue
		}
	}
}

// Close 释放套接字，可重入；第二次返回 nil、不 panic。
func (p *linuxPinger) Close() error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.fd < 0 {
		p.closed = true
		p.fd = -1
		return nil
	}
	fd := p.fd
	p.fd = -1
	p.closed = true
	if err := unix.Close(fd); err != nil {
		return fmt.Errorf("probe: close: %w", err)
	}
	return nil
}

// linuxParseReply 解析一条入站报文。dgram 收到的是不含 IP 头的 ICMP；raw 收到含 IP 头的整包。
// 过滤规则：type==0、seq 匹配、载荷长度与 pattern 一致；raw 路径额外校验 id。
// 不匹配返回 linuxReplyDrop，调用方继续等待直到超时。
func (p *linuxPinger) linuxParseReply(pkt, oob []byte, req Request) (linuxReplyKind, int) {
	var icmp []byte
	ttl := 0

	if p.dgram {
		icmp = pkt
		ttl = linuxTTLFromCmsg(oob)
	} else {
		if len(pkt) < 20 {
			return linuxReplyDrop, 0
		}
		ihl := int(pkt[0]&0x0f) * 4
		if ihl < 20 || len(pkt) < ihl+linuxIcmpHeaderLen {
			return linuxReplyDrop, 0
		}
		ttl = int(pkt[8]) // IP 头第 8 字节 = TTL
		icmp = pkt[ihl:]
	}

	if len(icmp) < linuxIcmpHeaderLen {
		return linuxReplyDrop, 0
	}
	switch icmp[0] {
	case linuxICMPDestUnreach:
		return linuxReplyUnreach, 0
	case linuxICMPEchoReply:
		// 继续匹配
	default:
		return linuxReplyDrop, 0
	}

	// raw 路径：内核不改写 id，按 id 过滤；dgram 路径内核会改写 id，只按 seq + 载荷过滤。
	if !p.dgram && binary.BigEndian.Uint16(icmp[4:6]) != p.id {
		return linuxReplyDrop, 0
	}
	if binary.BigEndian.Uint16(icmp[6:8]) != uint16(req.Seq) {
		return linuxReplyDrop, 0
	}

	payload := icmp[linuxIcmpHeaderLen:]
	if len(payload) != req.Size {
		return linuxReplyDrop, 0
	}
	for i := 0; i < req.Size; i++ {
		if payload[i] != byte(i) {
			return linuxReplyDrop, 0
		}
	}
	return linuxReplyOK, ttl
}

// linuxTTLFromCmsg 从 dgram 套接字的 recvmsg 控制消息里取 IP_TTL；取不到返回 0（= 未知）。
func linuxTTLFromCmsg(oob []byte) int {
	msgs, err := unix.ParseSocketControlMessage(oob)
	if err != nil {
		return 0
	}
	for _, m := range msgs {
		if m.Header.Level == unix.IPPROTO_IP && m.Header.Type == unix.IP_TTL && len(m.Data) >= 1 {
			return int(m.Data[0])
		}
	}
	return 0
}

// linuxProbeAddr 选出可用作探测目标的 IPv4；Addr 为空时回退到解析 Target。
// 口径与 Windows 版 probeAddr 一致（probeAddr 定义在 windows 文件内，Linux 侧不能复用）。
func linuxProbeAddr(req Request) (string, error) {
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

// linuxPrivilegeErr 判断套接字创建失败是否属于"权限/协议不允许"类（可降级到下一种套接字）。
func linuxPrivilegeErr(err error) bool {
	var errno syscall.Errno
	if !errors.As(err, &errno) {
		return false
	}
	switch errno {
	case unix.EPERM, unix.EACCES, unix.EPROTONOSUPPORT:
		return true
	}
	return false
}
