package probe

// 本测试文件覆盖 icmp_packet.go 中的两个纯函数。
// 它们不依赖任何系统调用，也不带构建约束，
// 可在 Windows / Linux / macOS 上直接运行（卡面冻结契约 §6）。

import "testing"

// makeIPv4Header 构造一个最小 IPv4 头部：version=4、IHL=ihl、TTL=ttl，
// 选项字节填 0；payload 附在头部之后。
func makeIPv4Header(ihl int, ttl int, payload []byte) []byte {
	hdr := make([]byte, ihl*4)
	hdr[0] = 0x40 | byte(ihl)
	hdr[8] = byte(ttl)
	return append(hdr, payload...)
}

// 空载荷：RFC 1071 一补数和为 0，取反 = 0xFFFF。
func TestPacketChecksumEmpty(t *testing.T) {
	got := icmpChecksum(nil)
	if got != 0xFFFF {
		t.Errorf("icmpChecksum(nil) = 0x%04X，期望 0xFFFF", got)
	}
}

// 已知报文手工向量：8 字节 echo request
// 08 00 00 00 00 00 00 01（type=8, code=0, id=0, seq=1，校验和字段暂为 0）。
// 16 位字求和 = 0x0800 + 0x0000 + 0x0000 + 0x0001 = 0x0801，取反 = 0xF7FE。
func TestPacketChecksumKnownVector(t *testing.T) {
	pkt := []byte{0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01}
	got := icmpChecksum(pkt)
	if got != 0xF7FE {
		t.Errorf("icmpChecksum(已知向量) = 0x%04X，期望 0xF7FE", got)
	}
}

// 奇数长度：末字节按高位补 0。3 字节 08 00 00 → 0x0800 + 0x0000<<8 = 0x0800，取反 0xF7FF。
func TestPacketChecksumOddLength(t *testing.T) {
	pkt := []byte{0x08, 0x00, 0x00}
	got := icmpChecksum(pkt)
	if got != 0xF7FF {
		t.Errorf("icmpChecksum(奇数长度) = 0x%04X，期望 0xF7FF", got)
	}
}

// 校验和自洽不变量：把算出的校验和回填后，对整包重算校验和必须为 0。
func TestPacketChecksumVerifiesZero(t *testing.T) {
	pkt := []byte{
		0x08, 0x00, 0x00, 0x00, // type=8, code=0, 校验和占位
		0x12, 0x34, 0x00, 0x01, // id=0x1234, seq=1
		0x61, 0x62, 0x63, 0x64, // 载荷 "abcd"
	}
	sum := icmpChecksum(pkt)
	if sum == 0 {
		t.Fatal("空校验和报文算出的校验和不应为 0")
	}
	pkt[2] = byte(sum >> 8)
	pkt[3] = byte(sum)
	if got := icmpChecksum(pkt); got != 0 {
		t.Errorf("回填校验和后重算 = 0x%04X，期望 0x0000", got)
	}
}

// TestLinuxPacketChecksumBuild 回归用例：锁定共享实现 icmpChecksum 在一组固定向量上的
// 硬编码期望值。这些值由 R4 前 icmp_linux.go 内的本地校验和副本在 WSL
// docker-desktop（root）下实测得到；等价性用例已先在 39 组固定向量上证明两份实现逐位
// 相同，随后才删除本地副本。本用例防止以后有人再抄一份副本还写错。
func TestLinuxPacketChecksumBuild(t *testing.T) {
	allFF := make([]byte, 64)
	for i := range allFF {
		allFF[i] = 0xFF
	}

	cases := []struct {
		name string
		pkt  []byte
		want uint16
	}{
		{"empty", nil, 0xFFFF},
		{"one-byte", []byte{0x08}, 0xF7FF},
		{"two-byte", []byte{0x08, 0x00}, 0xF7FF},
		{"three-byte-odd", []byte{0x08, 0x00, 0x00}, 0xF7FF},
		{"ipv4-header-20B", makeIPv4Header(5, 64, nil), 0x7AFF},
		{"sixty-four-zero", make([]byte, 64), 0xFFFF},
		{"sixty-four-0xFF", allFF, 0x0000},
		{"echo-request-8B", []byte{0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01}, 0xF7FE},
	}
	for _, c := range cases {
		if got := icmpChecksum(c.pkt); got != c.want {
			t.Errorf("%s: icmpChecksum=0x%04X，期望 0x%04X", c.name, got, c.want)
		}
	}
}

func TestParseIPv4HeaderTTL(t *testing.T) {
	const payloadMark = 0xAA

	validIHL5 := makeIPv4Header(5, 64, []byte{payloadMark, 0x01, 0x02})
	validIHL6 := makeIPv4Header(6, 128, []byte{payloadMark, 0x03})

	cases := []struct {
		name        string
		pkt         []byte
		wantTTL     int
		wantOff     int
		wantOK      bool
		wantPayload []byte
	}{
		{
			name:        "IHL=5 正常头部",
			pkt:         validIHL5,
			wantTTL:     64,
			wantOff:     20,
			wantOK:      true,
			wantPayload: []byte{payloadMark, 0x01, 0x02},
		},
		{
			name:        "IHL=6 带选项头部，载荷偏移 24",
			pkt:         validIHL6,
			wantTTL:     128,
			wantOff:     24,
			wantOK:      true,
			wantPayload: []byte{payloadMark, 0x03},
		},
		{
			name:   "版本不是 4（IPv6 首字节 0x60）",
			pkt:    append([]byte{0x60}, make([]byte, 19)...),
			wantOK: false,
		},
		{
			name:   "IHL<5（0x44：version 4, ihl 4）",
			pkt:    append([]byte{0x44}, make([]byte, 19)...),
			wantOK: false,
		},
		{
			name:   "截断包：长度 19 < 20",
			pkt:    make([]byte, 19),
			wantOK: false,
		},
		{
			name:   "IHL=6 但头部被截断（22 < 24）",
			pkt:    validIHL6[:22],
			wantOK: false,
		},
	}

	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			ttl, payload, ok := parseIPv4HeaderTTL(c.pkt)
			if ok != c.wantOK {
				t.Fatalf("ok = %v，期望 %v（ttl=%d payload=%v）", ok, c.wantOK, ttl, payload)
			}
			if !ok {
				return
			}
			if ttl != c.wantTTL {
				t.Errorf("ttl = %d，期望 %d", ttl, c.wantTTL)
			}
			if len(payload) != len(c.wantPayload) {
				t.Fatalf("payload 长度 = %d，期望 %d（偏移 %d）", len(payload), len(c.wantPayload), c.wantOff)
			}
			for i := range payload {
				if payload[i] != c.wantPayload[i] {
					t.Errorf("payload[%d] = 0x%02X，期望 0x%02X（偏移 %d）", i, payload[i], c.wantPayload[i], c.wantOff)
				}
			}
		})
	}
}
