//! Tauri v2 后端装配（tech-spec §3.2 / §3.2.1）。
//!
//! - `contract`：PM 冻结的类型镜像（**只读，一个字节都不改**）
//! - `sidecar`：子进程唯一收口，对外只有 `start_run` / `cancel_run` / `shutdown_all`
//! - `db`：SQLite 迁移 / 批量写入 / 查询 / 清理
//! - `commands`：5 个前端可见的 Tauri Command
//! - `tray` / `tray_tip`：系统托盘与悬停提示（ui-spec v0.16 §3.5.2）

// 契约里有 `HopEvent` 等 MVP 暂不产出的类型，模块级放行 dead_code（不修改冻结文件本身）。
#[allow(dead_code)]
mod contract;
mod aggregate;
mod commands;
mod db;
mod identity;
mod monitor;
mod sidecar;
mod tray;
mod tray_tip;

use tauri::Manager;

/// 应用入口：装配插件、初始化数据库、注册 5 个 Command、退出时回收子进程。
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_store::Builder::new().build())
        .setup(|app| {
            // 初始化失败不 panic：Db 进入 Broken 态，Command 返回 DB_NOT_WRITABLE。
            let database = db::init(app.handle());
            if !database.is_ready() {
                eprintln!("[app] 历史数据库初始化失败，历史相关命令将返回 DB_NOT_WRITABLE");
            } else {
                // 启动时按天清理一次分钟记录（tech-spec §3.2.2 五；失败不阻断启动）。
                match database.cleanup_minute_records(db::DEFAULT_MINUTE_RETENTION_DAYS) {
                    Ok(0) => {}
                    Ok(deleted) => eprintln!("[app] 已清理过期分钟记录 {deleted} 行"),
                    Err(err) => eprintln!("[app] 清理分钟记录失败（忽略）：{}", err.message),
                }
            }
            app.manage(database.clone());
            // 启动时判定一次网络身份（后台线程，14 个短命进程，最长 ~1.5 s，不阻塞窗口）。
            identity::bootstrap(app.handle().clone(), database.clone());
            // 托盘常驻：关窗只隐藏，退出只能走菜单「退出」（ui-spec v0.16 §3.5.2）。
            // 托盘建不起来不阻断启动，只是少一个入口。
            if let Err(err) = tray::init(app.handle(), &database) {
                eprintln!("[app] 托盘初始化失败（忽略）：{err}");
            }
            // 兜底：页面迟迟没加载完（开发服务器没起来 / 端口被占 / 导航失败）时，
            // 12 秒后强制把窗口显示出来，否则用户会以为程序根本没启动。
            // 正常路径见下面的 on_page_load：页面加载完成即显示。口径见 ui-spec §8.3。
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(12));
                    if let Some(win) = handle.get_webview_window("main") {
                        if !win.is_visible().unwrap_or(true) {
                            eprintln!("[app] 页面 12 秒未就绪，兜底显示窗口（多半是开发服务器没起来）");
                            let _ = win.show();
                            tray::sync_menu_label(&handle);
                        }
                    }
                });
            }
            Ok(())
        })
        // 主窗口在 tauri.conf.json 里以 `visible: false` 创建：页面**加载完成**才显示。
        // 这样 dev 模式下"窗口先出来、页面后到"的那段纯白不会暴露给用户，用户看到的
        // 第一帧就是启动占位页或主界面（ui-spec §8.3）。
        .on_page_load(|webview, payload| {
            if webview.label() != "main" {
                return;
            }
            if !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                return;
            }
            let window = webview.window();
            let _ = window.show();
            let _ = window.set_focus();
            // 窗口从"隐藏"变"可见"，托盘菜单那一项要从「显示主窗口」改回「隐藏主窗口」。
            tray::sync_menu_label(webview.app_handle());
        })
        // 点 × 只隐藏到托盘：**不退出、不停采集**。真正的退出只走托盘菜单「退出」。
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                // 收进托盘之后立刻同步托盘菜单文案：那一项要变成「显示主窗口」。
                // 这条路径最容易漏——漏了菜单会写着「隐藏主窗口」而窗口其实已经隐藏。
                crate::tray::sync_menu_label(window.app_handle());
                // 这里**绝对不要**调 shutdown_all：采集要接着跑。
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::start_probe,
            commands::cancel_probe,
            commands::query_runs,
            commands::query_run_ticks,
            commands::cleanup_history,
            commands::clear_all_history,
            commands::start_monitor,
            commands::pause_monitor,
            commands::resume_monitor,
            commands::stop_monitor,
            commands::set_monitor_targets,
            commands::get_monitor_state,
            commands::query_window_stats,
            commands::query_timeline,
            commands::query_minute_records,
            commands::probe_round,
            commands::get_identity,
            commands::recheck_identity,
        ]);

    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("[app] 启动失败：{err}");
            std::process::exit(1);
        }
    };

    app.run(|_handle, event| match event {
        tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
            sidecar::shutdown_all();
            monitor::shutdown_all();
        }
        _ => {}
    });
}
