// 发布版不弹控制台窗口；debug 保留控制台，便于看 Sidecar 的 stderr 日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    netqualitycheck_desktop::run();
}
