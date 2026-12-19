use crate::{
    error::{AppError, AppResult},
    AppState,
};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
};

fn redact(line: &str, data: &Path) -> String {
    let lower = line.to_ascii_lowercase();
    if [
        "authorization",
        "api_key",
        "api-key",
        "bearer ",
        "token=",
        "password",
        "://",
    ]
    .iter()
    .any(|x| lower.contains(x))
    {
        return format!(
            "{} [已隐藏含链接或凭据的记录]",
            line.split_whitespace()
                .next()
                .filter(|s| s.starts_with("20") && s.ends_with('Z'))
                .unwrap_or("")
        );
    }
    let mut result = line.replace(data.to_string_lossy().as_ref(), "<data>");
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        result = result.replace(profile.to_string_lossy().as_ref(), "<user>");
    }
    result
}

fn export(dir: &Path, data: &Path, dest: &Path, portable: bool) -> AppResult<()> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("kotobalive.log.")
            && entry.file_type()?.is_file()
        {
            files.push(entry.path());
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(AppError::NotFound("暂无可导出的应用日志".into()));
    }
    let mut out = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    writeln!(
        out,
        "KotobaLive {} · {} · portable={portable} · UTC",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    )?;
    let mut writer = std::io::BufWriter::new(&mut out);
    for path in files.iter().rev().take(3) {
        writeln!(
            writer,
            "\n--- {} ---",
            path.file_name().unwrap().to_string_lossy()
        )?;
        for line in BufReader::new(fs::File::open(path)?).lines() {
            writeln!(writer, "{}", redact(&line?, data))?;
        }
    }
    writer.flush()?;
    drop(writer);
    out.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

#[tauri::command]
pub async fn export_logs(state: tauri::State<'_, AppState>) -> AppResult<bool> {
    let name = format!(
        "KotobaLive-{}.txt",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    let Some(dest) = crate::commands::dialog_pick_save_file(Some(name), Some("txt".into())).await?
    else {
        return Ok(false);
    };
    let dest = std::path::PathBuf::from(dest);
    if !dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
    {
        return Err(AppError::InvalidInput("请保存为 .txt 文件".into()));
    }
    let dir = state.paths.logs_dir.clone();
    let data = state.paths.data_dir.clone();
    let portable = state.paths.is_portable;
    tokio::task::spawn_blocking(move || export(&dir, &data, &dest, portable))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
    Ok(true)
}

#[tauri::command]
pub fn open_issue(state: tauri::State<'_, AppState>) -> AppResult<()> {
    let mode = if state.paths.is_portable {
        "便携版"
    } else {
        "安装版"
    };
    let body = format!("## 环境\nKotobaLive {} · {} · {mode}\n\n## 问题描述及发生时间\n\n## 复现步骤\n1. \n\n## 预期与实际结果\n\n## 相关日志\n<!-- 请检查隐私信息后再手动附加日志 -->", env!("CARGO_PKG_VERSION"), std::env::consts::OS);
    let mut url = url::Url::parse(&format!("{}/issues/new", crate::releases::REPO)).unwrap();
    url.query_pairs_mut().append_pair("body", &body);
    #[cfg(windows)]
    {
        use windows::{
            core::HSTRING,
            Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        };
        let result = unsafe {
            ShellExecuteW(
                None,
                windows::core::w!("open"),
                &HSTRING::from(url.as_str()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return Err(AppError::Internal(
                "无法打开 GitHub，请检查默认浏览器".into(),
            ));
        }
    }
    #[cfg(not(windows))]
    std::process::Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    })
    .arg(url.as_str())
    .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_recent_logs() -> AppResult<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        for i in 1..=4 {
            fs::write(
                dir.join(format!("kotobalive.log.2026-12-0{i}")),
                format!(
                    "CUDA {i} {} os error 5\nAuthorization: secret",
                    dir.display()
                ),
            )?;
        }
        let dest = dir.join("report.txt");
        export(dir, dir, &dest, false)?;
        let text = fs::read_to_string(dest)?;
        assert!(text.contains("CUDA 4 <data> os error 5"));
        assert!(!text.contains("secret") && !text.contains("CUDA 1"));
        Ok(())
    }
}
