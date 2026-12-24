//! 系统托盘壳层（ui-spec v0.16 §3.5.2 / tech-spec v0.8 §3.2.1）。
//!
//! 三条语义，改之前先读 `lib.rs` 的窗口事件：
//! 1. 托盘图标常驻；点窗口右上角 × 只隐藏窗口，**不退出、不停采集**；
//! 2. 托盘左键（单击 / 双击）→ 显示主窗口并置前；右键 → 两项菜单（『隐藏/显示主窗口』随状态改字）；
//! 3. 只有菜单「退出」真退出，且**先隐藏窗口与托盘图标、再** `app.exit(0)`（v0.28 / R24）；
//!    真正的进程收尾仍在 `RunEvent::ExitRequested` / `Exit` 里做，这里一个字都不改。

use crate::db::Db;
use crate::tray_tip;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

/// 托盘图标 ID（同一 ID 重复建只会替换，不会叠出第二个图标）。
pub(crate) const TRAY_ID: &str = "nqc-tray";
/// 主窗口 label（`tauri.conf.json` → `app.windows[0].label`）。
const MAIN_WINDOW: &str = "main";
/// 菜单项 ID。
const MENU_SHOW_HIDE: &str = "show_hide";
const MENU_QUIT: &str = "quit";
/// `show_hide` 的两套文案 = **点下去会变成什么**（ui-spec v0.19 §3.5.2）。
/// 仍然是同一项，只改字：不要拆成"显示""隐藏"两个并列项，否则右键菜单会变成三项。
const LABEL_HIDE: &str = "隐藏主窗口";
const LABEL_SHOW: &str = "显示主窗口";
/// `show_hide` 菜单项句柄：`init()` 建好后存进来，`sync_menu_label()` 取出来 `set_text`。
/// 必须长期持有——句柄若只被 `Menu` 拿着，就没有稳定入口能再改字了。
static SHOW_HIDE_ITEM: Mutex<Option<MenuItem<tauri::Wry>>> = Mutex::new(None);
/// 悬停提示刷新间隔（与主界面 1 分钟窗口同量级，5 s 足够"新鲜"又不磨 CPU）。
const TIP_REFRESH: Duration = Duration::from_secs(5);

/// 建托盘并起悬停提示刷新线程。`Err` 只影响托盘，不阻断启动。
pub(crate) fn init(app: &AppHandle, db: &Db) -> tauri::Result<()> {
    // 初始文案按建菜单这一瞬间的真实可见性写，写完还会再同步一次兜底。
    let initial_label = label_for(visible_of(app));
    let show_hide = MenuItem::with_id(app, MENU_SHOW_HIDE, initial_label, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_hide, &quit])?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        // 这里**不设** `.tooltip(...)`：建托盘时设的那条会被 shell 记住，和后台线程刷新
        // 的那条并存，悬停可能看到启动瞬间（还是"未启动"态）的陈旧值。
        // 悬停提示统一交给下面的刷新线程，先设一次再睡。
        .menu(&menu)
        // 左键不弹菜单（右键才弹），左键留给"显示窗口"。
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().0.as_str() {
            MENU_SHOW_HIDE => toggle_main_window(app),
            MENU_QUIT => quit_now(app),
            other => eprintln!("[tray] 未知菜单项：{other}"),
        })
        .on_tray_icon_event(|tray, event| match event {
            // Windows 双击会先发一次单击，重复 show 无害；只认左键。
            TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            }
            | TrayIconEvent::DoubleClick { .. } => show_main_window(tray.app_handle()),
            _ => {}
        });

    // 图标复用 `bundle.icon` 提供的默认窗口图标，不自己读 ico（tech-spec §3.2.1）。
    match app.default_window_icon().cloned() {
        Some(icon) => builder = builder.icon(icon),
        None => eprintln!("[tray] 没有默认窗口图标，托盘图标可能不可见"),
    }

    let tray = builder.build(app)?;

    // 句柄存进 static：之后每条"显示 / 隐藏"路径都靠它改字。
    match SHOW_HIDE_ITEM.lock() {
        Ok(mut slot) => *slot = Some(show_hide),
        Err(_) => eprintln!("[tray] 菜单项句柄锁中毒，菜单文案不会再随状态改字"),
    }
    // 兜底同步：建菜单到真正挂上托盘之间可见性可能已经变了，按当下状态再写一次。
    sync_menu_label(app);

    // 刷新悬停提示：不 join，随进程退出；`Err` 只记日志继续转。
    let tip_db = db.clone();
    let tip_tray = tray.clone();
    thread::spawn(move || {
        // 首帧立即设一次，之后每 5 s 刷新。不要在建托盘时就设 tooltip：
        // 否则 shell 会同时记住"创建时那条"和"刷新那条"，悬停可能看到陈旧值。
        loop {
            let text = tray_tip::tooltip_text(&tip_db);
            if let Err(err) = tip_tray.set_tooltip(Some(text)) {
                eprintln!("[tray] 刷新悬停提示失败（忽略）：{err}");
            }
            thread::sleep(TIP_REFRESH);
        }
    });

    Ok(())
}

/// 文案映射（纯函数，可单测）：**只有确定可见**才写「隐藏主窗口」。
///
/// `Some(false)`（确实隐藏）与 `None`（窗口没建好 / 读不到可见性）一律写「显示主窗口」——
/// 最坏情况给用户一个"点了能出来"的动作，点下去不会出错。
fn label_for(visible: Option<bool>) -> &'static str {
    match visible {
        Some(true) => LABEL_HIDE,
        _ => LABEL_SHOW,
    }
}

/// 读主窗口的**真实**可见性；窗口不存在或 `is_visible()` 报错时给 `None`。
fn visible_of(app: &AppHandle) -> Option<bool> {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        eprintln!("[tray] 找不到主窗口 {MAIN_WINDOW}，菜单文案按隐藏处理");
        return None;
    };
    match window.is_visible() {
        Ok(visible) => Some(visible),
        Err(err) => {
            eprintln!("[tray] 读主窗口可见性失败（菜单文案按隐藏处理）：{err}");
            None
        }
    }
}

/// 按窗口**当下**的真实可见性重写 `show_hide` 文案。幂等，重复调无害。
///
/// 四个时机各调一次：① 建完菜单兜底；② 点 `show_hide` 之后（隐藏或显示都要）；
/// ③ 托盘左键单击 / 双击之后；④ `lib.rs` 的 `CloseRequested`（点 × 收进托盘）之后。
///
/// 为什么读 `is_visible()` 而不是在内存里翻一个 bool：系统最小化 / 还原、从任务栏还原、
/// DWM 行为都会绕过我们自己的 show / hide，内存那份状态会飘；直接问窗口永远是对的。
pub(crate) fn sync_menu_label(app: &AppHandle) {
    let label = label_for(visible_of(app));
    let Ok(guard) = SHOW_HIDE_ITEM.lock() else {
        eprintln!("[tray] 菜单项句柄锁中毒，跳过本次改字");
        return;
    };
    let Some(item) = guard.as_ref() else {
        // 托盘没建起来（`init` 失败）：没有菜单可改，正常路径不会走到这里。
        return;
    };
    if let Err(err) = item.set_text(label) {
        eprintln!("[tray] 同步菜单文案失败（忽略）：{err}");
    }
}

/// 显示主窗口（最小化则还原）并置前，结尾按新的可见性同步菜单文案。
fn show_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        eprintln!("[tray] 找不到主窗口 {MAIN_WINDOW}，无法显示");
        return;
    };
    if let Err(err) = window.show() {
        eprintln!("[tray] 显示主窗口失败：{err}");
        // 显示失败也同步一次：免得菜单停在"隐藏"而窗口其实没出来。
        sync_menu_label(app);
        return;
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
    sync_menu_label(app);
}

/// 「隐藏主窗口 / 显示主窗口」：可见就 `hide()`（**不用 `close()`**，那会走退出路径）。
fn toggle_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        eprintln!("[tray] 找不到主窗口 {MAIN_WINDOW}，无法切换");
        return;
    };
    match window.is_visible() {
        Ok(true) => {
            if let Err(err) = window.hide() {
                eprintln!("[tray] 隐藏主窗口失败：{err}");
            }
            // 隐藏之后改字：下次右键那一项应写「显示主窗口」。
            sync_menu_label(app);
        }
        // 不可见 / 读不到可见性：一律按"要打开"处理（`show_main_window` 结尾自己会同步）。
        _ => show_main_window(app),
    }
}

/// 菜单「退出」：先让界面消失，再走真正的退出流程（R24）。
///
/// 收尾（杀 10 个目标进程树 + 关库）是同步跑在事件循环线程上的，实测 1–2 秒；
/// 旧实现这段时间窗口与托盘图标都还在，用户体感"点了退出没反应"。
/// 顺序不能反：先 `app.exit(0)` 就再也没有机会画这一帧了。
fn quit_now(app: &AppHandle) {
    // ① 主窗口：隐藏（不是 close，close 会走 CloseRequested 被 prevent_close 拦回来）。
    match app.get_webview_window(MAIN_WINDOW) {
        Some(window) => {
            if let Err(err) = window.hide() {
                eprintln!("[tray] 退出前隐藏主窗口失败（继续退出）：{err}");
            }
        }
        None => eprintln!("[tray] 退出时找不到主窗口（继续退出）"),
    }
    // ② 托盘图标：从通知区拿掉，避免"进程还在收尾、图标还在"。
    match app.tray_by_id(TRAY_ID) {
        Some(tray) => {
            if let Err(err) = tray.set_visible(false) {
                eprintln!("[tray] 退出前隐藏托盘图标失败（继续退出）：{err}");
            }
        }
        None => eprintln!("[tray] 退出时找不到托盘图标（继续退出）"),
    }
    // ③ 走原有退出路径：清理仍在 lib.rs 的 RunEvent::ExitRequested / Exit 里，这里一个字都不改。
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三态映射：只有"确定可见"给「隐藏主窗口」，其余都给「显示主窗口」。
    #[test]
    fn label_follows_visibility() {
        assert_eq!(label_for(Some(true)), "隐藏主窗口");
        assert_eq!(label_for(Some(false)), "显示主窗口");
        // 读不到可见性（窗口没建好 / is_visible() 报错）按"隐藏"写，最坏情况也能点出来。
        assert_eq!(label_for(None), "显示主窗口");
        // 文案与口径逐字一致（ui-spec v0.19 §3.5.2）：写结果动作，不是"显示 / 隐藏"这种切换式。
        assert_eq!(LABEL_HIDE, "隐藏主窗口");
        assert_eq!(LABEL_SHOW, "显示主窗口");
    }
}
