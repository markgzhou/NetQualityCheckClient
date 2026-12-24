//! Sidecar 进程唯一收口（tech-spec §3.2「模块门面与平台隔离」）。
//!
//! 对外只有三个函数：`start_run` / `cancel_run` / `shutdown_all`。run 状态机、并发信号量、
//! PID 回收与 `#[cfg(windows)]` / `#[cfg(unix)]` 差异全部留在本文件私有实现里，
//! 不向 `lib.rs`、`db.rs` 或前端泄漏平台分支。
//!
//! 数据流（M2-A 垂直切片）：
//! ```text
//! spawn(netprobe --format ndjson) -> stdout 逐行 -> parse_line(纯函数) -> emit probe:*  -> SQLite
//!                                 -> stderr 逐行 -> 致命 JSON 转 probe:error
//! 进程退出 -> classify_terminal -> 唯一一次 probe:run-finished -> 释放信号量 -> 自动清理
//! ```

use crate::commands::RunParams;
use crate::contract::{
    now_epoch_ms, ProbeError, RunStatus, RunSummary, TickEvent,
};
use crate::db::{Db, TickWriter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// 前端监听的事件名（tech-spec §3.2.1「事件」表，名字与载荷冻结）。
pub const EVENT_TICK: &str = "probe:tick";
pub const EVENT_SUMMARY: &str = "probe:summary";
pub const EVENT_ERROR: &str = "probe:error";
pub const EVENT_RUN_FINISHED: &str = "probe:run-finished";

/// `externalBin` 对应的平台三元组（Windows x64 为 MVP 唯一承诺平台）。
const TARGET_TRIPLE: &str = "x86_64-pc-windows-msvc";
/// 关闭应用时等子进程退出的上限。
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

/// 测试期进程冒烟串行锁（仅 `cfg(test)` 编译）：所有会真起 `netprobe.exe` 的用例共用同一把锁，
/// 避免并行互抢进程 / `taskkill`，并让「stop 后 netprobe 进程数为 0」这类全局断言
/// 不被其它测试的临时进程干扰（tech-spec §3.2.2 一：退出后不得残留 netprobe.exe）。
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// 1) 纯函数层：NDJSON 解析（必须可单测，不许埋在 IO 线程里）
// ---------------------------------------------------------------------------

/// `parse_line` 的分发结果。
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedLine {
    /// `type:"tick"` —— 转发 `probe:tick` + 进批量缓冲
    Tick(TickEvent),
    /// `type:"summary"` —— 转发 `probe:summary` + 立即落库
    Summary(RunSummary),
    /// `type:"error"` —— 转发 `probe:error`
    Error(ProbeError),
    /// `type:"hop"` —— 契约保留、MVP 不产出，收到即忽略（不报警）
    Hop,
    /// 非法行：调用方转 `STREAM_PARSE_FAILED` 后继续读下一行
    Invalid(String),
}

/// 把一行 NDJSON 分发给对应类型；**任何输入都不 panic**。
pub fn parse_line(line: &str) -> ParsedLine {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return ParsedLine::Invalid("空行不是合法事件".to_string());
    }
    let value: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(err) => return ParsedLine::Invalid(format!("非法 JSON：{err}")),
    };
    let tag = match value.get("type").and_then(serde_json::Value::as_str) {
        Some(tag) => tag.to_string(),
        None => return ParsedLine::Invalid("缺少 type 判别字段".to_string()),
    };
    match tag.as_str() {
        "tick" => match serde_json::from_value::<TickEvent>(value) {
            Ok(event) => ParsedLine::Tick(event),
            Err(err) => ParsedLine::Invalid(format!("tick 字段不合法：{err}")),
        },
        "summary" => match serde_json::from_value::<RunSummary>(value) {
            Ok(event) => ParsedLine::Summary(event),
            Err(err) => ParsedLine::Invalid(format!("summary 字段不合法：{err}")),
        },
        "error" => match serde_json::from_value::<ProbeError>(value) {
            Ok(event) => ParsedLine::Error(event),
            Err(err) => ParsedLine::Invalid(format!("error 字段不合法：{err}")),
        },
        "hop" => ParsedLine::Hop,
        other => ParsedLine::Invalid(format!("未知事件类型 {other:?}")),
    }
}

/// stderr 上的进程级致命错误（tech-spec §3.1：`{"level":"fatal","code":...,"message":...}`）。
#[derive(Debug, Deserialize)]
struct StderrFatal {
    level: String,
    code: String,
    message: String,
}

/// 识别 stderr 的致命 JSON 单行；其它行（普通日志）返回 `None`。
pub fn parse_stderr_fatal(line: &str) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let fatal: StderrFatal = serde_json::from_value(value).ok()?;
    if fatal.level != "fatal" {
        return None;
    }
    Some((fatal.code, fatal.message))
}

/// 终端状态判定（纯函数，便于单测）：取消标记优先于退出码。
pub fn classify_terminal(
    cancel_requested: bool,
    summary_status: Option<RunStatus>,
    exit_code: Option<i32>,
) -> RunStatus {
    if cancel_requested {
        return RunStatus::Cancelled;
    }
    if let Some(status) = summary_status {
        // Go 的 summary 只有 completed / failed 两种；failed 汇总（如 DNS 失败）本身就是 run 失败。
        return match status {
            RunStatus::Failed => RunStatus::Failed,
            _ => RunStatus::Completed,
        };
    }
    match exit_code {
        Some(code) if code != 0 => RunStatus::Failed,
        _ => RunStatus::Aborted,
    }
}

/// 拼 Sidecar 命令行（字段固定，**不传 `-t`**，tech-spec §3.2.1）。
pub fn build_args(params: &RunParams, run_id: &str) -> Vec<String> {
    vec![
        "--target".to_string(),
        params.target.clone(),
        "--format".to_string(),
        "ndjson".to_string(),
        "--mode".to_string(),
        "icmp".to_string(),
        "--count".to_string(),
        params.count.to_string(),
        "--size".to_string(),
        params.size.to_string(),
        "--timeout".to_string(),
        params.timeout_ms.to_string(),
        "--interval".to_string(),
        params.interval_ms.to_string(),
        "--run-id".to_string(),
        run_id.to_string(),
    ]
}

// ---------------------------------------------------------------------------
// 2) 流处理层：一行 -> 一个 StreamEvent（IO 与业务解耦，便于用 Cursor 单测）
// ---------------------------------------------------------------------------

/// 从 stdout 抽出来的事件（尚未转发 / 落库）。
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Tick(TickEvent),
    Summary(RunSummary),
    Error(ProbeError),
}

fn stream_error(run_id: &str, target: &str, message: impl Into<String>) -> ProbeError {
    let mut err = ProbeError::new_local("STREAM_PARSE_FAILED", message, true);
    err.run_id = Some(run_id.to_string());
    err.target = Some(target.to_string());
    err
}

/// 逐行读 stdout 并分发；解析失败只上报、**不退出循环**（tech-spec 卡面步骤 2.4）。
fn stream_stdout<R: BufRead, F: FnMut(StreamEvent)>(
    reader: R,
    run_id: &str,
    target: &str,
    mut sink: F,
) {
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                sink(StreamEvent::Error(stream_error(
                    run_id,
                    target,
                    format!("读取 stdout 失败：{err}"),
                )));
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        match parse_line(&line) {
            ParsedLine::Tick(event) => sink(StreamEvent::Tick(event)),
            ParsedLine::Summary(event) => sink(StreamEvent::Summary(event)),
            ParsedLine::Error(event) => sink(StreamEvent::Error(event)),
            ParsedLine::Hop => {}
            ParsedLine::Invalid(reason) => sink(StreamEvent::Error(stream_error(
                run_id,
                target,
                format!("NDJSON 行无法解析（已跳过）：{reason} | 原始行：{line}"),
            ))),
        }
    }
}

/// 逐行读 stderr：致命 JSON 转 `probe:error`，其它行按普通日志打到桌面端 stderr。
fn stream_stderr<R: BufRead>(reader: R, app: &AppHandle, run_id: &str, target: &str) {
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                eprintln!("[sidecar {run_id}] 读取 stderr 失败：{err}");
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        match parse_stderr_fatal(&line) {
            Some((code, message)) => {
                let mut err = ProbeError::new_local(code, message, false);
                err.run_id = Some(run_id.to_string());
                err.target = Some(target.to_string());
                emit_payload(app, EVENT_ERROR, &err);
            }
            // 说明：M2-A 不落 stderr 日志文件，非致命行直接写桌面端进程 stderr（tauri dev 可见）。
            None => eprintln!("[sidecar {run_id}] {line}"),
        }
    }
}

// ---------------------------------------------------------------------------
// 3) 进程层：注册表 / 并发信号量 / 杀进程树
// ---------------------------------------------------------------------------

struct RunState {
    pid: u32,
    cancel_requested: AtomicBool,
    summary_seen: AtomicBool,
    summary_status: Mutex<Option<RunStatus>>,
    child: Mutex<Option<Child>>,
}

impl RunState {
    fn new(child: Child, pid: u32) -> Self {
        Self {
            pid,
            cancel_requested: AtomicBool::new(false),
            summary_seen: AtomicBool::new(false),
            summary_status: Mutex::new(None),
            child: Mutex::new(Some(child)),
        }
    }

    fn wait_exit(&self) -> Option<i32> {
        let mut guard = match self.child.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.as_mut() {
            Some(child) => match child.wait() {
                Ok(status) => status.code(),
                Err(err) => {
                    eprintln!("[sidecar {}] 等待子进程退出失败：{err}", self.pid);
                    None
                }
            },
            None => None,
        }
    }

    fn mark_summary(&self, status: RunStatus) {
        self.summary_seen.store(true, Ordering::SeqCst);
        let mut guard = match self.summary_status.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Some(status);
    }

    fn summary_status(&self) -> Option<RunStatus> {
        let guard = match self.summary_status.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_requested.load(Ordering::SeqCst)
    }
}

struct Registry {
    /// 并发上限固定为 1：抢不到就立刻回 `RUN_BUSY`，不排队（tech-spec §3.2）。
    busy: AtomicBool,
    runs: Mutex<HashMap<String, Arc<RunState>>>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| Registry {
    busy: AtomicBool::new(false),
    runs: Mutex::new(HashMap::new()),
});

fn lock_runs() -> std::sync::MutexGuard<'static, HashMap<String, Arc<RunState>>> {
    match REGISTRY.runs.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            eprintln!("[sidecar] run 注册表互斥锁曾被 panic 打断，恢复使用");
            poisoned.into_inner()
        }
    }
}

fn acquire_busy() -> Result<(), ProbeError> {
    if REGISTRY
        .busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(ProbeError::new_local(
            "RUN_BUSY",
            "已有体检正在进行，请等待它结束或先取消",
            true,
        ));
    }
    Ok(())
}

fn release_busy() {
    REGISTRY.busy.store(false, Ordering::SeqCst);
}

fn register(run_id: &str, state: Arc<RunState>) {
    lock_runs().insert(run_id.to_string(), state);
}

fn unregister(run_id: &str) {
    lock_runs().remove(run_id);
}

fn emit_payload<T>(app: &AppHandle, event: &str, payload: &T)
where
    T: Serialize + Clone,
{
    if let Err(err) = app.emit(event, payload) {
        eprintln!("[sidecar] 发送事件 {event} 失败：{err}");
    }
}

/// `probe:run-finished` 的载荷（只有 `{ run_id, status }`）。
#[derive(Debug, Clone, Serialize)]
struct RunFinished<'a> {
    run_id: &'a str,
    status: RunStatus,
}

/// 解析 Sidecar 可执行文件：exe 同目录 → resource_dir → 开发态 `binaries/`。
pub fn resolve_sidecar_path(app: &AppHandle) -> Option<PathBuf> {
    let plain = format!("netprobe{}", std::env::consts::EXE_SUFFIX);
    let bundled = format!("netprobe-{TARGET_TRIPLE}{}", std::env::consts::EXE_SUFFIX);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            candidates.push(dir.join(&plain));
            candidates.push(dir.join(&bundled));
        }
    }
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join(&plain));
        candidates.push(resource_dir.join(&bundled));
    }
    candidates.push(dev_sidecar_path());
    candidates.into_iter().find(|path| path.is_file())
}

/// 开发态路径：`src-tauri/binaries/netprobe-<triple>.exe`（由 `scripts/build-sidecar.ps1` 拷入）。
pub(crate) fn dev_sidecar_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("binaries")
        .join(format!("netprobe-{TARGET_TRIPLE}{}", std::env::consts::EXE_SUFFIX))
}

/// 抑制子进程的控制台窗口（Windows `CREATE_NO_WINDOW`）。
///
/// **所有**会拉起控制台程序的路径都必须过这里：netprobe 探测、`taskkill`、`tasklist`。
/// 漏一处，用户就会看到"终端一闪而过"——启动时 14 个身份探测 + 10 个常驻内核同时起，
/// 漏在身份探测上最刺眼（实测一次性弹 14 个黑窗）。
pub(crate) fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

pub(crate) fn spawn_child(exe: &std::path::Path, args: &[String]) -> std::io::Result<Child> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console(&mut command);
    command.spawn()
}

/// 杀掉整个进程树。
#[cfg(windows)]
pub(crate) fn kill_tree(pid: u32) -> std::io::Result<()> {
    let pid_text = pid.to_string();
    let mut command = Command::new("taskkill");
    command
        .args(["/PID", pid_text.as_str(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console(&mut command);
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "taskkill 退出码 {:?}",
            status.code()
        )))
    }
}

/// M2-A 只交付 Windows 路径；Unix 分支仅保证可编译，独立进程组 `killpg` + `SIGTERM` 宽限
/// + `SIGKILL` 兜底留待后续版本（tech-spec §3.2「取消与回收」）。
#[cfg(unix)]
pub(crate) fn kill_tree(pid: u32) -> std::io::Result<()> {
    let status = Command::new("kill")
        .args(["-TERM", pid.to_string().as_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "kill 退出码 {:?}",
            status.code()
        )))
    }
}

pub(crate) fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        let mut command = Command::new("tasklist");
        command
            .args(["/FI", filter.as_str(), "/NH"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // 这个函数会被看门狗反复调用，漏掉隐形标志就是"每隔几秒闪一个黑窗"。
        hide_console(&mut command);
        match command.output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()),
            Err(_) => false,
        }
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", pid.to_string().as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 4) 对外三个函数
// ---------------------------------------------------------------------------

/// 起一次探测：生成 `run_id`、spawn Sidecar、注册进程、拉起 stdout / stderr 监控线程。
///
/// 返回 `run_id`（同时作为 `--run-id` 注入 Go，Go 每行原样回带）。
pub fn start_run(params: RunParams, app: AppHandle) -> Result<String, ProbeError> {
    let exe = match resolve_sidecar_path(&app) {
        Some(path) => path,
        None => {
            return Err(ProbeError::new_local(
                "SIDECAR_SPAWN_FAILED",
                format!(
                    "未找到 netprobe 可执行文件（已查找 exe 同目录、resource_dir、{}）",
                    dev_sidecar_path().display()
                ),
                false,
            ))
        }
    };
    acquire_busy()?;
    match spawn_and_monitor(&params, &exe, app) {
        Ok(run_id) => Ok(run_id),
        Err(err) => {
            release_busy();
            Err(err)
        }
    }
}

fn spawn_and_monitor(
    params: &RunParams,
    exe: &std::path::Path,
    app: AppHandle,
) -> Result<String, ProbeError> {
    // 先取 Db 再 spawn：状态缺失时直接失败，不留下孤儿进程（`State` 缺失不 panic）。
    let db = match app.try_state::<Db>() {
        Some(state) => state.inner().clone(),
        None => {
            return Err(ProbeError::new_local(
                "DB_NOT_WRITABLE",
                "数据库尚未初始化，无法开始探测",
                true,
            ))
        }
    };

    let run_id = uuid::Uuid::new_v4().to_string();
    let args = build_args(params, &run_id);
    let mut child = spawn_child(exe, &args).map_err(|err| {
        ProbeError::new_local(
            "SIDECAR_SPAWN_FAILED",
            format!("启动 {} 失败：{err}", exe.display()),
            false,
        )
    })?;

    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let state = Arc::new(RunState::new(child, pid));
    register(&run_id, state.clone());

    // stderr 监控（普通日志 + 致命 JSON）
    let stderr_thread = stderr.map(|pipe| {
        let app = app.clone();
        let run_id = run_id.clone();
        let target = params.target.clone();
        thread::spawn(move || stream_stderr(BufReader::new(pipe), &app, &run_id, &target))
    });

    // 主监控：stdout -> 事件/落库 -> 等退出 -> 终态 -> 释放信号量 -> 自动清理
    let app_for_monitor = app.clone();
    let run_id_for_monitor = run_id.clone();
    let target = params.target.clone();
    thread::spawn(move || {
        let writer = TickWriter::start(db.clone(), app_for_monitor.clone());
        if let Some(pipe) = stdout {
            stream_stdout(
                BufReader::new(pipe),
                &run_id_for_monitor,
                &target,
                |event| handle_stream_event(event, &app_for_monitor, &db, &state, &writer),
            );
        } else {
            emit_payload(
                &app_for_monitor,
                EVENT_ERROR,
                &stream_error(&run_id_for_monitor, &target, "stdout 不可用，无法读取 NDJSON"),
            );
        }

        // run 结束强制 flush：先落完 tick，再发终态，保证前端收到 run-finished 后能查到全部数据。
        writer.finish();
        let exit_code = state.wait_exit();
        if let Some(handle) = stderr_thread {
            if handle.join().is_err() {
                eprintln!("[sidecar {run_id_for_monitor}] stderr 线程异常退出");
            }
        }

        let status = classify_terminal(
            state.is_cancelled(),
            state.summary_status(),
            exit_code,
        );
        unregister(&run_id_for_monitor);
        emit_payload(
            &app_for_monitor,
            EVENT_RUN_FINISHED,
            &RunFinished {
                run_id: run_id_for_monitor.as_str(),
                status,
            },
        );
        release_busy();

        // 空闲时机自动清理（失败不阻断主流程，只上报可恢复错误）。
        let db_for_cleanup = db.clone();
        let app_for_cleanup = app_for_monitor.clone();
        thread::spawn(move || {
            if let Err(err) = db_for_cleanup.cleanup_with_defaults(&app_for_cleanup) {
                emit_payload(&app_for_cleanup, EVENT_ERROR, &err);
            }
        });
    });

    Ok(run_id)
}

fn handle_stream_event(
    event: StreamEvent,
    app: &AppHandle,
    db: &Db,
    state: &Arc<RunState>,
    writer: &TickWriter,
) {
    match event {
        StreamEvent::Tick(tick) => {
            emit_payload(app, EVENT_TICK, &tick);
            writer.push(tick);
        }
        StreamEvent::Summary(mut summary) => {
            // Rust 侧补齐 run 身份信息：created_at = 落库时间（列表排序与自动清理字段）。
            summary.created_at = now_epoch_ms();
            if state.is_cancelled() {
                summary.status = RunStatus::Cancelled;
            }
            state.mark_summary(summary.status);
            // 先落库再转发：前端收到 summary 立即查历史也能查到。
            if let Err(err) = db.insert_summary(&summary) {
                emit_payload(app, EVENT_ERROR, &err);
            }
            emit_payload(app, EVENT_SUMMARY, &summary);
        }
        StreamEvent::Error(err) => emit_payload(app, EVENT_ERROR, &err),
    }
}

/// 取消一次 run：置取消标记 + 杀进程树。终态上报与信号量释放由监控线程完成
/// （进程退出被观察到之后），所以本函数不阻塞。
pub fn cancel_run(run_id: &str) -> Result<(), ProbeError> {
    let state = {
        let runs = lock_runs();
        runs.get(run_id).cloned()
    };
    let Some(state) = state else {
        eprintln!("[sidecar] cancel_run：{run_id} 不在运行中，忽略");
        return Ok(());
    };
    state.cancel_requested.store(true, Ordering::SeqCst);
    match kill_tree(state.pid) {
        Ok(()) => eprintln!("[sidecar] 已取消 {run_id}（pid {}）", state.pid),
        Err(err) => eprintln!(
            "[sidecar] 取消 {run_id}（pid {}）失败，等进程自行退出：{err}",
            state.pid
        ),
    }
    Ok(())
}

/// 窗口关闭 / 应用退出时调用：杀掉所有在跑的 run，不残留 `netprobe.exe`。
pub fn shutdown_all() {
    let states: Vec<Arc<RunState>> = {
        let mut runs = lock_runs();
        runs.drain().map(|(_, state)| state).collect()
    };
    if states.is_empty() {
        return;
    }
    for state in &states {
        state.cancel_requested.store(true, Ordering::SeqCst);
        if let Err(err) = kill_tree(state.pid) {
            eprintln!("[sidecar] 退出清理杀 pid {} 失败：{err}", state.pid);
        }
    }
    let deadline = Instant::now() + SHUTDOWN_WAIT;
    while Instant::now() < deadline {
        if states.iter().all(|state| !process_alive(state.pid)) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    release_busy();
}

// ---------------------------------------------------------------------------
// 5) 单测（解析 / 命令行 / 终态判定，全部是纯函数，不依赖 Tauri 运行时）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{ProbeProtocol, ProbeStatus};

    fn samples_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../shared/protocol/samples")
    }

    fn read_sample(name: &str) -> Vec<String> {
        let path = samples_dir().join(name);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("读取样例 {} 失败：{err}", path.display()));
        content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.to_string())
            .collect()
    }

    #[test]
    fn samples_parse_without_stream_parse_failed() {
        let mut tick_count = 0;
        let mut summary_count = 0;
        let mut error_count = 0;

        for line in read_sample("tick.ndjson") {
            match parse_line(&line) {
                ParsedLine::Tick(event) => {
                    tick_count += 1;
                    assert_eq!(event.protocol, ProbeProtocol::Icmp);
                    if event.status != ProbeStatus::Ok {
                        assert!(event.rtt_ms.is_none(), "非 ok 样本的 rtt_ms 必须是 None");
                    }
                }
                other => panic!("tick.ndjson 的一行落到了非 Tick：{other:?}｜{line}"),
            }
        }
        for line in read_sample("summary.ndjson") {
            match parse_line(&line) {
                ParsedLine::Summary(event) => {
                    summary_count += 1;
                    assert_eq!(event.event_type, crate::contract::SummaryTag::Summary);
                }
                other => panic!("summary.ndjson 的一行落到了非 Summary：{other:?}｜{line}"),
            }
        }
        for line in read_sample("error.ndjson") {
            match parse_line(&line) {
                ParsedLine::Error(event) => {
                    error_count += 1;
                    assert_eq!(event.code, "SIDECAR_SPAWN_FAILED");
                }
                other => panic!("error.ndjson 的一行落到了非 Error：{other:?}｜{line}"),
            }
        }

        assert_eq!(tick_count, 3, "tick 样例行数");
        assert_eq!(summary_count, 2, "summary 样例行数");
        assert_eq!(error_count, 1, "error 样例行数");
    }

    #[test]
    fn invalid_lines_are_isolated_and_do_not_stop_the_stream() {
        let mut events: Vec<StreamEvent> = Vec::new();
        let payload = "not json\n\
                       {\"type\":\"tick\"}\n\
                       {\"type\":\"weird\"}\n\
                       \n\
                       {\"type\":\"tick\",\"schema_version\":1,\"run_id\":\"r1\",\"timestamp\":1,\"target\":\"example.com\",\"protocol\":\"icmp\",\"status\":\"ok\",\"rtt_ms\":1.5,\"ttl\":64}\n";
        stream_stdout(
            std::io::Cursor::new(payload.as_bytes()),
            "r1",
            "example.com",
            |event| events.push(event),
        );

        let errors = events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Error(_)))
            .count();
        let ticks = events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Tick(_)))
            .count();
        assert_eq!(errors, 3, "非法 JSON / 字段不合法 / 未知类型各报一条");
        assert_eq!(ticks, 1, "非法行不得中断后续合法行");
        for event in &events {
            if let StreamEvent::Error(err) = event {
                assert_eq!(err.code, "STREAM_PARSE_FAILED");
                assert!(err.recoverable);
                assert_eq!(err.run_id.as_deref(), Some("r1"));
            }
        }
    }

    #[test]
    fn build_args_matches_frozen_contract() {
        let params = RunParams {
            target: "example.com".to_string(),
            count: 4,
            size: 32,
            timeout_ms: 4000,
            interval_ms: 1000,
        };
        let args = build_args(&params, "11111111-2222-3333-4444-555555555555");
        assert_eq!(
            args,
            vec![
                "--target",
                "example.com",
                "--format",
                "ndjson",
                "--mode",
                "icmp",
                "--count",
                "4",
                "--size",
                "32",
                "--timeout",
                "4000",
                "--interval",
                "1000",
                "--run-id",
                "11111111-2222-3333-4444-555555555555",
            ]
        );
        assert!(!args.iter().any(|arg| arg == "-t"), "M2-A 不许传 -t");
    }

    #[test]
    fn terminal_status_prefers_cancel_then_summary_then_exit_code() {
        assert_eq!(
            classify_terminal(true, Some(RunStatus::Completed), Some(0)),
            RunStatus::Cancelled,
            "取消标记优先于 summary 与退出码"
        );
        assert_eq!(
            classify_terminal(true, None, Some(1)),
            RunStatus::Cancelled
        );
        assert_eq!(
            classify_terminal(false, Some(RunStatus::Completed), Some(0)),
            RunStatus::Completed
        );
        assert_eq!(
            classify_terminal(false, Some(RunStatus::Failed), Some(1)),
            RunStatus::Failed,
            "failed summary（如 DNS 失败）不能算 completed"
        );
        assert_eq!(
            classify_terminal(false, None, Some(2)),
            RunStatus::Failed,
            "非 0 退出且无 summary -> failed"
        );
        assert_eq!(
            classify_terminal(false, None, Some(0)),
            RunStatus::Aborted,
            "0 退出但无 summary -> aborted"
        );
        assert_eq!(
            classify_terminal(false, None, None),
            RunStatus::Aborted,
            "拿不到退出码按 aborted 处理"
        );
    }

    /// 真实进程冒烟：`binaries/netprobe-*.exe` 存在时（本机跑过 build-sidecar.ps1 / 手工拷入）
    /// 用真 Go 内核跑 3 包 loopback，验证「拼参数 → spawn → 逐行解析」这条链在真机上成立。
    /// 二进制不存在（如 CI / 干净检出）时打印跳过原因，不算失败。
    #[test]
    fn real_sidecar_stream_smoke() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = dev_sidecar_path();
        if !exe.is_file() {
            eprintln!("[skip] 未找到 {}，跳过真实进程冒烟", exe.display());
            return;
        }
        let params = RunParams {
            target: "127.0.0.1".to_string(),
            count: 3,
            size: 32,
            timeout_ms: 2000,
            interval_ms: 200,
        };
        let run_id = "smoke-0000-1111-2222-333333333333".to_string();
        let args = build_args(&params, &run_id);
        let mut child = spawn_child(&exe, &args).expect("启动 netprobe");
        let stdout = child.stdout.take().expect("stdout 管道");

        let mut ticks = 0;
        let mut summaries: Vec<RunSummary> = Vec::new();
        let mut errors: Vec<ProbeError> = Vec::new();
        stream_stdout(
            BufReader::new(stdout),
            &run_id,
            &params.target,
            |event| match event {
                StreamEvent::Tick(_) => ticks += 1,
                StreamEvent::Summary(summary) => summaries.push(summary),
                StreamEvent::Error(err) => errors.push(err),
            },
        );
        let exit_code = child.wait().expect("等待退出").code();

        assert!(errors.is_empty(), "loopback 探测不应有解析/运行错误：{errors:?}");
        assert_eq!(ticks, 3, "count=3 应收到 3 条 tick");
        assert_eq!(summaries.len(), 1, "应收到 1 条 summary");
        assert_eq!(summaries[0].run_id, run_id, "Go 必须原样回带 --run-id");
        assert_eq!(summaries[0].status, RunStatus::Completed);
        assert_eq!(summaries[0].samples_sent, 3);
        assert_eq!(exit_code, Some(0), "正常结束退出码应为 0");
    }

    /// 真实进程取消：验证 `kill_tree`（Windows `taskkill /T /F`）确实能让长跑 sidecar 退出。
    #[test]
    fn kill_tree_stops_long_running_sidecar() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let exe = dev_sidecar_path();
        if !exe.is_file() {
            eprintln!("[skip] 未找到 {}，跳过杀进程冒烟", exe.display());
            return;
        }
        let params = RunParams {
            target: "127.0.0.1".to_string(),
            count: 10000,
            size: 32,
            timeout_ms: 2000,
            interval_ms: 500,
        };
        let args = build_args(&params, "kill-smoke");
        let mut child = spawn_child(&exe, &args).expect("启动 netprobe");
        let pid = child.id();
        thread::sleep(Duration::from_millis(600));
        assert!(process_alive(pid), "探测进程应在运行中");

        kill_tree(pid).expect("taskkill 应成功");
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                exited = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(exited, "被 taskkill /T /F 后进程应在 3 秒内退出");
        assert!(!process_alive(pid), "tasklist 不应再看到该 pid");
    }

    #[test]
    fn stderr_fatal_only_matches_fatal_level() {
        let fatal = r#"{"level":"fatal","code":"DNS_RESOLVE_FAILED","message":"lookup nope: no such host"}"#;
        assert_eq!(
            parse_stderr_fatal(fatal),
            Some((
                "DNS_RESOLVE_FAILED".to_string(),
                "lookup nope: no such host".to_string()
            ))
        );
        assert_eq!(parse_stderr_fatal(r#"{"level":"info","code":"X","message":"y"}"#), None);
        assert_eq!(parse_stderr_fatal("plain log line"), None);
    }
}
