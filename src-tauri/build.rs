use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=target/cuda-pin.txt");
    if let Ok(pin) = std::fs::read_to_string("target/cuda-pin.txt") {
        println!("cargo:rustc-env=CUDA_PIN={}", pin.trim());
    }
    configure_gpu_delayload();
    stage_msvc_runtime_dlls();
    tauri_build::try_build(
        tauri_build::Attributes::new().windows_attributes(
            tauri_build::WindowsAttributes::new().window_icon_path("icons/icon.ico"),
        ),
    )
    .expect("failed to run tauri-build");
}

/// On Windows MSVC builds with optional GPU features enabled, mark GPU runtime DLLs
/// as delay-loaded so the executable still launches cleanly (zero missing-DLL dialog)
/// on machines without Vulkan or CUDA drivers and falls back to CPU at runtime.
fn configure_gpu_delayload() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows-msvc") {
        return;
    }

    let need_delayimp = cfg!(any(feature = "asr-vulkan", feature = "asr-cuda"));

    #[cfg(feature = "asr-vulkan")]
    {
        println!("cargo:rustc-link-arg=/DELAYLOAD:vulkan-1.dll");
    }

    #[cfg(feature = "asr-cuda")]
    {
        println!("cargo:rerun-if-env-changed=CUDA_PATH");
        println!("cargo:rustc-link-arg=/DELAYLOAD:nvcuda.dll");
        let mut cuda_dlls = vec![
            "cudart64_12.dll".to_string(),
            "cublas64_12.dll".to_string(),
            "cublasLt64_12.dll".to_string(),
        ];

        // Match the exact CUDA toolkit major version installed in CUDA_PATH if available.
        if let Ok(cuda_path) = std::env::var("CUDA_PATH") {
            let bin_dir = PathBuf::from(cuda_path).join("bin");
            if bin_dir.is_dir() {
                println!("cargo:rerun-if-changed={}", bin_dir.display());
            }
            if let Ok(entries) = std::fs::read_dir(&bin_dir) {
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
                    discovered.sort();
                    discovered.dedup();
                    cuda_dlls = discovered;
                }
            }
        }

        println!(
            "cargo:rustc-env=KOTOBALIVE_CUDA_DELAYLOAD_DLLS={}",
            cuda_dlls.join(";")
        );
        for dll in cuda_dlls {
            println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
        }
    }

    if need_delayimp {
        println!("cargo:rustc-link-lib=delayimp");
    }
}

/// Stages Microsoft Visual C++ Redistributable x64 CRT DLLs into `src-tauri/vc-runtime/`
/// for app-local deployment alongside `KotobaLive.exe` (NSIS current-user installer,
/// MSI, and Portable ZIP), ensuring clean Windows hosts without pre-installed VC++
/// 2015-2022 Redistributable never fail to load `MSVCP140.dll`.
fn stage_msvc_runtime_dlls() {
    const REQUIRED_DLLS: &[&str] = &["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];
    const OPTIONAL_DLLS: &[&str] = &[
        "msvcp140_1.dll",
        "msvcp140_2.dll",
        "msvcp140_atomic_wait.dll",
        "msvcp140_codecvt_ids.dll",
        "vcruntime140_threads.dll",
        "concrt140.dll",
    ];

    println!("cargo:rerun-if-env-changed=VCToolsRedistDir");
    println!("cargo:rerun-if-env-changed=VCToolsInstallDir");
    println!("cargo:rerun-if-env-changed=VCToolsVersion");
    println!("cargo:rerun-if-env-changed=VCINSTALLDIR");

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"),
    );
    let stage_dir = manifest_dir.join("vc-runtime");
    std::fs::create_dir_all(&stage_dir)
        .expect("failed to create src-tauri/vc-runtime staging directory");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows-msvc") {
        return;
    }

    let is_release = std::env::var("PROFILE").as_deref() == Ok("release");
    let Some(crt_dir) = find_msvc_x64_crt_dir() else {
        let msg = "Could not locate Visual Studio x64 Microsoft.VC*.CRT redistributable directory; \
                   install the 'Desktop development with C++' / VC++ Redistributable component in Visual Studio";
        if is_release {
            panic!("{msg}");
        } else {
            println!("cargo:warning={msg}");
            return;
        }
    };

    for &dll in REQUIRED_DLLS {
        let src = crt_dir.join(dll);
        if !src.is_file() {
            let msg = format!("Required VC++ redistributable DLL not found: {}", src.display());
            if is_release {
                panic!("{msg}");
            } else {
                println!("cargo:warning={msg}");
                continue;
            }
        }
        copy_if_changed(&src, &stage_dir.join(dll));
    }

    for &dll in OPTIONAL_DLLS {
        let src = crt_dir.join(dll);
        if src.is_file() {
            copy_if_changed(&src, &stage_dir.join(dll));
        }
    }
}

fn copy_if_changed(src: &Path, dst: &Path) {
    let src_bytes = std::fs::read(src)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", src.display()));
    if let Ok(dst_bytes) = std::fs::read(dst) {
        if dst_bytes == src_bytes {
            return;
        }
    }
    std::fs::write(dst, src_bytes)
        .unwrap_or_else(|e| panic!("failed to stage {}: {e}", dst.display()));
}

fn find_msvc_x64_crt_dir() -> Option<PathBuf> {
    let preferred_ver = std::env::var("VCToolsVersion").ok();

    if let Ok(redist_dir) = std::env::var("VCToolsRedistDir") {
        if let Some(found) = find_crt_under_x64(&PathBuf::from(redist_dir)) {
            return Some(found);
        }
    }

    if let Ok(vc_install) = std::env::var("VCINSTALLDIR") {
        let redist_root = PathBuf::from(vc_install).join("Redist").join("MSVC");
        if let Some(found) = find_best_crt_in_redist_root(&redist_root, preferred_ver.as_deref()) {
            return Some(found);
        }
    }

    if let Ok(vc_tools) = std::env::var("VCToolsInstallDir") {
        // `<VS>\VC\Tools\MSVC\<ver>\` -> walk up 3 levels to `<VS>\VC`
        let tools_path = PathBuf::from(vc_tools);
        if let Some(vc_dir) = tools_path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("VC")))
        {
            let redist_root = vc_dir.join("Redist").join("MSVC");
            if let Some(found) =
                find_best_crt_in_redist_root(&redist_root, preferred_ver.as_deref())
            {
                return Some(found);
            }
        }
    }

    if let Some(vs_path) = query_vswhere_install_path() {
        let redist_root = vs_path.join("VC").join("Redist").join("MSVC");
        if let Some(found) = find_best_crt_in_redist_root(&redist_root, preferred_ver.as_deref()) {
            return Some(found);
        }
    }

    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        let Ok(pf) = std::env::var(env_key) else {
            continue;
        };
        let vs_base = PathBuf::from(pf).join("Microsoft Visual Studio");
        let Ok(years) = std::fs::read_dir(vs_base) else {
            continue;
        };
        let mut year_dirs: Vec<PathBuf> = years
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        year_dirs.sort_by(|a, b| b.cmp(a));
        for year_dir in year_dirs {
            let Ok(editions) = std::fs::read_dir(year_dir) else {
                continue;
            };
            for edition in editions.flatten() {
                let redist_root = edition.path().join("VC").join("Redist").join("MSVC");
                if let Some(found) =
                    find_best_crt_in_redist_root(&redist_root, preferred_ver.as_deref())
                {
                    return Some(found);
                }
            }
        }
    }

    None
}

fn query_vswhere_install_path() -> Option<PathBuf> {
    let pf86 = std::env::var("ProgramFiles(x86)").ok()?;
    let vswhere = PathBuf::from(pf86)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let output = std::process::Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let path = PathBuf::from(first);
    path.is_dir().then_some(path)
}

fn find_best_crt_in_redist_root(
    redist_root: &Path,
    preferred_ver: Option<&str>,
) -> Option<PathBuf> {
    let entries = std::fs::read_dir(redist_root).ok()?;
    let preferred_prefix = preferred_ver.and_then(|v| {
        let mut parts = v.split('.');
        Some(format!("{}.{}.", parts.next()?, parts.next()?))
    });

    let mut candidates: Vec<(bool, Vec<u64>, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let ver_nums: Vec<u64> = name
            .split('.')
            .filter_map(|p| p.parse::<u64>().ok())
            .collect();
        if ver_nums.is_empty() {
            continue;
        }
        if let Some(crt_dir) = find_crt_under_x64(&path) {
            let matches_preferred = preferred_prefix
                .as_deref()
                .is_some_and(|prefix| name.starts_with(prefix));
            candidates.push((matches_preferred, ver_nums, crt_dir));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    candidates.into_iter().next().map(|(_, _, dir)| dir)
}

fn find_crt_under_x64(redist_ver_dir: &Path) -> Option<PathBuf> {
    let x64_dir = redist_ver_dir.join("x64");
    let entries = std::fs::read_dir(x64_dir).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name().is_some_and(|n| {
                    let lower = n.to_string_lossy().to_ascii_lowercase();
                    lower.starts_with("microsoft.vc") && lower.ends_with(".crt")
                })
                && p.join("msvcp140.dll").is_file()
                && p.join("vcruntime140.dll").is_file()
                && p.join("vcruntime140_1.dll").is_file()
        })
        .collect();
    dirs.sort_by(|a, b| b.cmp(a));
    dirs.into_iter().next()
}
