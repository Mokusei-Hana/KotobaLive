use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// Windows 10 Server 2022 / Windows 11 minimum build supporting
/// `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`.
/// Consumer Windows 10 22H2 is Build 19045 (< 20348) and does not support it.
pub const MIN_PROCESS_LOOPBACK_BUILD: u32 = 20348;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioCaptureCapabilities {
    pub os_build: u32,
    pub supports_process_loopback: bool,
    pub fallback_notice: Option<String>,
}

pub fn process_loopback_fallback_notice(os_build: Option<u32>) -> String {
    match os_build {
        Some(build) if build < MIN_PROCESS_LOOPBACK_BUILD => format!(
            "当前 Windows 版本（Build {build}）不支持单应用进程回环（需要 Build {MIN_PROCESS_LOOPBACK_BUILD} 及以上，如 Windows 11）。确认后可降级为「整机系统音频回环」，但捕获范围将扩展为所选输出设备的全部系统音频。"
        ),
        _ => "单应用进程音频捕获未能启动。确认后可降级为「整机系统音频回环」，捕获范围将扩展为所选输出设备的全部系统音频。".to_string(),
    }
}

pub fn evaluate_capabilities(os_build: u32) -> AudioCaptureCapabilities {
    let supports_process_loopback = os_build >= MIN_PROCESS_LOOPBACK_BUILD;
    let fallback_notice = if supports_process_loopback {
        None
    } else {
        Some(process_loopback_fallback_notice(Some(os_build)))
    };

    AudioCaptureCapabilities {
        os_build,
        supports_process_loopback,
        fallback_notice,
    }
}

/// Explicitly rejects `ProcessLoopback` on unsupported OS builds without ever
/// silently falling back to whole-system loopback.
pub fn ensure_process_loopback_supported(capabilities: &AudioCaptureCapabilities) -> AppResult<()> {
    if capabilities.supports_process_loopback {
        return Ok(());
    }

    let notice = capabilities
        .fallback_notice
        .clone()
        .unwrap_or_else(|| process_loopback_fallback_notice(Some(capabilities.os_build)));

    Err(AppError::ProcessLoopbackUnsupported {
        os_build: capabilities.os_build,
        reason: format!(
            "Windows Build {} 低于单应用进程回环最低要求（Build {}）",
            capabilities.os_build, MIN_PROCESS_LOOPBACK_BUILD
        ),
        fallback_notice: notice,
    })
}

pub fn detect_capabilities() -> AudioCaptureCapabilities {
    let (_, _, build) = detect_os_info();
    evaluate_capabilities(build.unwrap_or(0))
}

#[cfg(target_os = "windows")]
pub fn detect_os_info() -> (String, String, Option<u32>) {
    #[repr(C)]
    struct OsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(lp_version_information: *mut OsVersionInfoW) -> i32;
    }

    let mut info = OsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };

    // SAFETY: `info` is initialized with its exact byte size as required by `RtlGetVersion`.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status == 0 {
        let name = if info.dw_major_version == 10 && info.dw_build_number >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        let version = format!(
            "{}.{}.{}",
            info.dw_major_version, info.dw_minor_version, info.dw_build_number
        );
        (name.to_string(), version, Some(info.dw_build_number))
    } else {
        ("Windows".to_string(), "unknown".to_string(), None)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn detect_os_info() -> (String, String, Option<u32>) {
    (
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.to_string(),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win10_22h2_is_rejected_without_silent_fallback() {
        let caps = evaluate_capabilities(19045);
        assert_eq!(caps.os_build, 19045);
        assert!(!caps.supports_process_loopback);
        let notice = caps.fallback_notice.as_deref().unwrap_or("");
        assert!(notice.contains("19045"));
        assert!(notice.contains("整机系统音频回环"));

        let err = ensure_process_loopback_supported(&caps).unwrap_err();
        match err {
            AppError::ProcessLoopbackUnsupported {
                os_build,
                fallback_notice,
                ..
            } => {
                assert_eq!(os_build, 19045);
                assert!(fallback_notice.contains("全部系统音频"));
            }
            other => panic!("expected ProcessLoopbackUnsupported, got {other:?}"),
        }
    }

    #[test]
    fn build_boundary_20347_vs_20348() {
        assert!(!evaluate_capabilities(20347).supports_process_loopback);

        let caps_20348 = evaluate_capabilities(20348);
        assert!(caps_20348.supports_process_loopback);
        assert!(caps_20348.fallback_notice.is_none());
        assert!(ensure_process_loopback_supported(&caps_20348).is_ok());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn rtl_get_version_returns_valid_windows_build() {
        let caps = detect_capabilities();
        assert!(caps.os_build >= 10240, "unexpected build {}", caps.os_build);
    }
}
