use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, OsString};
use std::mem::{size_of, ManuallyDrop};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, PROPERTYKEY, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, ActivateAudioInterfaceAsync,
    AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired, EDataFlow, ERole,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    DEVICE_STATE, DEVICE_STATE_ACTIVE, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject,
    IAgileObject_Impl, BLOB, CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, OpenProcess,
    QueryFullProcessImageNameW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows_core::{implement, w, Interface, Ref, BOOL, HRESULT, PCWSTR, PWSTR};

use crate::audio::capabilities::{
    detect_capabilities, ensure_process_loopback_supported, process_loopback_fallback_notice,
    AudioCaptureCapabilities,
};
use crate::audio::resampler::{
    decode_to_mono_f32, AudioInputFormat, AudioResampler, LevelAccumulator, SampleFormat,
};
use crate::audio::{
    AudioCapture, AudioChunk, AudioEventSink, AudioInputDevice, AudioLevelEvent, AudioOutputDevice,
    AudioProcessSession, AudioRuntimeStatus, AudioSourceMode, PcmSubscription,
    PCM_CHANNEL_CAPACITY,
};
use crate::error::{AppError, AppResult};

/// ~18Hz UI level meter cadence (within 15-20Hz budget).
const LEVEL_EMIT_INTERVAL: Duration = Duration::from_millis(55);
/// Timeout on WaitForMultipleObjects for event-driven streams so silence resets RMS cleanly.
const WAIT_TIMEOUT_MS: u32 = 100;
/// Polling wait interval for pre-Win10-1703 render loopback (which lacks event callback support).
const LEGACY_LOOPBACK_POLL_MS: u32 = 10;
/// Minimum Windows 10 build (1703 Creators Update) supporting event-driven render loopback.
const MIN_EVENT_DRIVEN_LOOPBACK_BUILD: u32 = 15063;
/// 50ms WASAPI shared buffer duration (in 100ns ticks) for render/capture endpoints.
const WASAPI_BUFFER_DURATION_HNS: i64 = 500_000;
/// Maximum wait for ActivateAudioInterfaceAsync completion.
const ACTIVATION_TIMEOUT_MS: u32 = 5_000;
/// Low-frequency liveness poll when `OpenProcess(PROCESS_SYNCHRONIZE)` is denied for elevated targets.
const ELEVATED_PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(1_500);
/// Periodic stream health probe on idle event-driven streams to detect service/endpoint failure.
const IDLE_HEALTH_PROBE_INTERVAL: Duration = Duration::from_millis(1_500);
/// Upper bound on WASAPI packets drained per outer loop iteration so stop/lifecycle events stay responsive.
const MAX_PACKETS_PER_DRAIN: usize = 32;

const ENDPOINT_CHANGE_NONE: u8 = 0;
const ENDPOINT_CHANGE_DEFAULT_SWITCHED: u8 = 1;
const ENDPOINT_CHANGE_INVALIDATED: u8 = 2;

struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    fn init_mta() -> AppResult<Self> {
        // SAFETY: Paired with `CoUninitialize` in Drop only when initialization succeeds.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { initialized: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { initialized: false })
        } else {
            Err(AppError::AudioCapture(format!(
                "COM initialization failed: {hr:?}"
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Matches successful `CoInitializeEx` on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 event and process synchronization handles can be signaled/closed across threads.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn create_event(manual_reset: bool) -> AppResult<Self> {
        // SAFETY: Valid parameters for unnamed Win32 event object.
        let handle = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) }
            .map_err(|err| AppError::AudioCapture(format!("CreateEventW failed: {err}")))?;
        Ok(Self(handle))
    }

    fn signal(&self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Handle is owned and valid while `OwnedHandle` is alive.
            unsafe {
                let _ = SetEvent(self.0);
            }
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Owned handle is closed once on drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct CoTaskMemGuard<T>(*mut T);

impl<T> Drop for CoTaskMemGuard<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Memory was allocated by COM via CoTaskMemAlloc.
            unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
        }
    }
}

struct MmcssGuard(Option<HANDLE>);

impl MmcssGuard {
    fn enter_pro_audio() -> Self {
        let mut task_index = 0u32;
        // SAFETY: Standard MMCSS call for real-time audio threads.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok();
        Self(handle)
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: Reverts characteristics registered on this thread.
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct LoopbackActivationHandler {
    done_event: Arc<OwnedHandle>,
}

impl IAgileObject_Impl for LoopbackActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for LoopbackActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        _activateoperation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows_core::Result<()> {
        self.done_event.signal();
        Ok(())
    }
}

/// Watches Windows endpoint hot-unplug and default-device transitions so default
/// loopback/microphone sources follow system switches and explicit endpoints report
/// disconnect immediately even during silence.
#[implement(IMMNotificationClient, IAgileObject)]
struct EndpointNotificationClient {
    flow: EDataFlow,
    follow_default: bool,
    bound_device_id: Arc<RwLock<String>>,
    change_kind: Arc<AtomicU8>,
    notify_event: Arc<OwnedHandle>,
}

impl IAgileObject_Impl for EndpointNotificationClient_Impl {}

impl EndpointNotificationClient {
    fn matches_bound(&self, pwstr_id: &PCWSTR) -> bool {
        let Ok(changed_id) = (unsafe { pwstr_id.to_string() }) else {
            return false;
        };
        let Ok(bound) = self.bound_device_id.read() else {
            return false;
        };
        bound.eq_ignore_ascii_case(&changed_id)
    }
}

impl IMMNotificationClient_Impl for EndpointNotificationClient_Impl {
    fn OnDeviceStateChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        dwnewstate: DEVICE_STATE,
    ) -> windows_core::Result<()> {
        if dwnewstate != DEVICE_STATE_ACTIVE && self.matches_bound(pwstrdeviceid) {
            let kind = if self.follow_default {
                ENDPOINT_CHANGE_DEFAULT_SWITCHED
            } else {
                ENDPOINT_CHANGE_INVALIDATED
            };
            self.change_kind.store(kind, Ordering::Release);
            self.notify_event.signal();
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        if self.matches_bound(pwstrdeviceid) {
            let kind = if self.follow_default {
                ENDPOINT_CHANGE_DEFAULT_SWITCHED
            } else {
                ENDPOINT_CHANGE_INVALIDATED
            };
            self.change_kind.store(kind, Ordering::Release);
            self.notify_event.signal();
        }
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows_core::Result<()> {
        if !self.follow_default || flow != self.flow {
            return Ok(());
        }
        let role_matches =
            role == eConsole || (self.flow == eCapture && role == eCommunications);
        if !role_matches {
            return Ok(());
        }
        // Always wake the capture worker and let it compare the live default endpoint ID
        // against its active `bound_device_id` to avoid A->B->A rebind race windows.
        self.change_kind
            .store(ENDPOINT_CHANGE_DEFAULT_SWITCHED, Ordering::Release);
        self.notify_event.signal();
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows_core::Result<()> {
        Ok(())
    }
}

struct EndpointWatcher {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
    bound_device_id: Arc<RwLock<String>>,
    change_kind: Arc<AtomicU8>,
    notify_event: Arc<OwnedHandle>,
}

impl EndpointWatcher {
    fn register(flow: EDataFlow, follow_default: bool, initial_device_id: String) -> AppResult<Self> {
        let enumerator = create_device_enumerator()?;
        let bound_device_id = Arc::new(RwLock::new(initial_device_id));
        let change_kind = Arc::new(AtomicU8::new(ENDPOINT_CHANGE_NONE));
        let notify_event = Arc::new(OwnedHandle::create_event(false)?);
        let client: IMMNotificationClient = EndpointNotificationClient {
            flow,
            follow_default,
            bound_device_id: bound_device_id.clone(),
            change_kind: change_kind.clone(),
            notify_event: notify_event.clone(),
        }
        .into();

        // SAFETY: Paired with `UnregisterEndpointNotificationCallback` in `Drop`.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.map_err(|e| {
            AppError::AudioCapture(format!(
                "RegisterEndpointNotificationCallback failed: {e}"
            ))
        })?;

        Ok(Self {
            enumerator,
            client,
            bound_device_id,
            change_kind,
            notify_event,
        })
    }

    fn update_bound_device(&self, new_id: String) {
        if let Ok(mut guard) = self.bound_device_id.write() {
            *guard = new_id;
        }
    }

    fn take_change(&self) -> u8 {
        self.change_kind.swap(ENDPOINT_CHANGE_NONE, Ordering::AcqRel)
    }

    fn event_handle(&self) -> HANDLE {
        self.notify_event.raw()
    }
}

impl Drop for EndpointWatcher {
    fn drop(&mut self) {
        // SAFETY: Unregisters the callback registered in `register`.
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}

struct ActiveCapture {
    stop_flag: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    join_handle: Option<JoinHandle<()>>,
}

struct CaptureRegistry {
    next_session_id: u64,
    current_session_id: u64,
    active: Option<ActiveCapture>,
    /// Join handles of self-exited workers retained so the controller always joins them cleanly.
    retired_handles: Vec<JoinHandle<()>>,
}

enum SinkNotification {
    Status(AudioRuntimeStatus),
    LevelAndStatus(AudioLevelEvent, AudioRuntimeStatus),
}

/// Single serialized commit point for all runtime status transitions and `audio:status`
/// emissions. State transitions are serialized under `commit_lock` and pushed in strict FIFO
/// commit order to a dedicated dispatcher thread so `sink.on_status` never runs while holding
/// `commit_lock`/`op_lock` and never stalls the Pro Audio capture thread.
struct StatusCoordinator {
    commit_lock: Mutex<()>,
    registry: Mutex<CaptureRegistry>,
    status: RwLock<AudioRuntimeStatus>,
    sink: Arc<dyn AudioEventSink>,
    notify_tx: mpsc::Sender<SinkNotification>,
}

impl StatusCoordinator {
    fn new(sink: Arc<dyn AudioEventSink>) -> Self {
        let (notify_tx, notify_rx) = mpsc::channel::<SinkNotification>();
        let dispatch_sink = sink.clone();
        let _ = thread::Builder::new()
            .name("kotobalive-audio-status".to_string())
            .spawn(move || {
                while let Ok(msg) = notify_rx.recv() {
                    match msg {
                        SinkNotification::Status(st) => dispatch_sink.on_status(st),
                        SinkNotification::LevelAndStatus(lvl, st) => {
                            dispatch_sink.on_level(lvl);
                            dispatch_sink.on_status(st);
                        }
                    }
                }
            });
        Self {
            commit_lock: Mutex::new(()),
            registry: Mutex::new(CaptureRegistry {
                next_session_id: 1,
                current_session_id: 0,
                active: None,
                retired_handles: Vec::new(),
            }),
            status: RwLock::new(AudioRuntimeStatus::default()),
            sink,
            notify_tx,
        }
    }

    fn allocate_session_id(&self) -> u64 {
        let mut reg = self.registry.lock().expect("capture registry poisoned");
        let id = reg.next_session_id;
        reg.next_session_id += 1;
        id
    }

    fn commit_started(
        &self,
        session_id: u64,
        active: ActiveCapture,
        runtime_status: AudioRuntimeStatus,
    ) {
        let _commit = self.commit_lock.lock().expect("status commit lock poisoned");
        {
            let mut reg = self.registry.lock().expect("capture registry poisoned");
            reg.current_session_id = session_id;
            reg.active = Some(active);
        }
        {
            let mut st = self.status.write().expect("audio status lock poisoned");
            *st = runtime_status.clone();
        }
        let _ = self
            .notify_tx
            .send(SinkNotification::Status(runtime_status));
    }

    /// Updates `target_label` when a default-following stream rebinds to a new default device.
    fn commit_target_rebound(&self, session_id: u64, new_label: String) {
        let _commit = self.commit_lock.lock().expect("status commit lock poisoned");
        let is_current = {
            let reg = self.registry.lock().expect("capture registry poisoned");
            reg.current_session_id == session_id
        };
        if !is_current {
            return;
        }
        let updated = {
            let mut st = self.status.write().expect("audio status lock poisoned");
            if !st.running {
                return;
            }
            st.target_label = Some(new_label);
            st.clone()
        };
        let _ = self.notify_tx.send(SinkNotification::Status(updated));
    }

    /// Commits an unexpected stop (target process exit or device removal) only if this
    /// worker is still the current session, preserving its `JoinHandle` for controller cleanup.
    fn commit_worker_interrupted(&self, session_id: u64, stop_flag: &AtomicBool, reason: &str) {
        let _commit = self.commit_lock.lock().expect("status commit lock poisoned");
        if stop_flag.load(Ordering::Acquire) {
            return;
        }
        let is_current = {
            let mut reg = self.registry.lock().expect("capture registry poisoned");
            if reg.current_session_id == session_id {
                reg.current_session_id = 0;
                if let Some(mut active) = reg.active.take() {
                    if let Some(handle) = active.join_handle.take() {
                        reg.retired_handles.push(handle);
                    }
                }
                true
            } else {
                false
            }
        };
        if is_current {
            let stopped = AudioRuntimeStatus::default();
            {
                let mut st = self.status.write().expect("audio status lock poisoned");
                *st = stopped.clone();
            }
            let _ = self.notify_tx.send(SinkNotification::LevelAndStatus(
                AudioLevelEvent {
                    rms: 0.0,
                    peak: 0.0,
                },
                stopped,
            ));
            info!(session_id, reason, "Capture interrupted and status notified");
        }
    }

    fn detach_active_and_retired(&self) -> (Option<ActiveCapture>, Vec<JoinHandle<()>>) {
        let _commit = self.commit_lock.lock().expect("status commit lock poisoned");
        let mut reg = self.registry.lock().expect("capture registry poisoned");
        reg.current_session_id = 0;
        if let Some(session) = reg.active.as_ref() {
            session.stop_flag.store(true, Ordering::Release);
        }
        let active = reg.active.take();
        let retired = std::mem::take(&mut reg.retired_handles);
        (active, retired)
    }

    fn commit_stopped(&self, emit_status: bool) -> AudioRuntimeStatus {
        let _commit = self.commit_lock.lock().expect("status commit lock poisoned");
        let next_status = AudioRuntimeStatus::default();
        {
            let mut st = self.status.write().expect("audio status lock poisoned");
            *st = next_status.clone();
        }
        if emit_status {
            let _ = self.notify_tx.send(SinkNotification::LevelAndStatus(
                AudioLevelEvent {
                    rms: 0.0,
                    peak: 0.0,
                },
                next_status.clone(),
            ));
        }
        next_status
    }

    fn update_level(&self, session_id: u64, rms: f32, peak: f32) {
        let is_current = {
            let reg = self.registry.lock().expect("capture registry poisoned");
            reg.current_session_id == session_id
        };
        if !is_current {
            return;
        }
        if let Ok(mut st) = self.status.write() {
            if st.running {
                st.rms_level = rms;
            }
        }
        self.sink.on_level(AudioLevelEvent { rms, peak });
    }

    fn current_status(&self) -> AudioRuntimeStatus {
        self.status
            .read()
            .expect("audio status lock poisoned")
            .clone()
    }
}

pub struct WindowsWasapiCapture {
    /// Serializes external `start_capture` / `stop_capture` operations without blocking
    /// `status()` reads or worker-thread unexpected-exit updates.
    op_lock: Mutex<()>,
    coordinator: Arc<StatusCoordinator>,
    pcm_tx: broadcast::Sender<Arc<AudioChunk>>,
}

impl WindowsWasapiCapture {
    pub fn new(sink: Arc<dyn AudioEventSink>) -> Self {
        let (pcm_tx, _) = broadcast::channel(PCM_CHANNEL_CAPACITY);
        Self {
            op_lock: Mutex::new(()),
            coordinator: Arc::new(StatusCoordinator::new(sink)),
            pcm_tx,
        }
    }

    fn stop_active_unlocked(&self, emit_status: bool) -> AudioRuntimeStatus {
        let (active, retired) = self.coordinator.detach_active_and_retired();

        if let Some(mut session) = active {
            session.stop_event.signal();
            if let Some(handle) = session.join_handle.take() {
                let _ = handle.join();
            }
        }
        for handle in retired {
            let _ = handle.join();
        }

        self.coordinator.commit_stopped(emit_status)
    }
}

impl Drop for WindowsWasapiCapture {
    fn drop(&mut self) {
        let _ = self.stop_active_unlocked(false);
    }
}

impl AudioCapture for WindowsWasapiCapture {
    fn capabilities(&self) -> AudioCaptureCapabilities {
        detect_capabilities()
    }

    fn list_output_devices(&self) -> AppResult<Vec<AudioOutputDevice>> {
        let _com = ComGuard::init_mta()?;
        let enumerator = create_device_enumerator()?;
        let default_id = get_default_endpoint_id(&enumerator, eRender, eConsole);
        let devices = enumerate_endpoints(&enumerator, eRender)?;
        Ok(devices
            .into_iter()
            .map(|(id, name)| AudioOutputDevice {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
            })
            .collect())
    }

    fn list_input_devices(&self) -> AppResult<Vec<AudioInputDevice>> {
        let _com = ComGuard::init_mta()?;
        let enumerator = create_device_enumerator()?;
        let default_id = get_default_endpoint_id(&enumerator, eCapture, eConsole)
            .or_else(|| get_default_endpoint_id(&enumerator, eCapture, eCommunications));
        let devices = enumerate_endpoints(&enumerator, eCapture)?;
        Ok(devices
            .into_iter()
            .map(|(id, name)| AudioInputDevice {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
            })
            .collect())
    }

    fn list_processes(&self) -> AppResult<Vec<AudioProcessSession>> {
        let _com = ComGuard::init_mta()?;
        enumerate_audio_processes()
    }

    fn start_capture(
        &self,
        source: AudioSourceMode,
        degraded_from_process: bool,
    ) -> AppResult<AudioRuntimeStatus> {
        let _op_guard = self.op_lock.lock().expect("audio op lock poisoned");

        // Enforce explicit Win10 Process Loopback gate BEFORE touching any running session:
        // never silently downgrade to whole-system loopback.
        let caps = self.capabilities();
        if let AudioSourceMode::ProcessLoopback { pid, .. } = &source {
            ensure_process_loopback_supported(&caps)?;
            if *pid == 0 || *pid == std::process::id() {
                return Err(AppError::ProcessLoopbackFailed {
                    pid: *pid,
                    reason: "无法捕获无效 PID 或 KotobaLive 自身进程的音频".to_string(),
                    fallback_notice: process_loopback_fallback_notice(Some(caps.os_build)),
                });
            }
        }

        // Stop any existing capture session cleanly and reclaim retired worker handles.
        self.stop_active_unlocked(false);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_event = Arc::new(OwnedHandle::create_event(true)?);
        let session_id = self.coordinator.allocate_session_id();

        // Two-phase handshake:
        // 1) Worker initializes & starts WASAPI stream, sends `ack_tx(Ok(target_label))`.
        // 2) Controller commits `running = true` & emits `audio:status` under `commit_lock`,
        //    then releases `gate_tx` so the worker enters its capture/exit-monitoring loop.
        // This guarantees a fast-exiting target can never emit `stopped` before `started`.
        let (ack_tx, ack_rx) = mpsc::sync_channel::<AppResult<String>>(1);
        let (gate_tx, gate_rx) = mpsc::sync_channel::<()>(1);

        let worker_source = source.clone();
        let worker_stop_flag = stop_flag.clone();
        let worker_stop_event = stop_event.clone();
        let worker_coordinator = self.coordinator.clone();
        let worker_pcm_tx = self.pcm_tx.clone();
        let os_build = caps.os_build;

        let join_handle = thread::Builder::new()
            .name(format!("kotobalive-wasapi-{session_id}"))
            .spawn(move || {
                capture_thread_main(
                    session_id,
                    os_build,
                    worker_source,
                    worker_stop_flag,
                    worker_stop_event,
                    ack_tx,
                    gate_rx,
                    worker_coordinator,
                    worker_pcm_tx,
                );
            })
            .map_err(|err| {
                AppError::AudioCapture(format!("Failed to spawn audio capture thread: {err}"))
            })?;

        let target_label = match ack_rx.recv() {
            Ok(Ok(label)) => label,
            Ok(Err(err)) => {
                drop(gate_tx);
                let _ = join_handle.join();
                let _ = self.coordinator.commit_stopped(true);
                return Err(err);
            }
            Err(_) => {
                drop(gate_tx);
                let _ = join_handle.join();
                let _ = self.coordinator.commit_stopped(true);
                return Err(AppError::AudioCapture(
                    "Audio capture thread exited before initialization completed".to_string(),
                ));
            }
        };

        let is_degraded =
            degraded_from_process && matches!(source, AudioSourceMode::SystemDevice { .. });
        let runtime_status = AudioRuntimeStatus {
            running: true,
            active_mode: Some(source),
            degraded_from_process: is_degraded,
            target_label: Some(target_label),
            rms_level: 0.0,
        };

        self.coordinator.commit_started(
            session_id,
            ActiveCapture {
                stop_flag,
                stop_event,
                join_handle: Some(join_handle),
            },
            runtime_status.clone(),
        );

        // Release worker into the live capture loop now that `running` status is published.
        let _ = gate_tx.send(());
        Ok(runtime_status)
    }

    fn stop_capture(&self) -> AppResult<AudioRuntimeStatus> {
        let _op_guard = self.op_lock.lock().expect("audio op lock poisoned");
        Ok(self.stop_active_unlocked(true))
    }

    fn status(&self) -> AudioRuntimeStatus {
        self.coordinator.current_status()
    }

    fn subscribe_pcm(&self) -> PcmSubscription {
        PcmSubscription::new(self.pcm_tx.subscribe())
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_thread_main(
    session_id: u64,
    os_build: u32,
    source: AudioSourceMode,
    stop_flag: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    ack_tx: mpsc::SyncSender<AppResult<String>>,
    gate_rx: mpsc::Receiver<()>,
    coordinator: Arc<StatusCoordinator>,
    pcm_tx: broadcast::Sender<Arc<AudioChunk>>,
) {
    let _com = match ComGuard::init_mta() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ack_tx.send(Err(err));
            return;
        }
    };

    let _mmcss = MmcssGuard::enter_pro_audio();

    let mut stream = match initialize_capture_stream(&source, os_build) {
        Ok(stream) => stream,
        Err(err) => {
            let _ = ack_tx.send(Err(err));
            return;
        }
    };

    let mut resampler = match AudioResampler::new(stream.input_format.sample_rate) {
        Ok(r) => r,
        Err(err) => {
            let _ = ack_tx.send(Err(err));
            return;
        }
    };

    // SAFETY: `audio_client` is initialized and valid on this MTA thread.
    if let Err(err) = unsafe { stream.audio_client.Start() } {
        let app_err = match source {
            AudioSourceMode::ProcessLoopback { pid, .. } => AppError::ProcessLoopbackFailed {
                pid,
                reason: format!("启动进程音频捕获失败: {err}"),
                fallback_notice: process_loopback_fallback_notice(Some(os_build)),
            },
            _ => AppError::AudioCapture(format!("IAudioClient::Start failed: {err}")),
        };
        let _ = ack_tx.send(Err(app_err));
        return;
    }

    info!(
        session_id,
        ?source,
        sample_rate = stream.input_format.sample_rate,
        channels = stream.input_format.channels,
        sample_format = ?stream.input_format.sample_format,
        event_driven = stream.audio_event.is_some(),
        target = %stream.target_label,
        "WASAPI audio capture started"
    );

    if ack_tx.send(Ok(stream.target_label.clone())).is_err() {
        unsafe {
            let _ = stream.audio_client.Stop();
        }
        return;
    }

    // Wait until controller has committed `running = true` and emitted initial `audio:status`.
    if gate_rx.recv().is_err() {
        unsafe {
            let _ = stream.audio_client.Stop();
        }
        return;
    }

    let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
    let mut level_acc = LevelAccumulator::default();
    let mut last_level_emit = Instant::now();
    let mut last_audio_at = Instant::now();
    let mut last_proc_poll = Instant::now();
    let mut last_health_probe = Instant::now();
    let mut last_emitted_nonzero = false;
    let mut ts_clock = ChunkTimestampClock::default();
    let mut seen_first_packet = false;
    let mut ended_reason: Option<&'static str> = None;
    let elevated_target_pid = match (&source, &stream.process_handle) {
        (AudioSourceMode::ProcessLoopback { pid, .. }, None) => Some(*pid),
        _ => None,
    };

    while !stop_flag.load(Ordering::Acquire) {
        if let Some(target_pid) = elevated_target_pid {
            if last_proc_poll.elapsed() >= ELEVATED_PROCESS_POLL_INTERVAL {
                last_proc_poll = Instant::now();
                if !snapshot_processes().contains_key(&target_pid) {
                    info!(
                        session_id,
                        pid = target_pid,
                        "Elevated target process exited (detected via snapshot); stopping process loopback"
                    );
                    ended_reason = Some("target_process_exited");
                    break;
                }
            }
        }

        let mut wait_handles = Vec::with_capacity(4);
        wait_handles.push(stop_event.raw()); // index 0: explicit stop

        let audio_idx = stream.audio_event.as_ref().map(|ev| {
            let idx = wait_handles.len() as u32;
            wait_handles.push(ev.raw());
            idx
        });
        let proc_idx = stream.process_handle.as_ref().map(|ph| {
            let idx = wait_handles.len() as u32;
            wait_handles.push(ph.raw());
            idx
        });
        let notify_idx = stream.endpoint_watcher.as_ref().map(|ew| {
            let idx = wait_handles.len() as u32;
            wait_handles.push(ew.event_handle());
            idx
        });

        let timeout_ms = if audio_idx.is_some() {
            WAIT_TIMEOUT_MS
        } else {
            LEGACY_LOOPBACK_POLL_MS
        };

        // SAFETY: All handles in `wait_handles` stay valid for the duration of the wait.
        let wait_result = unsafe { WaitForMultipleObjects(&wait_handles, false, timeout_ms) };

        if wait_result == WAIT_OBJECT_0 {
            break;
        }

        if proc_idx.is_some_and(|idx| wait_result.0 == WAIT_OBJECT_0.0 + idx) {
            info!(session_id, "Target process exited; stopping process loopback");
            ended_reason = Some("target_process_exited");
            break;
        }

        if notify_idx.is_some_and(|idx| wait_result.0 == WAIT_OBJECT_0.0 + idx) {
            let change = stream
                .endpoint_watcher
                .as_ref()
                .map_or(ENDPOINT_CHANGE_NONE, EndpointWatcher::take_change);
            match handle_endpoint_change(
                change,
                false,
                session_id,
                os_build,
                &source,
                &mut stream,
                &mut resampler,
                &coordinator,
            ) {
                EndpointChangeOutcome::Continue => {
                    ts_clock.on_discontinuity();
                    seen_first_packet = false;
                    last_audio_at = Instant::now();
                    last_health_probe = Instant::now();
                    continue;
                }
                EndpointChangeOutcome::Stop(reason) => {
                    ended_reason = Some(reason);
                    break;
                }
            }
        }

        let should_drain =
            audio_idx.is_some_and(|idx| wait_result.0 == WAIT_OBJECT_0.0 + idx)
                || (audio_idx.is_none() && wait_result == WAIT_TIMEOUT);

        if should_drain {
            match drain_capture_packets(
                &stream.capture_client,
                &stream.input_format,
                &stop_flag,
                &mut mono_buf,
                &mut resampler,
                &mut level_acc,
                &pcm_tx,
                &mut ts_clock,
                &mut seen_first_packet,
            ) {
                Ok(received_audio) => {
                    last_health_probe = Instant::now();
                    if received_audio {
                        last_audio_at = Instant::now();
                    }
                }
                Err(hr) => {
                    match handle_capture_hresult(
                        hr,
                        session_id,
                        os_build,
                        &source,
                        &mut stream,
                        &mut resampler,
                        &coordinator,
                    ) {
                        EndpointChangeOutcome::Continue => {
                            ts_clock.on_discontinuity();
                            seen_first_packet = false;
                            last_audio_at = Instant::now();
                            last_health_probe = Instant::now();
                            continue;
                        }
                        EndpointChangeOutcome::Stop(reason) => {
                            ended_reason = Some(reason);
                            break;
                        }
                    }
                }
            }

            if last_level_emit.elapsed() >= LEVEL_EMIT_INTERVAL {
                if let Some((rms, peak)) = level_acc.take_level() {
                    coordinator.update_level(session_id, rms, peak);
                    last_emitted_nonzero = rms > 0.0 || peak > 0.0;
                    last_level_emit = Instant::now();
                } else if last_emitted_nonzero && last_audio_at.elapsed() >= Duration::from_millis(120) {
                    coordinator.update_level(session_id, 0.0, 0.0);
                    last_emitted_nonzero = false;
                    last_level_emit = Instant::now();
                }
            }
        } else if wait_result == WAIT_TIMEOUT {
            // Event-driven stream silence: decay meter cleanly to zero once, and periodically
            // probe `GetNextPacketSize()` so silent device/audiosrv failures are detected promptly.
            if last_emitted_nonzero && last_audio_at.elapsed() >= Duration::from_millis(120) {
                let _ = level_acc.take_level();
                coordinator.update_level(session_id, 0.0, 0.0);
                last_emitted_nonzero = false;
                last_level_emit = Instant::now();
            }
            if last_health_probe.elapsed() >= IDLE_HEALTH_PROBE_INTERVAL {
                last_health_probe = Instant::now();
                // SAFETY: Valid IAudioCaptureClient initialized on this thread.
                if let Err(err) = unsafe { stream.capture_client.GetNextPacketSize() } {
                    match handle_capture_hresult(
                        err.code(),
                        session_id,
                        os_build,
                        &source,
                        &mut stream,
                        &mut resampler,
                        &coordinator,
                    ) {
                        EndpointChangeOutcome::Continue => {
                            ts_clock.on_discontinuity();
                            seen_first_packet = false;
                            last_audio_at = Instant::now();
                            continue;
                        }
                        EndpointChangeOutcome::Stop(reason) => {
                            ended_reason = Some(reason);
                            break;
                        }
                    }
                }
            }
        } else {
            warn!(
                session_id,
                wait_code = wait_result.0,
                "Unexpected WaitForMultipleObjects result; stopping capture"
            );
            ended_reason = Some("wait_error");
            break;
        }
    }

    // SAFETY: Stop stream before COM interfaces drop on this thread.
    unsafe {
        let _ = stream.audio_client.Stop();
    }
    drop(stream);

    if let Some(reason) = ended_reason {
        coordinator.commit_worker_interrupted(session_id, &stop_flag, reason);
    } else {
        debug!(session_id, "WASAPI audio capture stopped cleanly");
    }
}

enum EndpointChangeOutcome {
    Continue,
    Stop(&'static str),
}

fn is_default_following(source: &AudioSourceMode) -> bool {
    match source {
        AudioSourceMode::SystemDevice { device_id } | AudioSourceMode::Microphone { device_id } => {
            device_id.as_deref().is_none_or(|id| id.trim().is_empty())
        }
        AudioSourceMode::ProcessLoopback { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_capture_hresult(
    hr: HRESULT,
    session_id: u64,
    os_build: u32,
    source: &AudioSourceMode,
    stream: &mut InitializedStream,
    resampler: &mut AudioResampler,
    coordinator: &StatusCoordinator,
) -> EndpointChangeOutcome {
    if hr == AUDCLNT_E_DEVICE_INVALIDATED && is_default_following(source) {
        return handle_endpoint_change(
            ENDPOINT_CHANGE_DEFAULT_SWITCHED,
            true,
            session_id,
            os_build,
            source,
            stream,
            resampler,
            coordinator,
        );
    }
    if hr == AUDCLNT_E_DEVICE_INVALIDATED || hr == AUDCLNT_E_SERVICE_NOT_RUNNING {
        warn!(session_id, ?hr, "Audio endpoint invalidated or disconnected");
    } else {
        warn!(session_id, ?hr, "WASAPI packet read failed; stopping capture");
    }
    EndpointChangeOutcome::Stop("device_disconnected_or_error")
}

#[allow(clippy::too_many_arguments)]
fn handle_endpoint_change(
    change: u8,
    force_reopen: bool,
    session_id: u64,
    os_build: u32,
    source: &AudioSourceMode,
    stream: &mut InitializedStream,
    resampler: &mut AudioResampler,
    coordinator: &StatusCoordinator,
) -> EndpointChangeOutcome {
    match change {
        ENDPOINT_CHANGE_INVALIDATED => {
            warn!(session_id, "Bound audio endpoint removed or disabled");
            EndpointChangeOutcome::Stop("device_removed")
        }
        ENDPOINT_CHANGE_DEFAULT_SWITCHED if is_default_following(source) => {
            let (flow, is_loopback) = match source {
                AudioSourceMode::SystemDevice { .. } => (eRender, true),
                AudioSourceMode::Microphone { .. } => (eCapture, false),
                AudioSourceMode::ProcessLoopback { .. } => {
                    return EndpointChangeOutcome::Continue;
                }
            };
            // Skip redundant rebind for watcher notifications when the live default endpoint
            // already matches our active stream; when `force_reopen` is true (e.g. after
            // `AUDCLNT_E_DEVICE_INVALIDATED` on format/driver reset), we must recreate IAudioClient.
            if !force_reopen {
                if let Ok(enumerator) = create_device_enumerator() {
                    if let Some(live_default) = current_default_endpoint_id(&enumerator, flow) {
                        if !stream.bound_device_id.is_empty()
                            && live_default.eq_ignore_ascii_case(&stream.bound_device_id)
                        {
                            return EndpointChangeOutcome::Continue;
                        }
                    }
                }
            }
            // Stop old audio client before opening the newly selected default endpoint.
            unsafe {
                let _ = stream.audio_client.Stop();
            }
            match open_endpoint_audio_client(flow, None, is_loopback, os_build) {
                Ok((audio_client, capture_client, audio_event, input_format, new_id, new_label)) => {
                    let next_resampler = match AudioResampler::new(input_format.sample_rate) {
                        Ok(r) => r,
                        Err(err) => {
                            warn!(session_id, %err, "Failed to rebuild resampler after default switch");
                            return EndpointChangeOutcome::Stop("rebind_resampler_failed");
                        }
                    };
                    if let Err(err) = unsafe { audio_client.Start() } {
                        warn!(session_id, %err, "Failed to start rebound default audio endpoint");
                        return EndpointChangeOutcome::Stop("rebind_start_failed");
                    }
                    stream.audio_client = audio_client;
                    stream.capture_client = capture_client;
                    stream.audio_event = audio_event;
                    stream.input_format = input_format;
                    stream.bound_device_id = new_id.clone();
                    stream.target_label = new_label.clone();
                    if let Some(watcher) = stream.endpoint_watcher.as_ref() {
                        watcher.update_bound_device(new_id);
                    }
                    *resampler = next_resampler;
                    info!(
                        session_id,
                        target = %new_label,
                        sample_rate = input_format.sample_rate,
                        "Rebound default audio endpoint after system change"
                    );
                    coordinator.commit_target_rebound(session_id, new_label);
                    EndpointChangeOutcome::Continue
                }
                Err(err) => {
                    warn!(session_id, %err, "No replacement default audio endpoint available");
                    EndpointChangeOutcome::Stop("default_device_unavailable")
                }
            }
        }
        _ => EndpointChangeOutcome::Continue,
    }
}

/// Tracks monotonic sample-accurate timestamps (at 16kHz, 512 samples = 32ms) across
/// multi-packet WASAPI drains and re-anchors cleanly after discontinuities or long idle gaps.
#[derive(Default)]
struct ChunkTimestampClock {
    next_ts_ms: Option<i64>,
    last_emitted_ts_ms: i64,
}

impl ChunkTimestampClock {
    fn on_discontinuity(&mut self) {
        self.next_ts_ms = None;
    }

    fn next_timestamp_ms(&mut self, chunk_samples: usize) -> i64 {
        let wall_ms = now_unix_ms();
        let chunk_ms = ((chunk_samples as i64) * 1_000 / 16_000).max(1);
        let ts = match self.next_ts_ms {
            Some(expected) if (wall_ms - expected).abs() <= 250 => expected,
            _ => wall_ms.max(self.last_emitted_ts_ms + 1),
        };
        let monotonic = ts.max(self.last_emitted_ts_ms + 1);
        self.last_emitted_ts_ms = monotonic;
        self.next_ts_ms = Some(monotonic + chunk_ms);
        monotonic
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_capture_packets(
    capture_client: &IAudioCaptureClient,
    input_format: &AudioInputFormat,
    stop_flag: &AtomicBool,
    mono_buf: &mut Vec<f32>,
    resampler: &mut AudioResampler,
    level_acc: &mut LevelAccumulator,
    pcm_tx: &broadcast::Sender<Arc<AudioChunk>>,
    ts_clock: &mut ChunkTimestampClock,
    seen_first_packet: &mut bool,
) -> Result<bool, HRESULT> {
    let mut got_any = false;

    for _ in 0..MAX_PACKETS_PER_DRAIN {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        // SAFETY: Valid IAudioCaptureClient initialized on this thread.
        let packet_frames = unsafe { capture_client.GetNextPacketSize() }.map_err(|e| e.code())?;
        if packet_frames == 0 {
            break;
        }

        let mut data_ptr = std::ptr::null_mut::<u8>();
        let mut num_frames = 0u32;
        let mut flags = 0u32;

        // SAFETY: Paired with `ReleaseBuffer(num_frames)` below on every non-error path.
        unsafe {
            capture_client.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
        }
        .map_err(|e| e.code())?;

        let is_discontinuity =
            (flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32)) != 0;
        let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
        let frame_count = num_frames as usize;

        if frame_count > 0 {
            got_any = true;
            if is_silent {
                mono_buf.clear();
                mono_buf.resize(frame_count, 0.0);
            } else {
                let byte_len = frame_count * input_format.block_align();
                // SAFETY: `GetBuffer` guarantees `data_ptr` is readable for `num_frames * block_align` bytes
                // until `ReleaseBuffer` is called.
                let raw_slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                decode_to_mono_f32(raw_slice, input_format, mono_buf);
            }
        } else {
            mono_buf.clear();
        }

        // Release WASAPI buffer immediately before running resampling/broadcast.
        // SAFETY: Matches the preceding `GetBuffer` call.
        unsafe { capture_client.ReleaseBuffer(num_frames) }.map_err(|e| e.code())?;

        if is_discontinuity && *seen_first_packet {
            resampler.reset();
            ts_clock.on_discontinuity();
        }
        *seen_first_packet = true;

        if !mono_buf.is_empty() {
            level_acc.push(mono_buf);
            if let Err(err) = resampler.push_mono(mono_buf, |chunk_samples| {
                let ts = ts_clock.next_timestamp_ms(chunk_samples.len());
                let _ = pcm_tx.send(Arc::new(AudioChunk {
                    samples: chunk_samples,
                    timestamp_ms: ts,
                }));
            }) {
                warn!(%err, "Audio resampling failed on captured packet");
            }
        }
    }

    Ok(got_any)
}

struct InitializedStream {
    audio_client: IAudioClient,
    capture_client: IAudioCaptureClient,
    audio_event: Option<OwnedHandle>,
    process_handle: Option<OwnedHandle>,
    endpoint_watcher: Option<EndpointWatcher>,
    bound_device_id: String,
    input_format: AudioInputFormat,
    target_label: String,
}

fn initialize_capture_stream(
    source: &AudioSourceMode,
    os_build: u32,
) -> AppResult<InitializedStream> {
    match source {
        AudioSourceMode::SystemDevice { device_id } => {
            initialize_endpoint_stream(eRender, device_id.as_deref(), true, os_build)
        }
        AudioSourceMode::Microphone { device_id } => {
            initialize_endpoint_stream(eCapture, device_id.as_deref(), false, os_build)
        }
        AudioSourceMode::ProcessLoopback { pid, window_hwnd } => {
            initialize_process_loopback_stream(*pid, *window_hwnd, os_build)
        }
    }
}

fn initialize_endpoint_stream(
    flow: EDataFlow,
    device_id: Option<&str>,
    is_loopback: bool,
    os_build: u32,
) -> AppResult<InitializedStream> {
    let follow_default = device_id.is_none_or(|id| id.trim().is_empty());
    let (mut audio_client, mut capture_client, mut audio_event, mut input_format, mut bound_id, mut target_label) =
        open_endpoint_audio_client(flow, device_id, is_loopback, os_build)?;

    let endpoint_watcher = EndpointWatcher::register(flow, follow_default, bound_id.clone())?;

    // Re-check default endpoint once after callback registration to close any A->B
    // switch window between `open_endpoint_audio_client` and `RegisterEndpointNotificationCallback`.
    if follow_default {
        if let Ok(enumerator) = create_device_enumerator() {
            if let Some(live_default) = current_default_endpoint_id(&enumerator, flow) {
                if !bound_id.is_empty() && !live_default.eq_ignore_ascii_case(&bound_id) {
                    let reopened = open_endpoint_audio_client(flow, None, is_loopback, os_build)?;
                    audio_client = reopened.0;
                    capture_client = reopened.1;
                    audio_event = reopened.2;
                    input_format = reopened.3;
                    bound_id = reopened.4;
                    target_label = reopened.5;
                    endpoint_watcher.update_bound_device(bound_id.clone());
                }
            }
        }
    }

    Ok(InitializedStream {
        audio_client,
        capture_client,
        audio_event,
        process_handle: None,
        endpoint_watcher: Some(endpoint_watcher),
        bound_device_id: bound_id,
        input_format,
        target_label,
    })
}

type OpenedEndpoint = (
    IAudioClient,
    IAudioCaptureClient,
    Option<OwnedHandle>,
    AudioInputFormat,
    String,
    String,
);

fn open_endpoint_audio_client(
    flow: EDataFlow,
    device_id: Option<&str>,
    is_loopback: bool,
    os_build: u32,
) -> AppResult<OpenedEndpoint> {
    let enumerator = create_device_enumerator()?;
    let device = resolve_endpoint(&enumerator, flow, device_id)?;
    let bound_id = get_device_id(&device).unwrap_or_default();
    let friendly_name = get_device_friendly_name(&device).unwrap_or_else(|| {
        if is_loopback {
            "默认输出设备".to_string()
        } else {
            "默认麦克风".to_string()
        }
    });

    // SAFETY: Standard IMMDevice::Activate for IAudioClient.
    let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| {
        AppError::AudioDeviceUnavailable(format!("激活音频设备「{friendly_name}」失败: {e}"))
    })?;

    // SAFETY: Mix format pointer is freed by `CoTaskMemGuard`.
    let mix_fmt_ptr = unsafe { audio_client.GetMixFormat() }
        .map_err(|e| AppError::AudioCapture(format!("GetMixFormat failed: {e}")))?;
    let _fmt_guard = CoTaskMemGuard(mix_fmt_ptr);

    let input_format = parse_wave_format(mix_fmt_ptr)?;

    // Pre-Win10 1703 (Build < 15063) does not signal event handles for render loopback;
    // fall back to lightweight 10ms polling only on those legacy builds.
    let use_event_callback = !is_loopback || os_build == 0 || os_build >= MIN_EVENT_DRIVEN_LOOPBACK_BUILD;
    let mut stream_flags = if use_event_callback {
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    } else {
        0
    };
    if is_loopback {
        stream_flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }

    // SAFETY: `mix_fmt_ptr` is valid for the duration of `Initialize`.
    unsafe {
        audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            stream_flags,
            WASAPI_BUFFER_DURATION_HNS,
            0,
            mix_fmt_ptr,
            None,
        )
    }
    .map_err(|e| {
        AppError::AudioCapture(format!(
            "初始化音频流「{friendly_name}」失败（可能被独占占用）: {e}"
        ))
    })?;

    let audio_event = if use_event_callback {
        let ev = OwnedHandle::create_event(false)?;
        // SAFETY: `ev` outlives the capture stream.
        unsafe { audio_client.SetEventHandle(ev.raw()) }
            .map_err(|e| AppError::AudioCapture(format!("SetEventHandle failed: {e}")))?;
        Some(ev)
    } else {
        None
    };

    // SAFETY: Valid initialized `IAudioClient`.
    let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
        .map_err(|e| AppError::AudioCapture(format!("GetService<IAudioCaptureClient> failed: {e}")))?;

    Ok((
        audio_client,
        capture_client,
        audio_event,
        input_format,
        bound_id,
        friendly_name,
    ))
}

fn initialize_process_loopback_stream(
    pid: u32,
    window_hwnd: Option<u64>,
    os_build: u32,
) -> AppResult<InitializedStream> {
    let fallback_notice = process_loopback_fallback_notice(Some(os_build));

    // Open target process for exit synchronization when permitted; if the target is elevated
    // (e.g. an Admin game) and `OpenProcess(PROCESS_SYNCHRONIZE)` is denied, confirm it is
    // still alive in the ToolHelp snapshot and proceed with `process_handle = None`.
    // SAFETY: Standard Win32 OpenProcess with SYNCHRONIZE right.
    let proc_handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => {
            let owned = OwnedHandle(handle);
            let already_exited =
                unsafe { WaitForSingleObject(owned.raw(), 0) } == WAIT_OBJECT_0;
            if already_exited {
                return Err(AppError::ProcessLoopbackFailed {
                    pid,
                    reason: "目标进程已退出".to_string(),
                    fallback_notice,
                });
            }
            Some(owned)
        }
        Err(err) => {
            let snapshot = snapshot_processes();
            if !snapshot.contains_key(&pid) {
                return Err(AppError::ProcessLoopbackFailed {
                    pid,
                    reason: format!("无法打开目标进程（可能已退出或权限不足）: {err}"),
                    fallback_notice: fallback_notice.clone(),
                });
            }
            debug!(
                pid,
                error = %err,
                "OpenProcess(PROCESS_SYNCHRONIZE) denied for live elevated process; proceeding without exit handle"
            );
            None
        }
    };

    let target_label = resolve_process_label(pid, window_hwnd);

    let done_event = Arc::new(OwnedHandle::create_event(true)?);
    let handler: IActivateAudioInterfaceCompletionHandler = LoopbackActivationHandler {
        done_event: done_event.clone(),
    }
    .into();

    let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };

    // Wrap stack-allocated params in ManuallyDrop<PROPVARIANT> so Drop never calls
    // CoTaskMemFree on our stack memory. `activation_params` stays alive past completion.
    let prop_variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&mut activation_params as *mut AUDIOCLIENT_ACTIVATION_PARAMS)
                            .cast::<u8>(),
                    },
                },
            }),
        },
    });

    // SAFETY: `prop_variant` and `activation_params` stay valid until `done_event` completes.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop_variant),
            &handler,
        )
    }
    .map_err(|e| AppError::ProcessLoopbackFailed {
        pid,
        reason: format!("ActivateAudioInterfaceAsync 调用失败: {e}"),
        fallback_notice: fallback_notice.clone(),
    })?;

    let wait_res = unsafe { WaitForSingleObject(done_event.raw(), ACTIVATION_TIMEOUT_MS) };
    if wait_res != WAIT_OBJECT_0 {
        return Err(AppError::ProcessLoopbackFailed {
            pid,
            reason: "等待单应用音频回环接口激活超时".to_string(),
            fallback_notice,
        });
    }

    let mut activate_hr = HRESULT(0);
    let mut activated_unknown = None;
    // SAFETY: Operation has completed as signaled by `done_event`.
    unsafe { operation.GetActivateResult(&mut activate_hr, &mut activated_unknown) }.map_err(
        |e| AppError::ProcessLoopbackFailed {
            pid,
            reason: format!("读取进程回环激活结果失败: {e}"),
            fallback_notice: fallback_notice.clone(),
        },
    )?;

    activate_hr.ok().map_err(|e| AppError::ProcessLoopbackFailed {
        pid,
        reason: format!("进程回环激活返回错误: {e}"),
        fallback_notice: fallback_notice.clone(),
    })?;

    let audio_client: IAudioClient = activated_unknown
        .ok_or_else(|| AppError::ProcessLoopbackFailed {
            pid,
            reason: "进程回环未返回 IAudioClient 接口".to_string(),
            fallback_notice: fallback_notice.clone(),
        })?
        .cast()
        .map_err(|e| AppError::ProcessLoopbackFailed {
            pid,
            reason: format!("转换 IAudioClient 接口失败: {e}"),
            fallback_notice: fallback_notice.clone(),
        })?;

    // Process Loopback virtual endpoints do not support `GetMixFormat`; callers supply
    // a standard format directly and Windows audio engine supplies matching samples.
    let wfx = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 48_000 * 2 * 4,
        nBlockAlign: 2 * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    };

    let audio_event = OwnedHandle::create_event(false)?;

    // SAFETY: `wfx` is a valid WAVEFORMATEX structure for process loopback shared mode.
    unsafe {
        audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            0,
            0,
            &wfx,
            None,
        )
    }
    .map_err(|e| AppError::ProcessLoopbackFailed {
        pid,
        reason: format!("初始化进程回环 IAudioClient 失败: {e}"),
        fallback_notice: fallback_notice.clone(),
    })?;

    // SAFETY: `audio_event` outlives the capture stream.
    unsafe { audio_client.SetEventHandle(audio_event.raw()) }.map_err(|e| {
        AppError::ProcessLoopbackFailed {
            pid,
            reason: format!("SetEventHandle 失败: {e}"),
            fallback_notice: fallback_notice.clone(),
        }
    })?;

    // SAFETY: `audio_client` is initialized.
    let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }.map_err(|e| {
        AppError::ProcessLoopbackFailed {
            pid,
            reason: format!("GetService<IAudioCaptureClient> 失败: {e}"),
            fallback_notice,
        }
    })?;

    Ok(InitializedStream {
        audio_client,
        capture_client,
        audio_event: Some(audio_event),
        process_handle: proc_handle,
        endpoint_watcher: None,
        bound_device_id: String::new(),
        input_format: AudioInputFormat {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        },
        target_label,
    })
}

fn parse_wave_format(ptr: *const WAVEFORMATEX) -> AppResult<AudioInputFormat> {
    if ptr.is_null() {
        return Err(AppError::AudioCapture(
            "WASAPI returned null WAVEFORMATEX".to_string(),
        ));
    }

    // SAFETY: Caller guarantees `ptr` points to a valid `WAVEFORMATEX` (and `WAVEFORMATEXTENSIBLE`
    // when `wFormatTag == WAVE_FORMAT_EXTENSIBLE`).
    let wfx = unsafe { *ptr };
    let sample_rate = wfx.nSamplesPerSec;
    let channels = wfx.nChannels;
    let bits = wfx.wBitsPerSample;

    let sample_format = match wfx.wFormatTag as u32 {
        WAVE_FORMAT_IEEE_FLOAT => match bits {
            32 => SampleFormat::F32,
            other => {
                return Err(AppError::AudioCapture(format!(
                    "Unsupported IEEE float bit depth: {other}"
                )))
            }
        },
        WAVE_FORMAT_PCM => match bits {
            8 => SampleFormat::U8,
            16 => SampleFormat::I16,
            24 => SampleFormat::I24Packed,
            32 => SampleFormat::I32,
            other => {
                return Err(AppError::AudioCapture(format!(
                    "Unsupported PCM bit depth: {other}"
                )))
            }
        },
        WAVE_FORMAT_EXTENSIBLE => {
            let ext = unsafe { *(ptr as *const WAVEFORMATEXTENSIBLE) };
            let sub_format = ext.SubFormat;
            let valid_bits = unsafe { ext.Samples.wValidBitsPerSample };
            if sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                match bits {
                    32 => SampleFormat::F32,
                    other => {
                        return Err(AppError::AudioCapture(format!(
                            "Unsupported extensible IEEE float bit depth: {other}"
                        )))
                    }
                }
            } else if sub_format == KSDATAFORMAT_SUBTYPE_PCM {
                match (bits, valid_bits) {
                    (8, _) => SampleFormat::U8,
                    (16, _) => SampleFormat::I16,
                    (24, _) => SampleFormat::I24Packed,
                    (32, 24) => SampleFormat::I24InI32,
                    (32, _) => SampleFormat::I32,
                    _ => {
                        return Err(AppError::AudioCapture(format!(
                            "Unsupported extensible PCM format: bits={bits}, valid={valid_bits}"
                        )))
                    }
                }
            } else {
                return Err(AppError::AudioCapture(format!(
                    "Unsupported WAVEFORMATEXTENSIBLE SubFormat: {sub_format:?}"
                )));
            }
        }
        other => {
            return Err(AppError::AudioCapture(format!(
                "Unsupported WAVEFORMATEX tag: {other}"
            )))
        }
    };

    Ok(AudioInputFormat {
        sample_rate,
        channels,
        sample_format,
    })
}

fn create_device_enumerator() -> AppResult<IMMDeviceEnumerator> {
    // SAFETY: Standard COM activation for MMDeviceEnumerator.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| AppError::AudioCapture(format!("Failed to create MMDeviceEnumerator: {e}")))
}

fn resolve_endpoint(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    device_id: Option<&str>,
) -> AppResult<IMMDevice> {
    if let Some(id) = device_id.filter(|s| !s.trim().is_empty()) {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is null-terminated UTF-16.
        return unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }.map_err(|e| {
            AppError::AudioDeviceUnavailable(format!("未找到指定的音频设备 ({id}): {e}"))
        });
    }

    // SAFETY: Standard default endpoint query.
    let primary = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) };
    match primary {
        Ok(dev) => Ok(dev),
        Err(_) if flow == eCapture => {
            unsafe { enumerator.GetDefaultAudioEndpoint(flow, eCommunications) }.map_err(|e| {
                AppError::AudioDeviceUnavailable(format!("未检测到可用的默认麦克风设备: {e}"))
            })
        }
        Err(e) => {
            let kind = if flow == eRender {
                "输出设备"
            } else {
                "麦克风设备"
            };
            Err(AppError::AudioDeviceUnavailable(format!(
                "未检测到可用的默认{kind}: {e}"
            )))
        }
    }
}

fn get_default_endpoint_id(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    role: ERole,
) -> Option<String> {
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow, role) }.ok()?;
    get_device_id(&device).ok()
}

fn current_default_endpoint_id(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    get_default_endpoint_id(enumerator, flow, eConsole).or_else(|| {
        if flow == eCapture {
            get_default_endpoint_id(enumerator, flow, eCommunications)
        } else {
            None
        }
    })
}

fn enumerate_endpoints(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> AppResult<Vec<(String, String)>> {
    // SAFETY: Standard endpoint collection enumeration.
    let collection = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| AppError::AudioCapture(format!("EnumAudioEndpoints failed: {e}")))?;
    let count = unsafe { collection.GetCount() }
        .map_err(|e| AppError::AudioCapture(format!("IMMDeviceCollection::GetCount failed: {e}")))?;

    let mut result = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let Ok(device) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let Ok(id) = get_device_id(&device) else {
            continue;
        };
        let name = get_device_friendly_name(&device).unwrap_or_else(|| id.clone());
        result.push((id, name));
    }
    Ok(result)
}

fn get_device_id(device: &IMMDevice) -> AppResult<String> {
    // SAFETY: `PWSTR` returned by `IMMDevice::GetId` is freed via `CoTaskMemGuard`.
    let raw: PWSTR = unsafe { device.GetId() }
        .map_err(|e| AppError::AudioCapture(format!("IMMDevice::GetId failed: {e}")))?;
    let _guard = CoTaskMemGuard(raw.0);
    unsafe { raw.to_string() }
        .map_err(|e| AppError::AudioCapture(format!("Invalid UTF-16 device ID: {e}")))
}

fn get_device_friendly_name(device: &IMMDevice) -> Option<String> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;
    propvariant_to_string(&prop)
}

fn propvariant_to_string(prop: &PROPVARIANT) -> Option<String> {
    // SAFETY: Inspecting union tag before accessing `pwszVal`.
    unsafe {
        let inner = &prop.Anonymous.Anonymous;
        if inner.vt == VT_LPWSTR {
            let pwstr = inner.Anonymous.pwszVal;
            if !pwstr.0.is_null() {
                return pwstr.to_string().ok().filter(|s| !s.trim().is_empty());
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
struct ProcessSnapshotEntry {
    parent_pid: u32,
    exe_name: String,
}

#[derive(Debug, Clone)]
struct AudioSessionSummary {
    process_name: String,
    session_display: Option<String>,
    is_active: bool,
}

#[derive(Debug, Clone)]
struct VisibleAppWindow {
    hwnd: u64,
    raw_pid: u32,
    root_pid: u32,
    process_name: String,
    title: String,
}

fn snapshot_processes() -> HashMap<u32, ProcessSnapshotEntry> {
    let mut map = HashMap::new();
    // SAFETY: Standard ToolHelp snapshot; handle is closed automatically by `OwnedHandle`.
    let Ok(raw_handle) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return map;
    };
    let handle = OwnedHandle(raw_handle);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(handle.raw(), &mut entry) }.is_ok() {
        loop {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
            if entry.th32ProcessID != 0 && !exe_name.is_empty() {
                map.insert(
                    entry.th32ProcessID,
                    ProcessSnapshotEntry {
                        parent_pid: entry.th32ParentProcessID,
                        exe_name,
                    },
                );
            }
            if unsafe { Process32NextW(handle.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    map
}

/// Normalizes multi-process browser/Electron audio utility subprocesses (such as Chromium's
/// `--utility-sub-type=audio.mojom.AudioService`) up to their same-executable root PID so
/// `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` survives AudioService restarts and
/// picks up the main application window title.
fn resolve_same_image_root_pid(
    pid: u32,
    exe_name: &str,
    snapshot: &HashMap<u32, ProcessSnapshotEntry>,
) -> u32 {
    let mut current = pid;
    for _ in 0..16 {
        let Some(info) = snapshot.get(&current) else {
            break;
        };
        let parent = info.parent_pid;
        if parent == 0 || parent == current {
            break;
        }
        let Some(parent_info) = snapshot.get(&parent) else {
            break;
        };
        if !parent_info.exe_name.eq_ignore_ascii_case(exe_name) {
            break;
        }
        current = parent;
    }
    current
}

fn parse_exe_from_session_identifier(session_id: &str) -> Option<String> {
    let (_, path_part) = session_id.split_once('|')?;
    let trimmed = path_part.split("%b").next()?.trim();
    if trimmed.is_empty() || trimmed == "#" {
        return None;
    }
    let file_name = trimmed.rsplit(['\\', '/']).next()?.trim();
    if file_name.is_empty() {
        return None;
    }
    Some(file_name.to_string())
}

fn is_shell_or_system_noise_exe(exe_name: &str) -> bool {
    matches!(
        exe_name.to_ascii_lowercase().as_str(),
        "explorer.exe"
            | "textinputhost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "startmenuexperiencehost.exe"
            | "shellexperiencehost.exe"
            | "lockapp.exe"
            | "systemsettings.exe"
            | "applicationframehost.exe"
            | "widgets.exe"
            | "widgetboard.exe"
            | "gamebar.exe"
            | "nvidia overlay.exe"
            | "dwm.exe"
            | "sihost.exe"
            | "ctfmon.exe"
            | "taskmgr.exe"
            | "csrss.exe"
            | "svchost.exe"
    )
}

fn activate_session_manager(device: &IMMDevice) -> Option<IAudioSessionManager2> {
    match unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) } {
        Ok(mgr) => Some(mgr),
        Err(first_err) => {
            match unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_INPROC_SERVER, None) } {
                Ok(mgr) => Some(mgr),
                Err(second_err) => {
                    debug!(
                        first_err = %first_err,
                        second_err = %second_err,
                        "Failed to activate IAudioSessionManager2 on render endpoint"
                    );
                    None
                }
            }
        }
    }
}

fn collect_render_devices(enumerator: &IMMDeviceEnumerator) -> AppResult<Vec<IMMDevice>> {
    let mut devices = Vec::new();
    let mut seen_ids = HashSet::new();

    if let Ok(collection) = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) } {
        let count = unsafe { collection.GetCount() }.unwrap_or(0);
        for idx in 0..count {
            if let Ok(device) = unsafe { collection.Item(idx) } {
                let id = get_device_id(&device).unwrap_or_else(|_| format!("idx-{idx}"));
                if seen_ids.insert(id.to_ascii_lowercase()) {
                    devices.push(device);
                }
            }
        }
    }

    // Ensure default console/multimedia render endpoints are always inspected even on quirky drivers.
    for role in [eConsole, eMultimedia] {
        if let Ok(device) = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) } {
            let id = get_device_id(&device).unwrap_or_default();
            if !id.is_empty() && seen_ids.insert(id.to_ascii_lowercase()) {
                devices.push(device);
            }
        }
    }

    Ok(devices)
}

fn merge_audio_sessions_and_windows(
    audio_sessions: HashMap<u32, AudioSessionSummary>,
    visible_windows: Vec<VisibleAppWindow>,
) -> Vec<AudioProcessSession> {
    let mut ranked: Vec<(bool, bool, bool, AudioProcessSession)> = Vec::new();
    let mut pids_with_windows: HashSet<u32> = HashSet::new();

    for win in visible_windows {
        let session = audio_sessions.get(&win.root_pid);
        let has_audio_session = session.is_some();
        if !has_audio_session && is_shell_or_system_noise_exe(&win.process_name) {
            continue;
        }
        let is_active = session.is_some_and(|s| s.is_active);
        pids_with_windows.insert(win.root_pid);
        ranked.push((
            is_active,
            has_audio_session,
            true,
            AudioProcessSession {
                pid: win.root_pid,
                window_hwnd: Some(win.hwnd),
                process_name: win.process_name,
                display_name: win.title,
                is_active,
                has_audio_session,
                icon_data_url: None,
            },
        ));
    }

    // Retain background audio-only processes (e.g. players minimized to system tray without a visible window).
    for (root_pid, info) in audio_sessions {
        if pids_with_windows.contains(&root_pid) {
            continue;
        }
        let display_name = info
            .session_display
            .unwrap_or_else(|| strip_exe_suffix(&info.process_name));
        ranked.push((
            info.is_active,
            true,
            false,
            AudioProcessSession {
                pid: root_pid,
                window_hwnd: None,
                process_name: info.process_name,
                display_name,
                is_active: info.is_active,
                has_audio_session: true,
                icon_data_url: None,
            },
        ));
    }

    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| {
                a.3.display_name
                    .to_lowercase()
                    .cmp(&b.3.display_name.to_lowercase())
            })
            .then_with(|| a.3.pid.cmp(&b.3.pid))
            .then_with(|| a.3.window_hwnd.cmp(&b.3.window_hwnd))
    });

    ranked.into_iter().map(|(_, _, _, s)| s).collect()
}

fn enumerate_audio_processes() -> AppResult<Vec<AudioProcessSession>> {
    let enumerator = create_device_enumerator()?;
    let devices = collect_render_devices(&enumerator)?;

    let self_pid = std::process::id();
    let snapshot = snapshot_processes();
    let visible_windows = collect_visible_app_windows(self_pid, &snapshot);

    let mut audio_sessions: HashMap<u32, AudioSessionSummary> = HashMap::new();

    for device in &devices {
        let Some(manager) = activate_session_manager(device) else {
            continue;
        };
        let session_enum = match unsafe { manager.GetSessionEnumerator() } {
            Ok(se) => se,
            Err(err) => {
                debug!(error = %err, "IAudioSessionManager2::GetSessionEnumerator failed");
                continue;
            }
        };
        let session_count = unsafe { session_enum.GetCount() }.unwrap_or(0);

        for s_idx in 0..session_count {
            let Ok(control) = (unsafe { session_enum.GetSession(s_idx) }) else {
                continue;
            };
            let Ok(control2): Result<IAudioSessionControl2, _> = control.cast() else {
                continue;
            };

            // Skip system sounds session and self/idle PIDs.
            if unsafe { control2.IsSystemSoundsSession() } == S_OK {
                continue;
            }
            let Ok(raw_pid) = (unsafe { control2.GetProcessId() }) else {
                continue;
            };
            if raw_pid == 0 || raw_pid == self_pid {
                continue;
            }

            let state: AudioSessionState = match unsafe { control.GetState() } {
                Ok(st) => st,
                Err(_) => continue,
            };
            // Keep expired sessions only if the underlying process is still alive (e.g. paused tab).
            if state == AudioSessionStateExpired && !snapshot.contains_key(&raw_pid) {
                continue;
            }
            let is_active = state == AudioSessionStateActive;

            let session_id_exe = unsafe { control2.GetSessionIdentifier() }.ok().and_then(|pw| {
                let _guard = CoTaskMemGuard(pw.0);
                unsafe { pw.to_string() }
                    .ok()
                    .and_then(|sid| parse_exe_from_session_identifier(&sid))
            });

            let Some(process_name) = query_process_image_name(raw_pid)
                .or_else(|| snapshot.get(&raw_pid).map(|e| e.exe_name.clone()))
                .or(session_id_exe)
            else {
                continue;
            };

            let target_pid = resolve_same_image_root_pid(raw_pid, &process_name, &snapshot);
            if target_pid == 0 || target_pid == self_pid {
                continue;
            }

            let session_display = unsafe { control.GetDisplayName() }.ok().and_then(|pw| {
                let _guard = CoTaskMemGuard(pw.0);
                unsafe { pw.to_string() }.ok().filter(|s| {
                    let trimmed = s.trim();
                    !trimmed.is_empty() && !trimmed.starts_with('@')
                })
            });

            let entry = audio_sessions
                .entry(target_pid)
                .or_insert_with(|| AudioSessionSummary {
                    process_name: process_name.clone(),
                    session_display: None,
                    is_active: false,
                });
            entry.is_active |= is_active;
            if entry.session_display.is_none() {
                entry.session_display = session_display;
            }
        }
    }

    let hwnd_raw_pids: HashMap<u64, u32> = visible_windows
        .iter()
        .map(|w| (w.hwnd, w.raw_pid))
        .collect();
    let live_pids: HashSet<u32> = snapshot.keys().copied().collect();

    let mut merged = merge_audio_sessions_and_windows(audio_sessions, visible_windows);
    crate::audio::windows_icon::populate_process_icons(
        &mut merged,
        &hwnd_raw_pids,
        &live_pids,
        query_process_image_path,
    );
    Ok(merged)
}

fn query_process_image_path(pid: u32) -> Option<OsString> {
    let handle =
        OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut buf = vec![0u16; 1024];
    for _ in 0..2 {
        let mut len = buf.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(
                handle.raw(),
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok()
        {
            if len == 0 {
                return None;
            }
            return Some(OsString::from_wide(&buf[..len as usize]));
        }
        buf.resize(4096, 0);
    }
    None
}

fn query_process_image_name(pid: u32) -> Option<String> {
    let full = query_process_image_path(pid)?;
    let file_name = Path::new(&full)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| full.to_string_lossy().into_owned());
    Some(file_name)
}

fn read_window_title_for_hwnd(raw_hwnd: u64) -> Option<String> {
    if raw_hwnd == 0 {
        return None;
    }
    let hwnd = HWND(raw_hwnd as usize as *mut c_void);
    // SAFETY: Read-only validation and title read on a candidate Win32 HWND.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize])
            .trim()
            .to_string();
        if title.is_empty() {
            None
        } else {
            Some(title)
        }
    }
}

fn resolve_process_label(pid: u32, window_hwnd: Option<u64>) -> String {
    let snapshot = snapshot_processes();
    let proc_name = query_process_image_name(pid)
        .or_else(|| snapshot.get(&pid).map(|e| e.exe_name.clone()));

    let preferred_title = window_hwnd.and_then(read_window_title_for_hwnd).or_else(|| {
        collect_visible_app_windows(std::process::id(), &snapshot)
            .into_iter()
            .find(|w| w.root_pid == pid)
            .map(|w| w.title)
    });

    match (preferred_title, proc_name) {
        (Some(title), Some(name)) => format!("{title} ({name})"),
        (Some(title), None) => title,
        (None, Some(name)) => format!("{} (PID {pid})", strip_exe_suffix(&name)),
        (None, None) => format!("PID {pid}"),
    }
}

fn strip_exe_suffix(name: &str) -> String {
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
        .to_string()
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    res.is_ok() && cloaked != 0
}

fn collect_visible_app_windows(
    self_pid: u32,
    snapshot: &HashMap<u32, ProcessSnapshotEntry>,
) -> Vec<VisibleAppWindow> {
    struct RawWindow {
        hwnd: u64,
        pid: u32,
        title: String,
    }

    let mut raw_windows: Vec<RawWindow> = Vec::new();

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        if is_window_cloaked(hwnd) {
            return BOOL(1);
        }

        // Skip owned child dialogs/popups attached to another visible top-level window unless
        // explicitly marked WS_EX_APPWINDOW (keeps all independent browser/PWA/incognito windows).
        let is_app_window = (ex_style & WS_EX_APPWINDOW.0) != 0;
        let has_visible_owner = GetWindow(hwnd, GW_OWNER)
            .ok()
            .filter(|owner| !owner.0.is_null())
            .is_some_and(|owner| IsWindowVisible(owner).as_bool());
        if has_visible_owner && !is_app_window {
            return BOOL(1);
        }

        let minimized = IsIconic(hwnd).as_bool();
        if !minimized {
            let mut rect = RECT::default();
            let area = if GetWindowRect(hwnd, &mut rect).is_ok() {
                let w = (rect.right - rect.left).max(0) as i64;
                let h = (rect.bottom - rect.top).max(0) as i64;
                w * h
            } else {
                0
            };
            if area < 64 * 64 {
                return BOOL(1);
            }
        }

        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }

        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied > 0 {
            let title = String::from_utf16_lossy(&buf[..copied as usize])
                .trim()
                .to_string();
            if !title.is_empty() {
                let list = &mut *(lparam.0 as *mut Vec<RawWindow>);
                list.push(RawWindow {
                    hwnd: hwnd.0 as usize as u64,
                    pid,
                    title,
                });
            }
        }
        BOOL(1)
    }

    // SAFETY: `raw_windows` pointer stays valid for the synchronous duration of `EnumWindows`.
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut raw_windows as *mut Vec<RawWindow> as isize),
        );
    }

    let mut result = Vec::with_capacity(raw_windows.len());
    for win in raw_windows {
        if win.pid == 0 || win.pid == self_pid {
            continue;
        }
        let Some(process_name) = snapshot
            .get(&win.pid)
            .map(|e| e.exe_name.clone())
            .or_else(|| query_process_image_name(win.pid))
        else {
            continue;
        };
        let root_pid = resolve_same_image_root_pid(win.pid, &process_name, snapshot);
        if root_pid == 0 || root_pid == self_pid {
            continue;
        }
        result.push(VisibleAppWindow {
            hwnd: win.hwnd,
            raw_pid: win.pid,
            root_pid,
            process_name,
            title: win.title,
        });
    }
    result
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_chromium_audio_subprocess_to_root_browser_pid() {
        let mut snap = HashMap::new();
        snap.insert(
            15544,
            ProcessSnapshotEntry {
                parent_pid: 1000,
                exe_name: "explorer.exe".to_string(),
            },
        );
        snap.insert(
            28928,
            ProcessSnapshotEntry {
                parent_pid: 15544,
                exe_name: "chrome.exe".to_string(),
            },
        );
        snap.insert(
            34216,
            ProcessSnapshotEntry {
                parent_pid: 28928,
                exe_name: "chrome.exe".to_string(),
            },
        );

        assert_eq!(resolve_same_image_root_pid(34216, "chrome.exe", &snap), 28928);
        assert_eq!(resolve_same_image_root_pid(28928, "chrome.exe", &snap), 28928);
    }

    #[test]
    fn parses_exe_name_from_wasapi_session_identifier() {
        let sid = r"{0.0.0.00000000}.{eb6bd787-afa6-49c5-9ba2-567b5e20b403}|\Device\HarddiskVolume5\App\Netease\CloudMusic\cloudmusic.exe%b{00000000-0000-0000-0000-000000000000}";
        assert_eq!(
            parse_exe_from_session_identifier(sid).as_deref(),
            Some("cloudmusic.exe")
        );
        let sys = r"{0.0.0.00000000}.{guid}|#%b{A9EF3FD9-4240-455E-A4D5-F2B3301887B2}";
        assert_eq!(parse_exe_from_session_identifier(sys), None);
    }

    #[test]
    fn preserves_all_visible_browser_windows_sharing_same_root_pid() {
        let mut audio_sessions = HashMap::new();
        audio_sessions.insert(
            28928,
            AudioSessionSummary {
                process_name: "chrome.exe".to_string(),
                session_display: None,
                is_active: true,
            },
        );
        audio_sessions.insert(
            41000,
            AudioSessionSummary {
                process_name: "cloudmusic.exe".to_string(),
                session_display: Some("网易云音乐".to_string()),
                is_active: false,
            },
        );

        let visible_windows = vec![
            VisibleAppWindow {
                hwnd: 0x1001,
                raw_pid: 28928,
                root_pid: 28928,
                process_name: "chrome.exe".to_string(),
                title: "YouTube Live - Google Chrome".to_string(),
            },
            VisibleAppWindow {
                hwnd: 0x1002,
                raw_pid: 28928,
                root_pid: 28928,
                process_name: "chrome.exe".to_string(),
                title: "Bilibili 直播 - Google Chrome".to_string(),
            },
            VisibleAppWindow {
                hwnd: 0x2001,
                raw_pid: 9999,
                root_pid: 9999,
                process_name: "explorer.exe".to_string(),
                title: "文件资源管理器".to_string(),
            },
        ];

        let merged = merge_audio_sessions_and_windows(audio_sessions, visible_windows);
        let chrome_windows: Vec<&AudioProcessSession> =
            merged.iter().filter(|s| s.pid == 28928).collect();
        assert_eq!(chrome_windows.len(), 2);
        assert!(chrome_windows.iter().all(|w| w.is_active && w.has_audio_session));
        assert_eq!(
            chrome_windows
                .iter()
                .map(|w| w.window_hwnd)
                .collect::<HashSet<_>>(),
            HashSet::from([Some(0x1001), Some(0x1002)])
        );

        // Background audio-only app without a visible window is still preserved.
        assert!(merged
            .iter()
            .any(|s| s.pid == 41000 && s.window_hwnd.is_none() && s.display_name == "网易云音乐"));
        // Shell noise without an audio session stays filtered out.
        assert!(!merged.iter().any(|s| s.pid == 9999));
    }

    #[test]
    fn real_enumeration_extracts_valid_icons_without_gdi_or_user_handle_leaks() {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
        };

        let _com = ComGuard::init_mta().expect("COM init");

        // Warm up once so process-level GDI/COM lazy init settles before baseline measurement.
        let cold_start = Instant::now();
        let first = enumerate_audio_processes().expect("enumerate_audio_processes");
        let cold_ms = cold_start.elapsed().as_millis();

        let proc_handle = unsafe { GetCurrentProcess() };
        let gdi_before = unsafe { GetGuiResources(proc_handle, GR_GDIOBJECTS) };
        let user_before = unsafe { GetGuiResources(proc_handle, GR_USEROBJECTS) };

        let mut hot_total_ms = 0u128;
        let rounds = 8u128;
        for _ in 0..rounds {
            let t0 = Instant::now();
            let list = enumerate_audio_processes().expect("repeat enumerate_audio_processes");
            hot_total_ms += t0.elapsed().as_millis();
            for item in &list {
                if let Some(ref url) = item.icon_data_url {
                    assert!(
                        url.starts_with("data:image/png;base64,"),
                        "unexpected icon url prefix for {}",
                        item.process_name
                    );
                }
            }
        }

        let gdi_after = unsafe { GetGuiResources(proc_handle, GR_GDIOBJECTS) };
        let user_after = unsafe { GetGuiResources(proc_handle, GR_USEROBJECTS) };

        let with_icons = first.iter().filter(|p| p.icon_data_url.is_some()).count();
        eprintln!(
            "[stage4-verify] enumerated={} with_icons={} cold_ms={} avg_hot_ms={} gdi={}->{} user={}->{}",
            first.len(),
            with_icons,
            cold_ms,
            hot_total_ms / rounds,
            gdi_before,
            gdi_after,
            user_before,
            user_after
        );

        // Allow tiny OS noise (<= 2), strictly catch any per-icon/per-round GDI or HICON leak.
        assert!(
            gdi_after <= gdi_before + 2,
            "GDI handle count grew across repeated refreshes: {gdi_before} -> {gdi_after}"
        );
        assert!(
            user_after <= user_before + 2,
            "USER handle count grew across repeated refreshes: {user_before} -> {user_after}"
        );
    }
}
