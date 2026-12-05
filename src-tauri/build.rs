fn main() {
    configure_gpu_delayload();
    tauri_build::build()
}

/// On Windows MSVC builds with optional GPU features enabled, mark GPU runtime DLLs
/// as delay-loaded so the executable still launches cleanly (zero missing-DLL dialog)
/// on machines without Vulkan or CUDA drivers and falls back to CPU at runtime.
fn configure_gpu_delayload() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows-msvc") {
        return;
    }

    #[allow(unused_mut)]
    let mut need_delayimp = false;

    #[cfg(feature = "asr-vulkan")]
    {
        println!("cargo:rustc-link-arg=/DELAYLOAD:vulkan-1.dll");
        need_delayimp = true;
    }

    #[cfg(feature = "asr-cuda")]
    {
        println!("cargo:rustc-link-arg=/DELAYLOAD:nvcuda.dll");
        let mut cuda_dlls = vec![
            "cudart64_12.dll".to_string(),
            "cublas64_12.dll".to_string(),
            "cublasLt64_12.dll".to_string(),
        ];

        // Match the exact CUDA toolkit major version installed in CUDA_PATH if available.
        if let Ok(cuda_path) = std::env::var("CUDA_PATH") {
            let bin_dir = std::path::PathBuf::from(cuda_path).join("bin");
            if let Ok(entries) = std::fs::read_dir(bin_dir) {
                let mut discovered = Vec::new();
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let lower = name.to_ascii_lowercase();
                    if lower.ends_with(".dll")
                        && (lower.starts_with("cudart64_")
                            || lower.starts_with("cublas64_")
                            || lower.starts_with("cublaslt64_"))
                    {
                        discovered.push(name);
                    }
                }
                if !discovered.is_empty() {
                    cuda_dlls = discovered;
                }
            }
        }

        for dll in cuda_dlls {
            println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
        }
        need_delayimp = true;
    }

    if need_delayimp {
        println!("cargo:rustc-link-lib=delayimp");
    }
}
