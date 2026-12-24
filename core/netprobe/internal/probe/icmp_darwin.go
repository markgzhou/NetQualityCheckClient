//go:build darwin

package probe

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"os"
	"sync"
	"time"

	"golang.org/x/sys/unix"
)

// darwinDefaultTimeout 在调用方未给出（<=0）超时时兜底，与 tech-spec 3.1 的 -w 默认值一致。
const darwinDefaultTimeout = 4 * time.Second

// ICMP 类型码（RFC 792）。
const (
	darwinICMPEchoReply   = 0
	darwinICMPEchoRequest = 8
	darwinICMPDestUnreach = 3
)

// darwinPollSlice 是等待切片的最大时长：每片之前检查 ctx，保证取消能提前返回。
const darwinPollSlice = 200 * time.Millisecond

// pinger 持有一个 macOS 上的 ICMP 套接字：dgram 优先，raw 兜底。
//
// 字段语义：
//   - fd：套接字 fd；-1 表示已关闭。
//   - dgram：true 为 ICMP datagram socket（内核填 id/校验和，收到的报文不含 IP 头）；
//     false 为 raw socket（自己构造 IP 头 + ICMP 报文，收到的报文含 IP 头）。
//   - id：raw 路径下自行填入 ICMP id（取进程号）；dgram 路径由内核填写。
type pinger struct {
	mu     sync.Mutex
	fd     int
	dgram  bool
	id     int
	closed bool
}

// 编译期断言：*pinger 实现 Pinger。
var _ Pinger = (*pinger)(nil)

// NewPinger 创建 macOS 探测句柄。
//
// 套接字选择顺序（卡面冻结契约 §1）：
//
//	① SOCK_DGRAM + IPPROTO_ICMP；
//	② ① 不行时 SOCK_RAW + IPPROTO_ICMP（IP_HDRINCL，自己构造 IP 头）；
//	③ 两者都 EPERM/EACCES → 只 wrap ErrPrivilegeRequired；
//	其它初始化失败 → wrap ErrInitFailed。
func NewPinger() (Pinger, error) {
	fd, dgram, err := darwinOpenSocket()
	if err != nil {
		return nil, err
	}
	unix.CloseOnExec(fd)
	return &pinger{fd: fd, dgram: dgram, id: os.Getpid()}, nil
}

// darwinOpenSocket 按 ① dgram → ② raw 顺序尝试创建套接字。
func darwinOpenSocket() (fd int, dgram bool, err error) {
	// ① ICMP datagram socket。注意：macOS 上即便 dgram 也需要 root（系统自带 ping 即 setuid root）。
	fd1, err1 := unix.Socket(unix.AF_INET, unix.SOCK_DGRAM, unix.IPPROTO_ICMP)
	if err1 == nil {
		if serr := unix.SetsockoptInt(fd1, unix.IPPROTO_IP, unix.IP_RECVTTL, 1); serr != nil {
			_ = unix.Close(fd1)
			return -1, false, fmt.Errorf("%w: setsockopt(IP_RECVTTL): %v", ErrInitFailed, serr)
		}
		return fd1, true, nil
	}
	if !darwinIsPrivilegeErr(err1) {
		return -1, false, fmt.Errorf("%w: socket(SOCK_DGRAM, IPPROTO_ICMP): %v", ErrInitFailed, err1)
	}

	// ② raw ICMP socket 兜底；IP_HDRINCL 表示自己构造 IP 头。
	fd2, err2 := unix.Socket(unix.AF_INET, unix.SOCK_RAW, unix.IPPROTO_ICMP)
	if err2 == nil {
		if serr := unix.SetsockoptInt(fd2, unix.IPPROTO_IP, unix.IP_HDRINCL, 1); serr != nil {
			_ = unix.Close(fd2)
			return -1, false, fmt.Errorf("%w: setsockopt(IP_HDRINCL): %v", ErrInitFailed, serr)
		}
		return fd2, false, nil
	}
	if !darwinIsPrivilegeErr(err2) {
		return -1, false, fmt.Errorf("%w: socket(SOCK_RAW, IPPROTO_ICMP): %v", ErrInitFailed, err2)
	}

	// ③ 两次都因权限失败：只 wrap ErrPrivilegeRequired，不得再 wrap ErrInitFailed；
	// message 原样包含 root 提示，并附 GOOS=darwin 与两次调用各自的 errno。
	return -1, false, fmt.Errorf("%w: 需要 root（macOS 上 ICMP 需要以 root 运行，例如 sudo）[GOOS=darwin] dgram=%v, raw=%v",
		ErrPrivilegeRequired, err1, err2)
}

// darwinIsPrivilegeErr 判断 err 是否为权限类错误（EPERM / EACCES）。
func darwinIsPrivilegeErr(err error) bool {
	var errno unix.Errno
	if errors.As(err, &errno) {
		return errno == unix.EPERM || errno == unix.EACCES
	}
	return false
}

// Ping 发送一个 ICMP echo 请求并等待匹配的回包。
//
// ctx 已取消时不发系统调用，直接 StatusError；等待被切成 ≤200ms 小片，
// 每片之前检查 ctx.Err()，保证取消可提前返回。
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
	addr, err := darwinProbeAddr(req)
	if err != nil {
		reply.Status = StatusError
		reply.Err = err
		return reply
	}
	reply.Addr = addr
	dst := net.ParseIP(addr).To4()

	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.fd < 0 {
		reply.Status = StatusError
		reply.Err = errors.New("probe: pinger is closed")
		return reply
	}

	icmp := darwinBuildEchoRequest(p.id, req.Seq, req.Size, p.dgram)
	pkt := icmp
	if !p.dgram {
		src, serr := darwinLocalIPv4(dst)
		if serr != nil {
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: resolve local source address: %w", serr)
			return reply
		}
		pkt = darwinBuildRawPacket(src, dst, icmp)
	}

	sa := &unix.SockaddrInet4{Port: 0, Addr: [4]byte{dst[0], dst[1], dst[2], dst[3]}}
	if err := unix.Sendto(p.fd, pkt, 0, sa); err != nil {
		reply.Status = StatusError
		reply.Err = fmt.Errorf("probe: sendto: %w", err)
		return reply
	}

	timeout := req.Timeout
	if timeout <= 0 {
		timeout = darwinDefaultTimeout
	}
	deadline := start.Add(timeout)

	for {
		if err := ctx.Err(); err != nil {
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: context done while waiting: %w", err)
			return reply
		}
		remaining := time.Until(deadline)
		if remaining <= 0 {
			reply.Status = StatusTimeout
			return reply
		}
		wait := remaining
		if wait > darwinPollSlice {
			wait = darwinPollSlice
		}
		fds := []unix.PollFd{{Fd: int32(p.fd), Events: unix.POLLIN}}
		n, perr := unix.Poll(fds, int(wait.Milliseconds()))
		if perr == unix.EINTR {
			continue
		}
		if perr != nil {
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: poll: %w", perr)
			return reply
		}
		if n == 0 {
			continue
		}

		buf := make([]byte, 1500)
		oob := make([]byte, unix.CmsgSpace(16))
		rn, oobn, _, _, rerr := unix.Recvmsg(p.fd, buf, oob, 0)
		if rerr == unix.EINTR {
			continue
		}
		if rerr != nil {
			reply.Status = StatusError
			reply.Err = fmt.Errorf("probe: recvmsg: %w", rerr)
			return reply
		}
		if rn <= 0 {
			continue
		}

		ttl, msg, ok := darwinExtractICMP(buf[:rn], oob[:oobn], p.dgram)
		if !ok {
			continue // 头部不可解析：丢弃并继续等待
		}

		switch msg[0] {
		case darwinICMPEchoReply:
			if !darwinReplyMatches(msg, req.Seq, req.Size) {
				continue // seq 或载荷不符：丢弃，继续等待
			}
			reply.RTT = time.Since(start)
			if reply.RTT <= 0 {
				reply.RTT = time.Since(start)
			}
			reply.TTL = ttl
			reply.Status = StatusOK
			return reply
		case darwinICMPDestUnreach:
			// raw 路径必须支持 type 3；dgram 未订阅 IP_RECVERR，错误报文通常走错误队列，
			// 见回报「疑虑与默认处理」。
			reply.Status = StatusUnreachable
			reply.TTL = 0
			return reply
		default:
			// 含自己发出的 echo request（type 8）与他人 ICMP：丢弃并继续等待。
			continue
		}
	}
}

// Close 释放 ICMP 套接字，可重入；Close 之后 Ping 返回 StatusError。
func (p *pinger) Close() error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.fd < 0 {
		p.closed = true
		return nil
	}
	fd := p.fd
	p.fd = -1
	p.closed = true
	if err := unix.Close(fd); err != nil {
		return fmt.Errorf("probe: close icmp socket: %w", err)
	}
	return nil
}

// darwinProbeAddr 选出可用作探测目标的 IPv4；Addr 为空时回退解析 Target。
func darwinProbeAddr(req Request) (string, error) {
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

// darwinBuildEchoRequest 构造 ICMP echo request 报文。
//
// dgram=true：内核填 ICMP id 与校验和，应用只填 seq 与载荷；
// dgram=false（raw）：自行填 id（进程号）、计算校验和。
func darwinBuildEchoRequest(id, seq, size int, dgram bool) []byte {
	pkt := make([]byte, 8+size)
	pkt[0] = darwinICMPEchoRequest
	pkt[1] = 0
	binary.BigEndian.PutUint16(pkt[6:8], uint16(seq))
	for i := 0; i < size; i++ {
		pkt[8+i] = byte(i)
	}
	if !dgram {
		binary.BigEndian.PutUint16(pkt[4:6], uint16(id))
		binary.BigEndian.PutUint16(pkt[2:4], icmpChecksum(pkt))
	}
	return pkt
}

// darwinBuildRawPacket 在 ICMP 报文前拼上自己构造的 IPv4 头部（IP_HDRINCL）。
func darwinBuildRawPacket(src, dst net.IP, icmp []byte) []byte {
	total := 20 + len(icmp)
	hdr := make([]byte, 20)
	hdr[0] = 0x45 // version=4, IHL=5
	hdr[1] = 0    // TOS
	binary.BigEndian.PutUint16(hdr[2:4], uint16(total))
	binary.BigEndian.PutUint16(hdr[4:6], uint16(os.Getpid())) // IP 标识
	hdr[6] = 0
	hdr[7] = 0 // 标志 + 片偏移
	hdr[8] = 64
	hdr[9] = unix.IPPROTO_ICMP
	copy(hdr[12:16], src.To4())
	copy(hdr[16:20], dst.To4())
	binary.BigEndian.PutUint16(hdr[10:12], icmpChecksum(hdr))
	return append(hdr, icmp...)
}

// darwinLocalIPv4 通过一次不发包的 UDP Dial 取本机出接口 IPv4，供 raw 头部填写源地址。
func darwinLocalIPv4(dst net.IP) (net.IP, error) {
	conn, err := net.Dial("udp", net.JoinHostPort(dst.String(), "0"))
	if err != nil {
		return nil, err
	}
	defer conn.Close()
	local, ok := conn.LocalAddr().(*net.UDPAddr)
	if !ok {
		return nil, errors.New("probe: local addr is not UDP")
	}
	v4 := local.IP.To4()
	if v4 == nil {
		return nil, errors.New("probe: local addr is not IPv4")
	}
	return v4, nil
}

// darwinExtractICMP 从收包缓冲中拆出 ICMP 报文与 TTL。
//
// dgram：报文不含 IP 头，TTL 取自 IP_RECVTTL 控制消息；
// raw：报文含 IP 头，TTL 由 parseIPv4HeaderTTL 解析。
func darwinExtractICMP(data, oob []byte, dgram bool) (ttl int, msg []byte, ok bool) {
	if dgram {
		if len(data) < 8 {
			return 0, nil, false
		}
		return darwinTTLFromControl(oob), data, true
	}
	v4TTL, payload, parsed := parseIPv4HeaderTTL(data)
	if !parsed {
		return 0, nil, false
	}
	if len(payload) < 8 {
		return 0, nil, false
	}
	return v4TTL, payload, true
}

// darwinTTLFromControl 从 recvmsg 控制消息里取 IP_TTL；取不到返回 0（禁止臆造）。
func darwinTTLFromControl(oob []byte) int {
	msgs, err := unix.ParseSocketControlMessage(oob)
	if err != nil {
		return 0
	}
	for _, m := range msgs {
		if m.Header.Level != unix.IPPROTO_IP || m.Header.Type != unix.IP_TTL {
			continue
		}
		switch len(m.Data) {
		case 4: // 控制消息以原生字节序传 int（4 字节）。
			return int(int32(binary.LittleEndian.Uint32(m.Data)))
		case 1:
			return int(m.Data[0])
		}
	}
	return 0
}

// darwinReplyMatches 校验回包 seq 与载荷 pattern（byte(i) 递增）。
func darwinReplyMatches(msg []byte, seq, size int) bool {
	if len(msg) < 8 {
		return false
	}
	if int(binary.BigEndian.Uint16(msg[6:8])) != seq {
		return false
	}
	payload := msg[8:]
	if len(payload) != size {
		return false
	}
	for i, b := range payload {
		if b != byte(i) {
			return false
		}
	}
	return true
}
