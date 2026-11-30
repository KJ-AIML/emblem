//! Build script for `apps/emblem`.
//!
//! On Windows targets, converts the repository's single committed `assets/Emblem.icns` into a
//! multi-size PNG-encoded `emblem.ico` (32, 64, 128, 256 px) and compiles a Win32 resource object
//! containing `ICON` (ID 1) and `VERSIONINFO` (no `RT_MANIFEST`, which `gpui_windows` already
//! embeds) so Windows Explorer, Start Menu shortcuts, and Task Manager show Emblem's icon and
//! version metadata. Zero extra crates, zero `unsafe`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// `(icns_tag, ico_dim)` pairs included in `emblem.ico` (`0` encodes 256 px per the ICO spec).
const ICO_CHUNKS: [(&[u8; 4], u8); 4] =
    [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic08", 0)];

fn main() -> ExitCode {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../assets/Emblem.icns");
    println!("cargo::rerun-if-env-changed=EMBLEM_RC_PATH");
    println!("cargo::rerun-if-env-changed=WindowsSdkDir");
    println!("cargo::rerun-if-env-changed=WindowsSDKVersion");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return ExitCode::SUCCESS;
    }

    match embed_windows_resources() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("emblem build.rs: {why}");
            ExitCode::FAILURE
        }
    }
}

fn embed_windows_resources() -> Result<(), String> {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .map_err(|e| format!("CARGO_MANIFEST_DIR: {e}"))?;
    let out_dir = env::var("OUT_DIR")
        .map(PathBuf::from)
        .map_err(|e| format!("OUT_DIR: {e}"))?;

    let icns_path = manifest_dir.join("../../assets/Emblem.icns");
    let icns_bytes =
        fs::read(&icns_path).map_err(|e| format!("read {}: {e}", icns_path.display()))?;
    let ico_bytes = build_ico(&icns_bytes)?;

    let ico_path = out_dir.join("emblem.ico");
    fs::write(&ico_path, ico_bytes).map_err(|e| format!("write {}: {e}", ico_path.display()))?;

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let major = env_u16("CARGO_PKG_VERSION_MAJOR");
    let minor = env_u16("CARGO_PKG_VERSION_MINOR");
    let patch = env_u16("CARGO_PKG_VERSION_PATCH");

    let rc_text = render_rc(&version, major, minor, patch);
    let rc_path = out_dir.join("emblem.rc");
    fs::write(&rc_path, rc_text).map_err(|e| format!("write {}: {e}", rc_path.display()))?;

    let Some(rc_exe) = find_rc_exe() else {
        if env::consts::OS != "windows" {
            println!(
                "cargo::warning=rc.exe not found on non-Windows host; skipping Windows icon and version resources"
            );
            return Ok(());
        }
        return Err(
            "could not find Windows SDK rc.exe (install Windows 10/11 SDK or set EMBLEM_RC_PATH)"
                .to_owned(),
        );
    };

    let res_path = out_dir.join("emblem.res");
    let output = Command::new(&rc_exe)
        .current_dir(&out_dir)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .map_err(|e| format!("run {}: {e}", rc_exe.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "{} failed ({}): {}{}",
            rc_exe.display(),
            output.status,
            stdout.trim(),
            stderr.trim()
        ));
    }

    println!("cargo::rustc-link-arg-bin=emblem={}", res_path.display());
    Ok(())
}

fn env_u16(key: &str) -> u16 {
    env::var(key)
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0)
}

/// Extracts the raw PNG payload for `tag` from an Apple `.icns` blob.
fn extract_icns_png<'a>(icns: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    if icns.len() < 8 || &icns[..4] != b"icns" {
        return None;
    }
    let mut offset = 8_usize;
    while offset.checked_add(8)? <= icns.len() {
        let chunk_tag = &icns[offset..offset + 4];
        let size_bytes: [u8; 4] = icns[offset + 4..offset + 8].try_into().ok()?;
        let size = usize::try_from(u32::from_be_bytes(size_bytes)).ok()?;
        if size < 8 {
            return None;
        }
        let end = offset.checked_add(size)?;
        if end > icns.len() {
            return None;
        }
        if chunk_tag == tag {
            let payload = &icns[offset + 8..end];
            return payload.starts_with(PNG_MAGIC).then_some(payload);
        }
        offset = end;
    }
    None
}

/// Encodes selected PNG chunks from `icns` into a Vista+ PNG-compressed `.ico` file.
fn build_ico(icns: &[u8]) -> Result<Vec<u8>, String> {
    let mut entries: Vec<(u8, &[u8])> = Vec::new();
    for (tag, dim) in ICO_CHUNKS {
        if let Some(png) = extract_icns_png(icns, tag) {
            entries.push((dim, png));
        }
    }
    if entries.is_empty() {
        return Err("assets/Emblem.icns contains no PNG icon chunks".to_owned());
    }

    let count = u16::try_from(entries.len()).map_err(|_| "too many ICO entries".to_owned())?;
    let header_len = 6_usize
        .checked_add(
            entries
                .len()
                .checked_mul(16)
                .ok_or_else(|| "ICO directory overflow".to_owned())?,
        )
        .ok_or_else(|| "ICO header overflow".to_owned())?;

    let total_png: usize = entries
        .iter()
        .try_fold(0_usize, |acc, (_, p)| acc.checked_add(p.len()))
        .ok_or_else(|| "ICO payload overflow".to_owned())?;
    let total_len = header_len
        .checked_add(total_png)
        .ok_or_else(|| "ICO total size overflow".to_owned())?;

    let mut out = Vec::with_capacity(total_len);
    // ICONDIR: reserved (0), type (1 = icon), count
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_len;
    for &(dim, png) in &entries {
        let len_u32 = u32::try_from(png.len()).map_err(|_| "PNG chunk exceeds u32".to_owned())?;
        let off_u32 = u32::try_from(offset).map_err(|_| "ICO offset exceeds u32".to_owned())?;
        out.push(dim); // bWidth (0 means 256)
        out.push(dim); // bHeight (0 means 256)
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1_u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32_u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&len_u32.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&off_u32.to_le_bytes()); // dwImageOffset
        offset = offset
            .checked_add(png.len())
            .ok_or_else(|| "ICO offset overflow".to_owned())?;
    }
    for &(_, png) in &entries {
        out.extend_from_slice(png);
    }
    Ok(out)
}

/// Renders a header-free Win32 resource script with Emblem's icon and `VERSIONINFO` (and no
/// `RT_MANIFEST`, because `gpui_windows` embeds its own).
fn render_rc(version: &str, major: u16, minor: u16, patch: u16) -> String {
    let safe_version = version.replace('"', "");
    format!(
        r#"#pragma code_page(65001)

1 ICON "emblem.ico"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Emblem"
            VALUE "FileDescription", "Emblem Browser"
            VALUE "FileVersion", "{safe_version}"
            VALUE "InternalName", "emblem"
            VALUE "LegalCopyright", "MIT License"
            VALUE "OriginalFilename", "emblem.exe"
            VALUE "ProductName", "Emblem"
            VALUE "ProductVersion", "{safe_version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    )
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("EMBLEM_RC_PATH") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_order: [&str; 3] = match env::consts::ARCH {
        "aarch64" => ["arm64", "x64", "x86"],
        "x86" => ["x86", "x64", "arm64"],
        _ => ["x64", "arm64", "x86"],
    };

    if let Ok(sdk_dir) = env::var("WindowsSdkDir") {
        let bin = PathBuf::from(sdk_dir).join("bin");
        if let Ok(ver) = env::var("WindowsSDKVersion") {
            let ver_trimmed = ver.trim_end_matches(['\\', '/']);
            for arch in arch_order {
                let candidate = bin.join(ver_trimmed).join(arch).join("rc.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        if let Some(found) = latest_rc_in_sdk_bin(&bin, &arch_order) {
            return Some(found);
        }
    }

    let mut kit_roots = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(base) = env::var(env_key) {
            kit_roots.push(
                PathBuf::from(base)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    kit_roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    for bin in kit_roots {
        if let Some(found) = latest_rc_in_sdk_bin(&bin, &arch_order) {
            return Some(found);
        }
    }
    None
}

fn latest_rc_in_sdk_bin(bin: &Path, arch_order: &[&str]) -> Option<PathBuf> {
    let entries = fs::read_dir(bin).ok()?;
    let mut versions: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let parts: Option<Vec<u32>> = name.split('.').map(|p| p.parse::<u32>().ok()).collect();
        if let Some(nums) = parts
            && !nums.is_empty()
        {
            versions.push((nums, path));
        }
    }
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, dir) in versions {
        for arch in arch_order {
            let candidate = dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
