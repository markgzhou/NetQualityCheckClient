//go:build !windows && !linux && !darwin

package probe

import (
	"context"
	"fmt"
	"runtime"
	"time"
)

// unsupportedPinger 是既无平台实现、也无 stub 之外平台的占位实现，永远不会被 NewPinger 返回。
//
// 平台实现分布（构建约束各自独立，同一时刻只有一个文件提供 NewPinger）：
//   - icmp_windows.go  //go:build windows
//   - icmp_linux.go    //go:build linux
//   - icmp_darwin.go   //go:build darwin
//   - 本文件           //go:build !windows && !linux && !darwin（其它 BSD / 未支持平台）
type unsupportedPinger struct{}

// 编译期断言：unsupportedPinger 实现 Pinger。
var _ Pinger = unsupportedPinger{}

// NewPinger 在非 Windows 平台恒失败，返回的错误已 wrap ErrInitFailed（errors.Is 可判定）。
func NewPinger() (Pinger, error) {
	return nil, fmt.Errorf("%w: icmp probing is implemented on windows only (GOOS=%s)", ErrInitFailed, runtime.GOOS)
}

// Ping 恒返回 StatusError，错误已 wrap ErrInitFailed。
func (unsupportedPinger) Ping(ctx context.Context, req Request) Reply {
	return Reply{
		Target: req.Target,
		Addr:   req.Addr,
		Seq:    req.Seq,
		Size:   req.Size,
		At:     time.Now(),
		Status: StatusError,
		Err:    fmt.Errorf("%w: icmp probing is implemented on windows only (GOOS=%s)", ErrInitFailed, runtime.GOOS),
	}
}

// Close 无事可做，恒返回 nil。
func (unsupportedPinger) Close() error { return nil }
