use std::path::Path;
use std::sync::Once;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use whisper_rs::{WhisperContext, WhisperContextParameters, WhisperState};

use crate::config::LocalComputeBackend;
use crate::error::{AppError, AppResult};

static WHISPER_LOGGING_INIT: Once = Once::new();

const MIN_CUDA_COMPUTE_CAPABILITY: (i32, i32) = (7, 5);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveBackendInfo {
    pub requested: String, // "auto" | "cuda" | "vulkan" | "cpu"
    pub active: String,    // "cuda" | "vulkan" | "cpu"
    pub device_name: String,
    pub fallback_reason: Option<String>,
}

/// Hardware & runtime probe snapshot used to decide which Whisper backend can safely run.
#[derive(Debug, Clone)]
pub struct BackendProbe {
    pub cpu_name: String,
    pub compiled_cuda: bool,
    pub compiled_vulkan: bool,
    pub cuda_runtime_available: bool,
    pub cuda_device_name: Option<String>,
    pub cuda_unavailable_reason: Option<String>,
    pub vulkan_runtime_available: bool,
    pub vulkan_device_index: Option<i32>,
    pub vulkan_device_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BackendDecision {
    pub use_gpu: bool,
    pub gpu_device: i32,
    pub info: ActiveBackendInfo,
}

impl BackendProbe {
    /// Probes the current machine for CPU identity and available CUDA/Vulkan runtimes
    /// without statically failing when GPU drivers are missing.
    pub fn detect() -> Self {
        let force_no_gpu = std::env::var("KOTOBALIVE_SIMULATE_NO_GPU")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));

        let cpu_name = detect_cpu_name();
        let compiled_cuda = cfg!(feature = "asr-cuda");
        let compiled_vulkan = cfg!(feature = "asr-vulkan");

        if force_no_gpu {
            return Self {
                cpu_name,
                compiled_cuda,
                compiled_vulkan,
                cuda_runtime_available: false,
                cuda_device_name: None,
                cuda_unavailable_reason: None,
                vulkan_runtime_available: false,
                vulkan_device_index: None,
                vulkan_device_name: None,
            };
        }

        let (cuda_runtime_available, cuda_device_name, cuda_unavailable_reason) =
            probe_cuda_runtime(compiled_cuda);
        let (vulkan_runtime_available, vulkan_device_index, vulkan_device_name) =
            probe_vulkan_runtime();

        Self {
            cpu_name,
            compiled_cuda: compiled_cuda || crate::releases::installed().is_some(),
            compiled_vulkan,
            cuda_runtime_available,
            cuda_device_name,
            cuda_unavailable_reason,
            vulkan_runtime_available,
            vulkan_device_index,
            vulkan_device_name,
        }
    }
}

pub fn parse_backend_preference(preference: &str) -> AppResult<LocalComputeBackend> {
    match preference.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(LocalComputeBackend::Auto),
        "cuda" => Ok(LocalComputeBackend::Cuda),
        "vulkan" => Ok(LocalComputeBackend::Vulkan),
        "cpu" => Ok(LocalComputeBackend::Cpu),
        other => Err(AppError::InvalidInput(format!(
            "Unsupported ASR backend preference '{other}', expected auto|cuda|vulkan|cpu"
        ))),
    }
}

pub fn backend_to_str(backend: LocalComputeBackend) -> &'static str {
    match backend {
        LocalComputeBackend::Auto => "auto",
        LocalComputeBackend::Cuda => "cuda",
        LocalComputeBackend::Vulkan => "vulkan",
        LocalComputeBackend::Cpu => "cpu",
    }
}

/// Resolves the desired backend preference against compile-time features and live runtime
/// hardware probes, always producing a safe CPU fallback plan when GPU is unavailable.
pub fn resolve_backend(preference: LocalComputeBackend, probe: &BackendProbe) -> BackendDecision {
    let requested = backend_to_str(preference).to_string();

    match preference {
        LocalComputeBackend::Cpu => BackendDecision {
            use_gpu: false,
            gpu_device: 0,
            info: ActiveBackendInfo {
                requested,
                active: "cpu".to_string(),
                device_name: probe.cpu_name.clone(),
                fallback_reason: None,
            },
        },
        LocalComputeBackend::Cuda => {
            if !probe.compiled_cuda {
                return cpu_fallback(
                    requested,
                    &probe.cpu_name,
                    "未安装兼容的 CUDA 组件，已自动回退至 CPU",
                );
            }
            if !probe.cuda_runtime_available {
                let reason = probe
                    .cuda_unavailable_reason
                    .as_deref()
                    .unwrap_or("未检测到可用的 NVIDIA CUDA 驱动或运行库，已自动回退至 CPU");
                return cpu_fallback(requested, &probe.cpu_name, reason);
            }
            BackendDecision {
                use_gpu: true,
                gpu_device: 0,
                info: ActiveBackendInfo {
                    requested,
                    active: "cuda".to_string(),
                    device_name: probe
                        .cuda_device_name
                        .clone()
                        .unwrap_or_else(|| "NVIDIA CUDA GPU".to_string()),
                    fallback_reason: None,
                },
            }
        }
        LocalComputeBackend::Vulkan => {
            if !probe.compiled_vulkan {
                return cpu_fallback(
                    requested,
                    &probe.cpu_name,
                    "当前构建未启用 Vulkan 加速后端（asr-vulkan），已自动回退至 CPU",
                );
            }
            if !probe.vulkan_runtime_available {
                return cpu_fallback(
                    requested,
                    &probe.cpu_name,
                    "未检测到满足 Vulkan 1.2+ 要求的 GPU 运行时或设备，已自动回退至 CPU",
                );
            }
            // In `whisper.cpp`, `gpu_device` indexes a combined global GPU list where CUDA
            // devices precede Vulkan devices when both features are compiled simultaneously.
            if probe.compiled_cuda && probe.cuda_runtime_available {
                return cpu_fallback(
                    requested,
                    &probe.cpu_name,
                    "当前构建同时编入了 CUDA 与 Vulkan 后端，无法单独指定 Vulkan 设备索引，已安全回退至 CPU",
                );
            }
            BackendDecision {
                use_gpu: true,
                gpu_device: probe.vulkan_device_index.unwrap_or(0),
                info: ActiveBackendInfo {
                    requested,
                    active: "vulkan".to_string(),
                    device_name: probe
                        .vulkan_device_name
                        .clone()
                        .unwrap_or_else(|| "Vulkan GPU".to_string()),
                    fallback_reason: None,
                },
            }
        }
        LocalComputeBackend::Auto => {
            if probe.compiled_cuda && probe.cuda_runtime_available {
                return BackendDecision {
                    use_gpu: true,
                    gpu_device: 0,
                    info: ActiveBackendInfo {
                        requested,
                        active: "cuda".to_string(),
                        device_name: probe
                            .cuda_device_name
                            .clone()
                            .unwrap_or_else(|| "NVIDIA CUDA GPU".to_string()),
                        fallback_reason: None,
                    },
                };
            }
            if probe.compiled_vulkan && probe.vulkan_runtime_available {
                return BackendDecision {
                    use_gpu: true,
                    gpu_device: probe.vulkan_device_index.unwrap_or(0),
                    info: ActiveBackendInfo {
                        requested,
                        active: "vulkan".to_string(),
                        device_name: probe
                            .vulkan_device_name
                            .clone()
                            .unwrap_or_else(|| "Vulkan GPU".to_string()),
                        fallback_reason: None,
                    },
                };
            }

            let reason = if probe.compiled_cuda && probe.cuda_unavailable_reason.is_some() {
                probe.cuda_unavailable_reason.clone()
            } else if probe.compiled_cuda || probe.compiled_vulkan {
                Some("未检测到可用的 GPU 推理设备或运行库，已自动回退至 CPU".to_string())
            } else {
                None
            };
            BackendDecision {
                use_gpu: false,
                gpu_device: 0,
                info: ActiveBackendInfo {
                    requested,
                    active: "cpu".to_string(),
                    device_name: probe.cpu_name.clone(),
                    fallback_reason: reason,
                },
            }
        }
    }
}

fn cpu_fallback(requested: String, cpu_name: &str, reason: &str) -> BackendDecision {
    BackendDecision {
        use_gpu: false,
        gpu_device: 0,
        info: ActiveBackendInfo {
            requested,
            active: "cpu".to_string(),
            device_name: cpu_name.to_string(),
            fallback_reason: Some(reason.to_string()),
        },
    }
}

pub fn install_whisper_logging() {
    WHISPER_LOGGING_INIT.call_once(|| {
        whisper_rs::install_logging_hooks();
    });
}

/// Ensures statically compiled GPU backends will not trigger a Windows delay-load SEH
/// exception inside `ggml_backend_registry` when the corresponding GPU runtime DLL is
/// physically missing from the machine.
///
/// Note: For CUDA builds, `ggml-cuda` only requires the delay-loaded CUDA runtime/cuBLAS DLLs
/// (`cudart`/`cublas`/`cublasLt`) to safely probe `cudaGetDeviceCount()` and fall back to CPU;
/// absence of `nvcuda.dll` (no NVIDIA driver) does NOT crash and must NOT block CPU execution.
fn ensure_compiled_backend_dlls_safe() -> AppResult<()> {
    #[cfg(feature = "asr-vulkan")]
    {
        if !can_load_dll("vulkan-1.dll") {
            return Err(AppError::Asr(
                "当前二进制启用了 Vulkan 加速特性（asr-vulkan），但系统缺少 vulkan-1.dll；请安装显卡驱动或使用默认 CPU 兼容版构建"
                    .to_string(),
            ));
        }
        if !is_vulkan_1_2_or_newer() {
            return Err(AppError::Asr(
                "当前系统 Vulkan 运行时版本低于 1.2，无法安全初始化 ggml-vulkan；请更新显卡驱动或使用默认 CPU 兼容版构建"
                    .to_string(),
            ));
        }
    }

    #[cfg(feature = "asr-cuda")]
    {
        let missing = missing_compiled_cuda_runtime_dlls();
        if !missing.is_empty() {
            return Err(AppError::Asr(format!(
                "当前二进制启用了 CUDA 加速特性（asr-cuda），但缺少对应的 CUDA 运行库 DLL（{}）；请安装匹配版本的 CUDA Runtime 或使用默认 CPU 兼容版构建",
                missing.join(", ")
            )));
        }
    }

    Ok(())
}

/// Loads BOTH `WhisperContext` and `WhisperState` with the resolved backend, automatically
/// falling back to CPU if GPU context initialization OR KV-cache/state allocation fails
/// (e.g. VRAM OOM or driver error) before reporting startup success.
pub fn load_whisper_context_with_fallback(
    model_path: &Path,
    preference: LocalComputeBackend,
    probe: &BackendProbe,
) -> AppResult<(WhisperContext, WhisperState, ActiveBackendInfo)> {
    install_whisper_logging();
    ensure_compiled_backend_dlls_safe()?;

    let path_str = model_path.to_str().ok_or_else(|| {
        AppError::InvalidInput(format!(
            "Whisper model path is not valid UTF-8: {}",
            model_path.display()
        ))
    })?;
    if !model_path.is_file() {
        return Err(AppError::NotFound(format!(
            "Whisper model file not found: {}",
            model_path.display()
        )));
    }

    let mut decision = resolve_backend(preference, probe);
    // This API returns an in-process context. External CUDA sessions use Engine::load.
    if decision.info.active == "cuda" && !cfg!(feature = "asr-cuda") {
        decision = cpu_fallback(decision.info.requested, &probe.cpu_name, "进程内推理使用 CPU");
    }

    if decision.use_gpu {
        let mut gpu_params = WhisperContextParameters::new();
        gpu_params.use_gpu(true);
        gpu_params.gpu_device(decision.gpu_device);
        gpu_params.flash_attn(false);

        let gpu_attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ctx = WhisperContext::new_with_params(path_str, gpu_params)?;
            let state = ctx.create_state()?;
            Ok::<_, whisper_rs::WhisperError>((ctx, state))
        }));

        match gpu_attempt {
            Ok(Ok((ctx, state))) => {
                info!(
                    backend = %decision.info.active,
                    device = %decision.info.device_name,
                    model = %model_path.display(),
                    "Loaded Whisper context and state on GPU backend"
                );
                return Ok((ctx, state, decision.info));
            }
            Ok(Err(err)) => {
                warn!(
                    attempted_backend = %decision.info.active,
                    error = %err,
                    "GPU Whisper context/state initialization failed; falling back to CPU"
                );
                return load_cpu_fallback(
                    path_str,
                    decision.info.requested,
                    &probe.cpu_name,
                    format!(
                        "{} 初始化或显存分配失败（{err}），已自动回退至 CPU",
                        decision.info.active.to_uppercase()
                    ),
                );
            }
            Err(_) => {
                warn!(
                    attempted_backend = %decision.info.active,
                    "GPU Whisper initialization panicked; falling back to CPU"
                );
                return load_cpu_fallback(
                    path_str,
                    decision.info.requested,
                    &probe.cpu_name,
                    format!(
                        "{} 初始化异常，已自动回退至 CPU",
                        decision.info.active.to_uppercase()
                    ),
                );
            }
        }
    }

    let mut cpu_params = WhisperContextParameters::new();
    cpu_params.use_gpu(false);
    let ctx = WhisperContext::new_with_params(path_str, cpu_params).map_err(|err| {
        AppError::Asr(format!(
            "Failed to load Whisper model '{}' on CPU: {err}",
            model_path.display()
        ))
    })?;
    let state = ctx.create_state().map_err(|err| {
        AppError::Asr(format!(
            "Failed to allocate Whisper state on CPU for '{}': {err}",
            model_path.display()
        ))
    })?;

    info!(
        backend = %decision.info.active,
        device = %decision.info.device_name,
        fallback = ?decision.info.fallback_reason,
        model = %model_path.display(),
        "Loaded Whisper model on CPU"
    );

    Ok((ctx, state, decision.info))
}

fn load_cpu_fallback(
    path_str: &str,
    requested: String,
    cpu_name: &str,
    reason: String,
) -> AppResult<(WhisperContext, WhisperState, ActiveBackendInfo)> {
    let mut cpu_params = WhisperContextParameters::new();
    cpu_params.use_gpu(false);
    let ctx = WhisperContext::new_with_params(path_str, cpu_params).map_err(|err| {
        AppError::Asr(format!(
            "Failed to load Whisper model '{path_str}' after CPU fallback: {err}"
        ))
    })?;
    let state = ctx.create_state().map_err(|err| {
        AppError::Asr(format!(
            "Failed to allocate Whisper state for '{path_str}' after CPU fallback: {err}"
        ))
    })?;

    Ok((
        ctx,
        state,
        ActiveBackendInfo {
            requested,
            active: "cpu".to_string(),
            device_name: cpu_name.to_string(),
            fallback_reason: Some(reason),
        },
    ))
}

#[cfg(target_os = "windows")]
fn can_load_dll(dll_name: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = OsStr::new(dll_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        match LoadLibraryW(PCWSTR(wide.as_ptr())) {
            Ok(module) => {
                let _ = FreeLibrary(module);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn can_load_dll(_dll_name: &str) -> bool {
    false
}

/// Checks via dynamic `vulkan-1.dll` symbol lookup whether the Vulkan loader supports
/// API version >= 1.2 (required by `ggml-vulkan` to avoid `GGML_ABORT` on old drivers).
#[cfg(target_os = "windows")]
fn is_vulkan_1_2_or_newer() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const VK_API_VERSION_1_2: u32 = (1 << 22) | (2 << 12);

    let wide: Vec<u16> = OsStr::new("vulkan-1.dll")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(module) = LoadLibraryW(PCWSTR(wide.as_ptr())) else {
            return false;
        };
        let proc = GetProcAddress(module, PCSTR(c"vkEnumerateInstanceVersion".as_ptr().cast()));
        let ok = if let Some(raw_fn) = proc {
            type VkEnumerateInstanceVersion = unsafe extern "system" fn(*mut u32) -> i32;
            let func: VkEnumerateInstanceVersion = std::mem::transmute(raw_fn);
            let mut version: u32 = 0;
            func(&mut version) == 0 && version >= VK_API_VERSION_1_2
        } else {
            // `vkEnumerateInstanceVersion` was introduced in Vulkan 1.1; absence means 1.0.
            false
        };
        let _ = FreeLibrary(module);
        ok
    }
}

#[cfg(not(target_os = "windows"))]
fn is_vulkan_1_2_or_newer() -> bool {
    false
}

fn compiled_cuda_delayload_dlls() -> Vec<&'static str> {
    if let Some(raw) = option_env!("KOTOBALIVE_CUDA_DELAYLOAD_DLLS") {
        let parsed: Vec<&'static str> = raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    vec!["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"]
}

fn missing_compiled_cuda_runtime_dlls() -> Vec<&'static str> {
    compiled_cuda_delayload_dlls()
        .into_iter()
        .filter(|dll| !can_load_dll(dll))
        .collect()
}

#[derive(Debug, Clone)]
struct CudaDriverDeviceInfo {
    device_name: String,
    compute_capability: (i32, i32),
}

fn is_supported_cuda_compute_capability(major: i32, minor: i32) -> bool {
    (major, minor) >= MIN_CUDA_COMPUTE_CAPABILITY
}

/// Dynamically probes `nvcuda.dll` via CUDA Driver API (`cuInit`, `cuDeviceGetCount`,
/// `cuDeviceGet`, `cuDeviceGetAttribute`, `cuDeviceGetName`) to confirm device 0 is usable,
/// inspect its compute capability, and retrieve its real name.
#[cfg(target_os = "windows")]
fn probe_cuda_device_via_driver() -> Option<CudaDriverDeviceInfo> {
    use std::ffi::{CStr, OsStr};
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR: c_int = 75;
    const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR: c_int = 76;

    let wide: Vec<u16> = OsStr::new("nvcuda.dll")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let Ok(module) = LoadLibraryW(PCWSTR(wide.as_ptr())) else {
            return None;
        };

        let result = (|| -> Option<CudaDriverDeviceInfo> {
            type CuInit = unsafe extern "system" fn(c_uint) -> c_int;
            type CuDeviceGetCount = unsafe extern "system" fn(*mut c_int) -> c_int;
            type CuDeviceGet = unsafe extern "system" fn(*mut c_int, c_int) -> c_int;
            type CuDeviceGetName = unsafe extern "system" fn(*mut c_char, c_int, c_int) -> c_int;
            type CuDeviceGetAttribute =
                unsafe extern "system" fn(*mut c_int, c_int, c_int) -> c_int;

            let cu_init: CuInit = std::mem::transmute(GetProcAddress(
                module,
                PCSTR(c"cuInit".as_ptr().cast()),
            )?);
            let cu_device_get_count: CuDeviceGetCount = std::mem::transmute(GetProcAddress(
                module,
                PCSTR(c"cuDeviceGetCount".as_ptr().cast()),
            )?);
            let cu_device_get: CuDeviceGet = std::mem::transmute(GetProcAddress(
                module,
                PCSTR(c"cuDeviceGet".as_ptr().cast()),
            )?);
            let cu_device_get_name: CuDeviceGetName = std::mem::transmute(GetProcAddress(
                module,
                PCSTR(c"cuDeviceGetName".as_ptr().cast()),
            )?);
            let cu_device_get_attribute: CuDeviceGetAttribute = std::mem::transmute(
                GetProcAddress(module, PCSTR(c"cuDeviceGetAttribute".as_ptr().cast()))?,
            );

            if cu_init(0) != 0 {
                return None;
            }
            let mut count: c_int = 0;
            if cu_device_get_count(&mut count) != 0 || count <= 0 {
                return None;
            }
            let mut dev: c_int = 0;
            if cu_device_get(&mut dev, 0) != 0 {
                return None;
            }

            let mut major: c_int = 0;
            let mut minor: c_int = 0;
            if cu_device_get_attribute(
                &mut major,
                CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR,
                dev,
            ) != 0
                || cu_device_get_attribute(
                    &mut minor,
                    CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR,
                    dev,
                ) != 0
            {
                return None;
            }

            let mut device_name = "NVIDIA CUDA GPU".to_string();
            let mut name_buf = [0 as c_char; 256];
            if cu_device_get_name(name_buf.as_mut_ptr(), name_buf.len() as c_int, dev) == 0 {
                name_buf[255] = 0;
                if let Ok(name) = CStr::from_ptr(name_buf.as_ptr()).to_str() {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        device_name = trimmed.to_string();
                    }
                }
            }

            Some(CudaDriverDeviceInfo {
                device_name,
                compute_capability: (major, minor),
            })
        })();

        let _ = FreeLibrary(module);
        result
    }
}

#[cfg(not(target_os = "windows"))]
fn probe_cuda_device_via_driver() -> Option<CudaDriverDeviceInfo> {
    None
}

fn probe_cuda_runtime(compiled_cuda: bool) -> (bool, Option<String>, Option<String>) {
    let Some(device) = probe_cuda_device_via_driver() else {
        return (false, None, None);
    };
    let (major, minor) = device.compute_capability;
    if !is_supported_cuda_compute_capability(major, minor) {
        let reason = format!(
            "检测到 NVIDIA GPU（{}，计算能力 {}.{}），低于当前 CUDA 构建最低要求（{}.{} / RTX 20 系列及以上），已自动回退至 CPU",
            device.device_name,
            major,
            minor,
            MIN_CUDA_COMPUTE_CAPABILITY.0,
            MIN_CUDA_COMPUTE_CAPABILITY.1
        );
        warn!(
            device = %device.device_name,
            compute_capability_major = major,
            compute_capability_minor = minor,
            "Skipping unsupported CUDA GPU compute capability"
        );
        return (false, Some(device.device_name), Some(reason));
    }
    if compiled_cuda && !missing_compiled_cuda_runtime_dlls().is_empty() {
        return (false, Some(device.device_name), None);
    }
    (true, Some(device.device_name), None)
}

fn probe_vulkan_runtime() -> (bool, Option<i32>, Option<String>) {
    if !can_load_dll("vulkan-1.dll") || !is_vulkan_1_2_or_newer() {
        return (false, None, None);
    }

    #[cfg(feature = "asr-vulkan")]
    {
        let devices = std::panic::catch_unwind(whisper_rs::vulkan::list_devices).unwrap_or_default();
        if let Some(best) = devices.into_iter().max_by_key(|dev| dev.vram.total) {
            return (true, Some(best.id as i32), Some(best.name));
        }
        return (false, None, None);
    }

    #[cfg(not(feature = "asr-vulkan"))]
    {
        let gpu_name = detect_gpu_name_from_registry(false);
        (true, Some(0), gpu_name)
    }
}

#[cfg(target_os = "windows")]
fn detect_cpu_name() -> String {
    read_registry_string(
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "CPU".to_string())
}

#[cfg(not(target_os = "windows"))]
fn detect_cpu_name() -> String {
    "CPU".to_string()
}

#[cfg(target_os = "windows")]
fn detect_gpu_name_from_registry(nvidia_only: bool) -> Option<String> {
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut fallback_gpu = None;

    for idx in 0..8 {
        let subkey = format!(r"{base}\{idx:04}");
        let Some(desc) = read_registry_string(&subkey, "DriverDesc") else {
            continue;
        };
        let trimmed = desc.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("virtual") || lower.contains("basic display") {
            continue;
        }
        if lower.contains("nvidia") {
            return Some(trimmed);
        }
        if !nvidia_only && fallback_gpu.is_none() {
            fallback_gpu = Some(trimmed);
        }
    }

    fallback_gpu
}

#[cfg(not(target_os = "windows"))]
fn detect_gpu_name_from_registry(_nvidia_only: bool) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
fn read_registry_string(subkey: &str, value_name: &str) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    let subkey_w: Vec<u16> = OsStr::new(subkey)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let value_w: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut buf_bytes = 512u32;
    let mut buf = vec![0u16; (buf_bytes / 2) as usize];

    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut buf_bytes),
        )
    };
    if status.is_err() || buf_bytes < 2 {
        return None;
    }

    let len = (buf_bytes as usize / 2).min(buf.len());
    let slice = &buf[..len];
    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16(&slice[..nul_pos]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_probe(compiled_cuda: bool, compiled_vulkan: bool, has_gpu: bool) -> BackendProbe {
        BackendProbe {
            cpu_name: "AMD Ryzen 7 9800X3D".to_string(),
            compiled_cuda,
            compiled_vulkan,
            cuda_runtime_available: has_gpu,
            cuda_device_name: has_gpu.then(|| "NVIDIA GeForce RTX 4070 Ti SUPER".to_string()),
            cuda_unavailable_reason: None,
            vulkan_runtime_available: has_gpu,
            vulkan_device_index: has_gpu.then_some(0),
            vulkan_device_name: has_gpu.then(|| "NVIDIA GeForce RTX 4070 Ti SUPER".to_string()),
        }
    }

    #[test]
    fn resolves_auto_gpu_and_graceful_cpu_fallbacks() {
        let cpu_only = resolve_backend(LocalComputeBackend::Cpu, &sample_probe(false, false, false));
        assert!(!cpu_only.use_gpu);
        assert_eq!(cpu_only.info.active, "cpu");
        assert!(cpu_only.info.fallback_reason.is_none());

        let vk_ok = resolve_backend(LocalComputeBackend::Auto, &sample_probe(false, true, true));
        assert!(vk_ok.use_gpu);
        assert_eq!(vk_ok.info.active, "vulkan");
        assert_eq!(vk_ok.info.device_name, "NVIDIA GeForce RTX 4070 Ti SUPER");
        assert!(vk_ok.info.fallback_reason.is_none());

        let cuda_fallback =
            resolve_backend(LocalComputeBackend::Cuda, &sample_probe(true, false, false));
        assert!(!cuda_fallback.use_gpu);
        assert_eq!(cuda_fallback.info.requested, "cuda");
        assert_eq!(cuda_fallback.info.active, "cpu");
        assert_eq!(cuda_fallback.info.device_name, "AMD Ryzen 7 9800X3D");
        assert!(cuda_fallback.info.fallback_reason.is_some());

        let auto_cuda = resolve_backend(LocalComputeBackend::Auto, &sample_probe(true, true, true));
        assert!(auto_cuda.use_gpu);
        assert_eq!(auto_cuda.info.active, "cuda");

        // Dual CUDA+Vulkan build cannot safely target Vulkan via local index while CUDA is present.
        let dual_vk = resolve_backend(LocalComputeBackend::Vulkan, &sample_probe(true, true, true));
        assert!(!dual_vk.use_gpu);
        assert_eq!(dual_vk.info.active, "cpu");
        assert!(dual_vk.info.fallback_reason.is_some());
    }

    #[test]
    fn enforces_minimum_cuda_compute_capability_and_reports_clear_fallback() {
        assert!(!is_supported_cuda_compute_capability(6, 1));
        assert!(!is_supported_cuda_compute_capability(7, 0));
        assert!(is_supported_cuda_compute_capability(7, 5));
        assert!(is_supported_cuda_compute_capability(8, 6));
        assert!(is_supported_cuda_compute_capability(8, 9));

        let mut old_gpu_probe = sample_probe(true, false, false);
        old_gpu_probe.cuda_device_name = Some("NVIDIA GeForce GTX 1080 Ti".to_string());
        old_gpu_probe.cuda_unavailable_reason = Some(
            "检测到 NVIDIA GPU（NVIDIA GeForce GTX 1080 Ti，计算能力 6.1），低于当前 CUDA 构建最低要求（7.5 / RTX 20 系列及以上），已自动回退至 CPU"
                .to_string(),
        );

        let auto_decision = resolve_backend(LocalComputeBackend::Auto, &old_gpu_probe);
        assert!(!auto_decision.use_gpu);
        assert_eq!(auto_decision.info.active, "cpu");
        assert!(auto_decision
            .info
            .fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("6.1") && r.contains("7.5")));

        let cuda_decision = resolve_backend(LocalComputeBackend::Cuda, &old_gpu_probe);
        assert!(!cuda_decision.use_gpu);
        assert_eq!(cuda_decision.info.active, "cpu");
        assert!(cuda_decision
            .info
            .fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("GTX 1080 Ti")));
    }
}
