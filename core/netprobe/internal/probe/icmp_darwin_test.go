//go:build darwin

package probe

// 本测试文件仅在 macOS（GOOS=darwin）上编译与执行；本机 Windows 不会运行到它。
// 用例只覆盖不依赖真实收发的纯逻辑：报文布局、回包匹配、头部解析、错误判定。
// 真实发包、TTL 来源、root 权限判定需日后在 Mac 上补跑（见回报「未验证项」）。

import (
	"errors"
	"testing"

	"golang.org/x/sys/unix"
)

// TestDarwinBuildEchoRequestRawLayout：raw 模式报文头部字段与载荷 pattern 正确，
// 且回填校验和后整包重算校验和为 0。
func TestDarwinBuildEchoRequestRawLayout(t *testing.T) {
	const size = 16
	pkt := darwinBuildEchoRequest(0x1234, 7, size, false)
	if len(pkt) != 8+size {
		t.Fatalf("长度 = %d，期望 %d", len(pkt), 8+size)
	}
	if pkt[0] != darwinICMPEchoRequest || pkt[1] != 0 {
		t.Errorf("type/code = %d/%d，期望 8/0", pkt[0], pkt[1])
	}
	if got := uint16(0x1234); pkt[4] != byte(got>>8) || pkt[5] != byte(got) {
		t.Error("id 字段未按大端填入")
	}
	if got := uint16(7); pkt[6] != byte(got>>8) || pkt[7] != byte(got) {
		t.Error("seq 字段未按大端填入")
	}
	for i := 0; i < size; i++ {
		if pkt[8+i] != byte(i) {
			t.Errorf("payload[%d] = %d，期望 %d", i, pkt[8+i], byte(i))
		}
	}
	// 校验和自洽：把报文校验和字段清零重算应得到 pkt[2:4] 的值。
	saved := uint16(pkt[2])<<8 | uint16(pkt[3])
	pkt[2], pkt[3] = 0, 0
	if sum := icmpChecksum(pkt); sum != saved {
		t.Errorf("校验和 = 0x%04X，期望 0x%04X", sum, saved)
	}
}

// TestDarwinBuildEchoRequestDgramLeavesKernelFields：dgram 模式 id 与校验和留 0，
// 由内核填写；seq 与载荷仍由应用填好。
func TestDarwinBuildEchoRequestDgramLeavesKernelFields(t *testing.T) {
	pkt := darwinBuildEchoRequest(0x1234, 3, 4, true)
	if pkt[2] != 0 || pkt[3] != 0 || pkt[4] != 0 || pkt[5] != 0 {
		t.Error("dgram 模式校验和/id 应留 0 交给内核")
	}
	if got := uint16(3); pkt[6] != byte(got>>8) || pkt[7] != byte(got) {
		t.Error("seq 字段未按大端填入")
	}
}

// TestDarwinReplyMatches 表驱动：seq / 长度 / 载荷 pattern 任一不符即不匹配。
func TestDarwinReplyMatches(t *testing.T) {
	const size = 4
	good := []byte{0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x02, 0x03}

	cases := []struct {
		name string
		msg  []byte
		seq  int
		size int
		want bool
	}{
		{"匹配", good, 1, size, true},
		{"seq 不符", good, 2, size, false},
		{"长度不符", good, 1, size + 1, false},
		{"载荷被改", []byte{0, 0, 0, 0, 0, 0, 0, 1, 0, 0x01, 0x02, 0x03}, 1, size, false},
		{"过短", good[:7], 1, size, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := darwinReplyMatches(c.msg, c.seq, c.size); got != c.want {
				t.Errorf("darwinReplyMatches = %v，期望 %v", got, c.want)
			}
		})
	}
}

// TestDarwinExtractICMPRaw：raw 收包含 IP 头，应拆出 ICMP 报文与 TTL。
func TestDarwinExtractICMPRaw(t *testing.T) {
	ipHdr := make([]byte, 20)
	ipHdr[0] = 0x45
	ipHdr[8] = 64
	icmp := []byte{darwinICMPEchoReply, 0, 0, 0, 0, 0, 0, 1}
	data := append(ipHdr, icmp...)

	ttl, msg, ok := darwinExtractICMP(data, nil, false)
	if !ok {
		t.Fatal("raw 报文应解析成功")
	}
	if ttl != 64 {
		t.Errorf("TTL = %d，期望 64", ttl)
	}
	if len(msg) != len(icmp) {
		t.Fatalf("ICMP 长度 = %d，期望 %d", len(msg), len(icmp))
	}
	if msg[0] != darwinICMPEchoReply {
		t.Errorf("ICMP type = %d，期望 %d", msg[0], darwinICMPEchoReply)
	}
}

// TestDarwinIsPrivilegeErr：EPERM / EACCES 判为权限错误，其它 errno 不是。
func TestDarwinIsPrivilegeErr(t *testing.T) {
	if !darwinIsPrivilegeErr(unix.EPERM) {
		t.Error("EPERM 应判为权限错误")
	}
	if !darwinIsPrivilegeErr(unix.EACCES) {
		t.Error("EACCES 应判为权限错误")
	}
	if darwinIsPrivilegeErr(unix.EINTR) {
		t.Error("EINTR 不应判为权限错误")
	}
	if darwinIsPrivilegeErr(errors.New("other")) {
		t.Error("非 errno 错误不应判为权限错误")
	}
}

// TestDarwinProbeAddr：合法 IPv4 原样返回，非法地址报错。
func TestDarwinProbeAddr(t *testing.T) {
	got, err := darwinProbeAddr(Request{Target: "127.0.0.1", Addr: "127.0.0.1"})
	if err != nil || got != "127.0.0.1" {
		t.Errorf("合法 IPv4 = %q, %v", got, err)
	}
	if _, err := darwinProbeAddr(Request{Target: "::1", Addr: "::1"}); err == nil {
		t.Error("IPv6 字面量应报错")
	}
}
