// icmp_packet.go 存放与平台无关的纯函数：ICMP 校验和与 IPv4 头部解析。
//
// 本文件**不引入任何系统调用、不引用 unix 包、不带构建约束**，
// 因此在 Windows / Linux / macOS 上都能编译并跑单元测试（卡面冻结契约 §6）。
package probe

import "encoding/binary"

// icmpChecksum 计算 RFC 1071 一补数和并返回取反后的 16 位校验和。
//
// 用于构造 echo request，也用于复核回包校验和；奇数字节按高位补 0 处理
// （末字节放在高 8 位，低 8 位补 0）。空切片返回 0xFFFF（0 的一补数）。
func icmpChecksum(b []byte) uint16 {
	var sum uint32
	n := len(b)
	for i := 0; i+1 < n; i += 2 {
		sum += uint32(binary.BigEndian.Uint16(b[i : i+2]))
	}
	if n%2 == 1 {
		sum += uint32(b[n-1]) << 8
	}
	// 把折叠进位加到低 16 位，直到没有进位为止。
	for sum>>16 > 0 {
		sum = (sum & 0xffff) + (sum >> 16)
	}
	return ^uint16(sum)
}

// parseIPv4HeaderTTL 从收到的 IP 数据报里解析 IPv4 头部，返回 TTL 与头部之后的载荷。
//
// ok=false 的条件（卡面冻结契约 §7）：
//   - 长度 < 20；
//   - 版本号不是 4；
//   - IHL < 5；
//   - IHL*4 > len(pkt)（头部长度越界）。
//
// ok=true 时：ttl = pkt[8]，payload = pkt[IHL*4:]。
// 注意：本函数不做头部校验和校验，也不解析可选项，仅取 TTL 与载荷偏移。
func parseIPv4HeaderTTL(pkt []byte) (ttl int, payload []byte, ok bool) {
	if len(pkt) < 20 {
		return 0, nil, false
	}
	version := pkt[0] >> 4
	if version != 4 {
		return 0, nil, false
	}
	ihl := int(pkt[0] & 0x0f)
	if ihl < 5 {
		return 0, nil, false
	}
	headerLen := ihl * 4
	if headerLen > len(pkt) {
		return 0, nil, false
	}
	return int(pkt[8]), pkt[headerLen:], true
}
