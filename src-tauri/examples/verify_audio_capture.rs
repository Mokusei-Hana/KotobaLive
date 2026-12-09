use std::env;
use std::f32::consts::TAU;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavSpec, WavWriter};
use kotobalive_lib::audio::{
    create_audio_capture, AudioEventSink, AudioLevelEvent, AudioRuntimeStatus, AudioSourceMode,
    TARGET_SAMPLE_RATE,
};

struct RecordingSink {
    level_events: AtomicUsize,
    status_events: Mutex<Vec<AudioRuntimeStatus>>,
    max_rms: Mutex<f32>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            level_events: AtomicUsize::new(0),
            status_events: Mutex::new(Vec::new()),
            max_rms: Mutex::new(0.0),
        }
    }
}

impl AudioEventSink for RecordingSink {
    fn on_level(&self, level: AudioLevelEvent) {
        self.level_events.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut m) = self.max_rms.lock() {
            if level.rms > *m {
                *m = level.rms;
            }
        }
    }

    fn on_status(&self, status: AudioRuntimeStatus) {
        if let Ok(mut list) = self.status_events.lock() {
            list.push(status);
        }
    }
}

#[cfg(target_os = "windows")]
fn process_cpu_time_ms() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn ft_to_ms(ft: FILETIME) -> f64 {
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        ticks as f64 / 10_000.0
    }

    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok.is_ok() {
        ft_to_ms(kernel) + ft_to_ms(user)
    } else {
        0.0
    }
}

#[cfg(not(target_os = "windows"))]
fn process_cpu_time_ms() -> f64 {
    0.0
}

#[cfg(target_os = "windows")]
struct ProcessExitWatcher(windows::Win32::Foundation::HANDLE);

#[cfg(target_os = "windows")]
impl ProcessExitWatcher {
    fn open(pid: u32) -> Result<Self, String> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

        // SAFETY: Read-only synchronization handle to observe target process exit.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
            .map_err(|e| format!("OpenProcess(SYNCHRONIZE, pid={pid}) failed: {e}"))?;
        Ok(Self(handle))
    }

    fn has_exited(&self) -> Result<bool, String> {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;

        // SAFETY: `self.0` is a live process handle owned by `Self` until `Drop`.
        let res = unsafe { WaitForSingleObject(self.0, 0) };
        if res == WAIT_OBJECT_0 {
            Ok(true)
        } else if res == WAIT_TIMEOUT {
            Ok(false)
        } else {
            Err(format!("WaitForSingleObject failed with code 0x{:08x}", res.0))
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ProcessExitWatcher {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;

        // SAFETY: Closes the handle acquired in `Self::open` exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[cfg(not(target_os = "windows"))]
struct ProcessExitWatcher;

#[cfg(not(target_os = "windows"))]
impl ProcessExitWatcher {
    fn open(_pid: u32) -> Result<Self, String> {
        Err("watch_exit requires Windows".to_string())
    }

    fn has_exited(&self) -> Result<bool, String> {
        Err("watch_exit requires Windows".to_string())
    }
}

/// Goertzel single-frequency DFT magnitude for checking tone presence & isolation.
fn tone_magnitude(samples: &[f32], sample_rate: u32, target_hz: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let k = (0.5 + (samples.len() as f32 * target_hz) / sample_rate as f32).floor();
    let omega = TAU * k / samples.len() as f32;
    let coeff = 2.0 * omega.cos();
    let mut q1 = 0.0_f64;
    let mut q2 = 0.0_f64;
    for &s in samples {
        let q0 = coeff as f64 * q1 - q2 + s as f64;
        q2 = q1;
        q1 = q0;
    }
    let power = (q1 * q1 + q2 * q2 - q1 * q2 * coeff as f64).max(0.0);
    (power.sqrt() as f32) / (samples.len() as f32 * 0.5)
}

fn write_wav(path: &PathBuf, samples: &[f32]) -> Result<(), String> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        writer.write_sample(v).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = arg_value(&args, "--mode").unwrap_or_else(|| "inspect".to_string());

    let sink = Arc::new(RecordingSink::new());
    let capture = create_audio_capture(sink.clone());

    match mode.as_str() {
        "inspect" => {
            let caps = capture.capabilities();
            println!("Capabilities: {caps:?}");
            match capture.list_output_devices() {
                Ok(devs) => {
                    println!("Output devices ({}):", devs.len());
                    for d in devs {
                        println!(
                            "  - {} [default={}] id={}",
                            d.name, d.is_default, d.id
                        );
                    }
                }
                Err(e) => println!("Output devices error: {e}"),
            }
            match capture.list_input_devices() {
                Ok(devs) => {
                    println!("Input devices ({}):", devs.len());
                    for d in devs {
                        println!(
                            "  - {} [default={}] id={}",
                            d.name, d.is_default, d.id
                        );
                    }
                }
                Err(e) => println!("Input devices error: {e}"),
            }
            match capture.list_processes() {
                Ok(procs) => {
                    println!("Audio processes ({}):", procs.len());
                    for p in procs {
                        println!(
                            "  - PID {:>6} [active={:<5}] {} ({})",
                            p.pid, p.is_active, p.display_name, p.process_name
                        );
                    }
                }
                Err(e) => println!("Processes error: {e}"),
            }
        }
        "record" => {
            let source_kind = arg_value(&args, "--source").unwrap_or_else(|| "system".to_string());
            let seconds: u64 = arg_value(&args, "--seconds")
                .and_then(|s| s.parse().ok())
                .unwrap_or(5);
            let out_path = arg_value(&args, "--out").map(PathBuf::from);
            let device_id = arg_value(&args, "--device-id");
            let pid: Option<u32> = arg_value(&args, "--pid").and_then(|s| s.parse().ok());
            let check_hz: Option<f32> = arg_value(&args, "--check-hz").and_then(|s| s.parse().ok());
            let reject_hz: Option<f32> =
                arg_value(&args, "--reject-hz").and_then(|s| s.parse().ok());

            let source = match source_kind.as_str() {
                "system" => AudioSourceMode::SystemDevice { device_id },
                "mic" => AudioSourceMode::Microphone { device_id },
                "process" => AudioSourceMode::ProcessLoopback {
                    pid: pid.expect("--pid is required when --source process"),
                    window_hwnd: None,
                },
                other => panic!("unknown --source {other}"),
            };

            let mut sub = capture.subscribe_pcm();
            let status = capture
                .start_capture(source, false)
                .expect("start_capture failed");
            println!("Started: {status:?}");

            let cpu_start = process_cpu_time_ms();
            let wall_start = Instant::now();
            let deadline = wall_start + Duration::from_secs(seconds);
            let mut recorded: Vec<f32> = Vec::with_capacity(TARGET_SAMPLE_RATE as usize * seconds as usize);
            let mut chunks = 0usize;
            let mut lagged_chunks = 0u64;
            let mut closed_early = false;

            while Instant::now() < deadline {
                match sub.try_recv() {
                    Ok(chunk) => {
                        chunks += 1;
                        recorded.extend_from_slice(&chunk.samples);
                    }
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                        closed_early = true;
                        eprintln!(
                            "Warning: PCM broadcast channel closed early after {:.1}ms (expected {}s)",
                            wall_start.elapsed().as_secs_f64() * 1000.0,
                            seconds
                        );
                        break;
                    }
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(skipped)) => {
                        lagged_chunks += skipped;
                        eprintln!(
                            "Warning: PCM broadcast receiver lagged by {skipped} chunks (total lagged={lagged_chunks})"
                        );
                    }
                }
            }

            let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;
            let cpu_ms = process_cpu_time_ms() - cpu_start;
            let cpu_pct_single_core = (cpu_ms / wall_ms) * 100.0;
            let logical_cpus = thread::available_parallelism()
                .map(|n| n.get() as f64)
                .unwrap_or(1.0);
            let cpu_pct_total = cpu_pct_single_core / logical_cpus;

            let stopped = capture.stop_capture().expect("stop_capture failed");
            println!("Stopped: {stopped:?}");

            let sum_sq: f64 = recorded.iter().map(|&s| (s as f64) * (s as f64)).sum();
            let rms = if recorded.is_empty() {
                0.0
            } else {
                (sum_sq / recorded.len() as f64).sqrt() as f32
            };
            let peak = recorded
                .iter()
                .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
            let effective_sr = recorded.len() as f64 / (wall_ms / 1000.0);

            println!(
                "Summary: chunks={chunks} lagged_chunks={lagged_chunks} closed_early={closed_early} samples={} effective_sr={effective_sr:.1}Hz rms={rms:.5} peak={peak:.5} level_events={} cpu_ms={cpu_ms:.1} wall_ms={wall_ms:.1} cpu_total={cpu_pct_total:.3}% (1-core={cpu_pct_single_core:.2}%)",
                recorded.len(),
                sink.level_events.load(Ordering::Relaxed)
            );

            if let Some(hz) = check_hz {
                let mag = tone_magnitude(&recorded, TARGET_SAMPLE_RATE, hz);
                println!("Tone @{hz}Hz magnitude = {mag:.5}");
            }
            if let Some(hz) = reject_hz {
                let mag = tone_magnitude(&recorded, TARGET_SAMPLE_RATE, hz);
                println!("Rejected tone @{hz}Hz magnitude = {mag:.5}");
            }

            if let Some(path) = out_path {
                write_wav(&path, &recorded).expect("write_wav failed");
                println!("Saved WAV: {}", path.display());
            }

            if lagged_chunks > 0 || closed_early {
                eprintln!(
                    "FAILED: incomplete capture (lagged_chunks={lagged_chunks}, closed_early={closed_early})"
                );
                std::process::exit(1);
            }
        }
        "watch_exit" => {
            let pid: u32 = arg_value(&args, "--pid")
                .and_then(|s| s.parse().ok())
                .expect("--pid is required");
            let wait_secs: u64 = arg_value(&args, "--wait")
                .and_then(|s| s.parse().ok())
                .unwrap_or(10);

            let watcher = match ProcessExitWatcher::open(pid) {
                Ok(w) => w,
                Err(err) => {
                    eprintln!("FAILED: unable to monitor target PID {pid}: {err}");
                    std::process::exit(1);
                }
            };

            let status = capture
                .start_capture(
                    AudioSourceMode::ProcessLoopback {
                        pid,
                        window_hwnd: None,
                    },
                    false,
                )
                .expect("start_capture failed");
            println!("Watching PID {pid}: {status:?}");

            let start = Instant::now();
            let mut exited_at: Option<Instant> = None;
            loop {
                let exited = match watcher.has_exited() {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = capture.stop_capture();
                        eprintln!("FAILED: process wait check failed for PID {pid}: {err}");
                        std::process::exit(1);
                    }
                };
                if exited && exited_at.is_none() {
                    exited_at = Some(Instant::now());
                    println!(
                        "Target PID {pid} exited after {:.0}ms; waiting up to {wait_secs}s for capture auto-stop",
                        start.elapsed().as_secs_f64() * 1000.0
                    );
                }

                if !capture.status().running {
                    // Re-check process exit to avoid a false failure if PID exited right before this read.
                    let exited_now = exited_at.is_some()
                        || watcher.has_exited().unwrap_or(false);
                    if !exited_now {
                        eprintln!(
                            "FAILED: capture stopped unexpectedly while target PID {pid} is still alive; status={:?}",
                            capture.status()
                        );
                        std::process::exit(1);
                    }
                    let after_exit_ms = exited_at
                        .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                        .unwrap_or(0.0);
                    println!(
                        "Auto-stopped {:.0}ms after PID {pid} exit (total {:.0}ms); status={:?}",
                        after_exit_ms,
                        start.elapsed().as_secs_f64() * 1000.0,
                        capture.status()
                    );
                    let events = sink.status_events.lock().unwrap();
                    println!("Total status events emitted: {}", events.len());
                    return;
                }

                if let Some(exit_instant) = exited_at {
                    if exit_instant.elapsed() >= Duration::from_secs(wait_secs) {
                        let _ = capture.stop_capture();
                        eprintln!(
                            "FAILED: capture did not auto-stop within {wait_secs}s after target PID {pid} exited"
                        );
                        std::process::exit(1);
                    }
                }

                thread::sleep(Duration::from_millis(25));
            }
        }
        "stress" => {
            let rounds: usize = arg_value(&args, "--rounds")
                .and_then(|s| s.parse().ok())
                .unwrap_or(12);
            let caps = capture.capabilities();
            let explicit_pid: Option<u32> = arg_value(&args, "--pid").and_then(|s| s.parse().ok());
            let pid = if caps.supports_process_loopback {
                explicit_pid.or_else(|| {
                    capture
                        .list_processes()
                        .ok()
                        .and_then(|procs| procs.first().map(|p| p.pid))
                })
            } else {
                None
            };
            let has_mic = capture
                .list_input_devices()
                .map(|d| !d.is_empty())
                .unwrap_or(false);

            let mut sources: Vec<AudioSourceMode> = vec![AudioSourceMode::SystemDevice {
                device_id: None,
            }];
            let mut source_labels = vec!["SystemDevice"];
            if let Some(p) = pid {
                sources.push(AudioSourceMode::ProcessLoopback {
                    pid: p,
                    window_hwnd: None,
                });
                source_labels.push("ProcessLoopback");
            } else if !caps.supports_process_loopback {
                println!(
                    "Note: OS Build {} does not support ProcessLoopback; skipping process source in stress",
                    caps.os_build
                );
            } else {
                println!(
                    "Note: no audio process found; stress covers available devices only (pass --pid to include ProcessLoopback)"
                );
            }
            if has_mic {
                sources.push(AudioSourceMode::Microphone { device_id: None });
                source_labels.push("Microphone");
            }

            println!(
                "Running {rounds} switch/start/stop rounds across [{}]...",
                source_labels.join(", ")
            );
            let start = Instant::now();
            for i in 0..rounds {
                let src = sources[i % sources.len()].clone();
                let st = capture
                    .start_capture(src.clone(), false)
                    .unwrap_or_else(|e| panic!("round {i} start {src:?} failed: {e}"));
                assert!(st.running, "round {i} expected running=true");
                thread::sleep(Duration::from_millis(80));
                if i % 2 == 1 {
                    let stopped = capture
                        .stop_capture()
                        .unwrap_or_else(|e| panic!("round {i} stop failed: {e}"));
                    assert!(!stopped.running, "round {i} expected running=false");
                }
            }
            let final_status = capture.stop_capture().expect("final stop failed");
            assert!(!final_status.running);
            println!(
                "Stress passed: {rounds} rounds completed cleanly in {:.2}s (status events={})",
                start.elapsed().as_secs_f64(),
                sink.status_events.lock().unwrap().len()
            );
        }
        other => panic!("unknown --mode {other}"),
    }
}
