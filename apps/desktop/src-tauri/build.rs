//! 构建脚本：调用 `tauri_build`，并处理两个“干净检出即可编译”的前置问题。
//!
//! 1) `tauri.conf.json` 冻结了 `bundle.externalBin = ["binaries/netprobe"]`（tech-spec §3.2.1），
//!    但 `tauri-build` 的 `copy_binaries` 在文件不存在时会以
//!    `resource path ... doesn't exist` 直接失败，导致干净检出上连 `cargo check` 都跑不起来。
//!    → 文件缺失时只对**本次构建脚本**做一次 merge-patch（RFC 7396：null = 删除键），
//!      把 `externalBin` 临时去掉；`tauri.conf.json` 保持契约原样，打包时放好真实 exe 即恢复。
//!
//! 2) `tauri-build` 在 Windows 目标上要求一个 `.ico` 生成 exe 资源（缺省路径 `icons/icon.ico`），
//!    而本仓库 M2-A 阶段不打算入库图标文件（任务卡要求“不要往仓库塞图标文件”）。
//!    → 图标缺失时在 `OUT_DIR` 里生成一个 16×16 占位 ico（不进仓库、不进 git）传给
//!      `WindowsAttributes::window_icon_path`；后续 M2-B 提供正式图标后自动走官方路径。

use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let binaries_dir = manifest_dir.join("binaries");
    println!("cargo:rerun-if-changed={}", binaries_dir.display());

    if std::env::var_os("TAURI_CONFIG").is_none() && !sidecar_binary_exists(&binaries_dir) {
        println!(
            "cargo:warning=binaries/netprobe-<triple>.exe 不存在，本次构建临时忽略 bundle.externalBin（仅影响打包；开发态请先跑 scripts/build-sidecar.ps1）"
        );
        std::env::set_var("TAURI_CONFIG", r#"{"bundle":{"externalBin":null}}"#);
    }

    let mut attributes = tauri_build::Attributes::new();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let official_icon = manifest_dir.join("icons").join("icon.ico");
        if !official_icon.is_file() {
            if let Some(generated) = write_placeholder_icon() {
                println!(
                    "cargo:warning=icons/icon.ico 不存在，已生成 16x16 占位图标用于 Windows 资源（仅落 target/，不进仓库）"
                );
                attributes = attributes.windows_attributes(
                    tauri_build::WindowsAttributes::new().window_icon_path(generated),
                );
            }
        }
    }

    if let Err(err) = tauri_build::try_build(attributes) {
        // 与 tauri_build::build() 行为一致：打印完整错误并以非 0 退出，让 cargo 停下。
        println!("{err:#}");
        std::process::exit(1);
    }
}

/// 任一平台三元组的 `netprobe-*.exe` 存在即算已注入（M2-A 只关心 Windows x64）。
fn sidecar_binary_exists(binaries_dir: &Path) -> bool {
    let entries = match std::fs::read_dir(binaries_dir) {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_string();
        name.starts_with("netprobe-") && name.ends_with(".exe")
    })
}

/// 在 `OUT_DIR` 写一个最小合法 ICO（单张 16×16、32bpp、未压缩 BMP 体）。
fn write_placeholder_icon() -> Option<PathBuf> {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").ok()?);
    let path = out_dir.join("netqualitycheck-placeholder.ico");
    std::fs::write(&path, placeholder_ico_bytes()).ok()?;
    Some(path)
}

fn placeholder_ico_bytes() -> Vec<u8> {
    const W: u32 = 16;
    const H: u32 = 16;
    let xor_size = W * H * 4;
    let and_row = ((W + 31) / 32) * 4;
    let and_size = and_row * H;
    let dib_size = 40 + xor_size + and_size;

    let mut out: Vec<u8> = Vec::with_capacity(22 + dib_size as usize);
    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1
                                                // ICONDIRENTRY
    out.push(W as u8);
    out.push(H as u8);
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&dib_size.to_le_bytes()); // bytes in resource
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset
                                                 // BITMAPINFOHEADER
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(W as i32).to_le_bytes());
    out.extend_from_slice(&((H * 2) as i32).to_le_bytes()); // 高度包含 AND 掩码
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(xor_size + and_size).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // 分辨率与调色板字段清零
                                       // XOR 位图（自下而上，BGRA）：深蓝实心方块
    for _ in 0..(W * H) {
        out.extend_from_slice(&[0xED, 0x80, 0x2F, 0xFF]);
    }
    // AND 掩码（全 0：不透明区域交由 alpha 通道决定）
    out.extend(std::iter::repeat(0u8).take(and_size as usize));
    out
}
