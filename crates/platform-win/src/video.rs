// Module: void-platform-win::video
// Purpose: Windows.Graphics.Capture (WGC) frame acquisition, DXGI SDR/HDR check, D3D11 VideoProcessor BGRA-to-NV12 scaling, and H.264 encoding loop.
// Key items: run_video.
// Notes: Uses RAII guards for WinRT apartment, event handles, and D3D11 VideoProcessor stream arrays; handles window resize recreation and emits compressed H.264 packets with monotonic QPC timestamps.

use void_core::{Encoder, Settings, Source, WindowHandle};

#[cfg(windows)]
mod adapters;
#[cfg(windows)]
mod duplication;
#[cfg(windows)]
mod monitor;
#[cfg(any(windows, test))]
mod selection;

use crate::{capture::WorkerSink, error::PlatformError};

// Never treat a momentary affinity readback as revocation. A previous
// permit may still be queued in the host or renderer when WGC stops.
// Only the retiring reader owns a strong reference, so a late reply cannot
// authorize the next capture, even if a process or window ID is reused.
#[derive(Debug)]
pub struct OverlayRevocation(std::sync::Weak<std::sync::atomic::AtomicBool>);

static REVOKE: std::sync::Mutex<Option<OverlayRevocation>> = std::sync::Mutex::new(None);

impl OverlayRevocation {
    #[must_use]
    pub fn pending(&self) -> bool {
        self.0.strong_count() > 0
    }

    /// Called by the host after it has protected its toast and the renderer
    /// has acknowledged the new protection epoch or exited.
    pub fn confirm(self) {
        if let Some(reply) = self.0.upgrade() {
            reply.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Poll once per host tick. Never wait for the capture thread or renderer.
#[must_use]
pub fn take_overlay_revocation() -> Option<OverlayRevocation> {
    REVOKE.try_lock().ok()?.take().filter(OverlayRevocation::pending)
}

#[cfg(windows)]
fn revoke_overlay() -> Result<std::sync::Arc<std::sync::atomic::AtomicBool>, PlatformError> {
    let reply = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut slot = REVOKE.lock().map_err(|_| PlatformError::msg("Ошибка защиты окон VOID."))?;
    if slot.as_ref().is_some_and(OverlayRevocation::pending) {
        return Err(PlatformError::msg("Предыдущий запрос защиты окон ещё не обработан."));
    }
    *slot = Some(OverlayRevocation(std::sync::Arc::downgrade(&reply)));
    drop(slot);
    Ok(reply)
}

#[cfg(windows)]
mod imp {
    use std::{
        ffi::c_void,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use void_core::{
        CaptureEvent, Encoder, FrameClock, Settings, Source, Track, TrackId, WindowHandle,
    };
    use void_media::{VideoEncoder, VideoEncoderConfig, encoder_present, version_info};
    use windows::{
        Foundation::TypedEventHandler,
        Graphics::{
            Capture::{
                Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
                GraphicsCaptureSession,
            },
            DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
            SizeInt32,
        },
        System::Profile::AnalyticsInfo,
        UI::WindowId,
        Win32::{
            Foundation::{CloseHandle, HANDLE, HMODULE, HWND, RECT, WAIT_FAILED, WAIT_TIMEOUT},
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                Direct3D11::{
                    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                    D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
                    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
                    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
                    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device,
                    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext1,
                    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
                    ID3D11VideoProcessorEnumerator1, ID3D11VideoProcessorInputView,
                    ID3D11VideoProcessorOutputView,
                },
                Dwm::DwmFlush,
                Dxgi::{
                    Common::{
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
                    },
                    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput6,
                },
                Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow},
            },
            System::{
                SystemInformation::GetTickCount64,
                Threading::{CreateEventW, SetEvent, WaitForSingleObject},
                WinRT::{
                    Direct3D11::{
                        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
                    },
                    Graphics::Capture::IGraphicsCaptureItemInterop,
                    RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
                },
            },
            UI::WindowsAndMessaging::{
                GA_ROOT, GetAncestor, GetDesktopWindow, GetShellWindow, GetWindowThreadProcessId,
                IsWindow,
            },
        },
        core::{BOOL, GUID, HRESULT, IInspectable_Vtbl, IUnknown, Interface, factory},
    };
    use windows_collections::{IIterable, IVectorView};

    pub(super) mod handoff;
    mod input;
    #[cfg(test)]
    mod mode_test;
    mod motion;
    mod wgc;
    use super::{adapters, duplication, monitor, selection};
    use crate::{capture::WorkerSink, error::PlatformError};
    use input::Input;

    // Windows.Graphics.winmd, UniversalApiContract 19. These two optional
    // interfaces are newer than the windows 0.62 projections. Query the actual
    // session and frame, so older Windows builds retain display affinity.
    #[repr(transparent)]
    #[derive(Clone)]
    struct DisplaySession(IUnknown);

    #[repr(C)]
    struct DisplaySessionVtable {
        base: IInspectable_Vtbl,
        set_exclusions: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u64) -> HRESULT,
        get_exclusions: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    // SAFETY: transparent COM pointer, IID and methods in metadata order for
    // IDisplayGraphicsCaptureSession with IIterable/IVectorView<WindowId>.
    unsafe impl Interface for DisplaySession {
        type Vtable = DisplaySessionVtable;
        const IID: GUID = GUID::from_u128(0xbb91f61b_218a_587d_8580_2701a74c0525);
    }

    #[repr(transparent)]
    #[derive(Clone)]
    struct Frame3(IUnknown);

    #[repr(C)]
    struct Frame3Vtable {
        base: IInspectable_Vtbl,
        configuration_iteration: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    }

    // SAFETY: IDirect3D11CaptureFrame3 adds one UInt64 property to IInspectable.
    unsafe impl Interface for Frame3 {
        type Vtable = Frame3Vtable;
        const IID: GUID = GUID::from_u128(0x71616dc8_fea5_5741_a3d8_591acc39a9ee);
    }

    fn exclude_overlay(session: &GraphicsCaptureSession, windows: &[WindowHandle]) -> Option<u64> {
        let display = session.cast::<DisplaySession>().ok()?;
        let wanted = windows
            .iter()
            .map(|w| u64::try_from(w.0).ok().map(|value| WindowId { Value: value }))
            .collect::<Option<Vec<_>>>()?;
        let ids = IIterable::<WindowId>::from(wanted.clone());
        let mut iteration = 0_u64;
        // SAFETY: `display` and `ids` own both COM references throughout the call.
        // The output is a writable UInt64, as declared by SetWindowExclusionList.
        unsafe {
            (display.vtable().set_exclusions)(display.as_raw(), ids.as_raw(), &raw mut iteration)
        }
        .ok()
        .ok()?;
        let mut list = std::ptr::null_mut();
        // SAFETY: writable, initially null IVectorView<WindowId> out pointer.
        unsafe { (display.vtable().get_exclusions)(display.as_raw(), &raw mut list) }.ok().ok()?;
        if list.is_null() {
            return None;
        }
        // SAFETY: a successful GetWindowExclusionList transfers one owned
        // IVectorView<WindowId> reference. The wrapper releases it on all exits.
        let actual = unsafe { IVectorView::<WindowId>::from_raw(list) };
        let count = actual.Size().ok()?;
        if usize::try_from(count).ok()? != wanted.len() {
            return None;
        }
        let confirmed = (0..count).map(|i| actual.GetAt(i).ok()).collect::<Option<Vec<_>>>()?;
        wanted.iter().all(|id| confirmed.contains(id)).then_some(iteration)
    }

    fn frame_iteration(frame: &Direct3D11CaptureFrame) -> Option<u64> {
        let frame = frame.cast::<Frame3>().ok()?;
        let mut iteration = 0_u64;
        // SAFETY: QueryInterface succeeded and iteration points to a live UInt64.
        unsafe { (frame.vtable().configuration_iteration)(frame.as_raw(), &raw mut iteration) }
            .ok()
            .ok()?;
        Some(iteration)
    }

    /// Keep a handle to the actual child. A numeric PID alone can be reused
    /// between the asynchronous exclusion request and its acknowledgement.
    struct UiProcess {
        pid: u32,
        handle: OwnedHandle,
    }

    impl UiProcess {
        fn open(pid: u32) -> Option<Self> {
            use windows::Win32::System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
                Threading::{OpenProcess, PROCESS_SYNCHRONIZE},
            };
            if pid == 0 || pid == std::process::id() {
                return None;
            }
            // SAFETY: only request the right to poll termination. Never inherit it.
            let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.ok()?;
            // SAFETY: OpenProcess returned a fresh, uniquely-owned kernel handle.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw.0) };
            // SAFETY: read-only process snapshot, no shared pointers.
            let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
            // SAFETY: a successful snapshot returns a unique CloseHandle resource.
            let snapshot = unsafe { windows::core::Owned::new(raw) };
            let mut entry = PROCESSENTRY32W {
                dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).ok()?,
                ..Default::default()
            };
            // SAFETY: initialized entry of the declared size and live snapshot.
            unsafe { Process32FirstW(*snapshot, &raw mut entry) }.ok()?;
            while entry.th32ProcessID != pid {
                // SAFETY: entry and snapshot both outlive the enumeration.
                unsafe { Process32NextW(*snapshot, &raw mut entry) }.ok()?;
            }
            let child = Self { pid, handle };
            (entry.th32ParentProcessID == std::process::id() && child.alive()).then_some(child)
        }

        fn alive(&self) -> bool {
            // SAFETY: borrowed, still-owned process handle, non-blocking wait.
            unsafe { WaitForSingleObject(HANDLE(self.handle.as_raw_handle()), 0) == WAIT_TIMEOUT }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Owner {
        pid: u32,
        thread: u32,
    }

    impl Owner {
        fn allowed(self, ui_pid: Option<u32>) -> bool {
            self.thread != 0
                && self.pid != 0
                && (self.pid == std::process::id() || Some(self.pid) == ui_pid)
        }

        fn of(window: WindowHandle) -> Option<Self> {
            let hwnd = HWND(window.0 as *mut c_void);
            let mut pid = 0;
            // SAFETY: ownership query writes only the PID. Hidden top-level
            // windows must be eligible before they can be shown.
            let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
            if thread == 0 || pid == 0 {
                return None;
            }
            // SAFETY: read-only hierarchy query on the borrowed HWND.
            if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
                return None;
            }
            Some(Self { pid, thread })
        }
    }

    #[derive(Clone, Default, PartialEq, Eq)]
    struct FilterRequest {
        generation: i32,
        windows: Arc<[WindowHandle]>,
        owners: Arc<[Owner]>,
    }
    impl FilterRequest {
        fn invalidate(&mut self) -> i32 {
            let generation = self.generation.checked_add(1).unwrap_or(1);
            *self = Self { generation, ..Self::default() };
            generation
        }

        fn checked(
            generation: i32,
            windows: &[WindowHandle],
            child: Option<&UiProcess>,
        ) -> Option<Self> {
            // A normal group is the panel, overlay, toast and up to 16 glass
            // panes. Reject malformed or duplicate entries rather than silently
            // omitting any of the requested protections.
            if windows.is_empty() || windows.len() > 64 {
                return None;
            }
            let mut owners = Vec::with_capacity(windows.len());
            for (index, &window) in windows.iter().enumerate() {
                if windows.get(..index)?.contains(&window) {
                    return None;
                }
                owners.push(Owner::of(window)?);
            }
            let request = Self { generation, windows: windows.into(), owners: owners.into() };
            request.authorized(child).then_some(request)
        }

        fn authorized(&self, child: Option<&UiProcess>) -> bool {
            let ui_pid = child.filter(|c| c.alive()).map(|c| c.pid);
            !self.windows.is_empty()
                && self.windows.len() == self.owners.len()
                && self.owners.iter().all(|owner| owner.allowed(ui_pid))
        }

        fn valid(&self, child: Option<&UiProcess>) -> bool {
            // Reject a reused HWND, including a change from the parent to its
            // own child, and re-check process liveness after all HWND queries.
            self.windows
                .iter()
                .zip(self.owners.iter())
                .all(|(&window, &owner)| Owner::of(window) == Some(owner))
                && self.authorized(child)
        }
    }

    #[derive(Clone, Default)]
    struct Registry {
        request: FilterRequest,
        child: Option<Arc<UiProcess>>,
    }

    static FILTER: std::sync::LazyLock<Mutex<Registry>> =
        std::sync::LazyLock::new(|| Mutex::new(Registry::default()));

    pub(super) fn set_ui_process(pid: u32) {
        // Only the parent registers children. Serialize process changes with
        // request generation changes. The video thread never waits for this.
        let Ok(mut state) = FILTER.lock() else { return };
        if state.child.as_ref().is_some_and(|c| c.pid == pid && c.alive()) {
            return;
        }
        state.request.invalidate();
        state.child = UiProcess::open(pid).map(Arc::new);
    }

    pub(super) fn is_ui_process(pid: u32) -> bool {
        let child = FILTER.lock().ok().and_then(|state| state.child.clone());
        child.is_some_and(|c| c.pid == pid && c.alive())
    }

    pub(super) fn request_overlay_filter(windows: &[WindowHandle]) -> i32 {
        // Revoke any in-flight confirmation first. Neither DwmFlush nor HWND
        // queries hold the registry lock. A later request or detach wins.
        let (generation, child) = {
            let Ok(mut state) = FILTER.lock() else {
                return 0;
            };
            (state.request.invalidate(), state.child.clone())
        };
        let Some(request) = FilterRequest::checked(generation, windows, child.as_deref()) else {
            return 0;
        };
        // SAFETY: synchronize the compositor once when the list changes.
        if unsafe { DwmFlush() }.is_err() || !request.valid(child.as_deref()) {
            return 0;
        }
        let Ok(mut state) = FILTER.lock() else {
            return 0;
        };
        if state.request.generation != generation {
            return 0;
        }
        state.request = request;
        generation
    }

    #[derive(Default)]
    struct MonitorFilter {
        confirmed: FilterRequest,
        current: FilterRequest,
        pending: Option<u64>,
    }

    impl MonitorFilter {
        fn update(
            &mut self,
            sink: &WorkerSink,
            session: &GraphicsCaptureSession,
            frame: &Direct3D11CaptureFrame,
        ) {
            // Take a snapshot without holding a lock across Windows calls,
            // message delivery or another frame. Retry contention next frame.
            let Some(snapshot) = FILTER.try_lock().ok().map(|guard| guard.clone()) else {
                return;
            };
            let request = snapshot.request;
            let child = snapshot.child.as_deref();
            if request != self.current {
                if request.windows.is_empty() {
                    // Cancellation revokes authorization. Do not remove the last
                    // WGC protections in the middle of swapping two groups.
                    self.current = request;
                    self.pending = None;
                    return;
                }
                let valid = request.valid(child);
                // Re-check the generation after native HWND queries. If a
                // detach/replacement has started, retry from a fresh snapshot.
                if !FILTER.try_lock().is_ok_and(|state| state.request == request) {
                    return;
                }
                self.current = request.clone();
                self.pending = None;
                if valid {
                    self.pending = exclude_overlay(session, &request.windows);
                }
                if self.pending.is_some() {
                    // This frame predates the SetWindowExclusionList call.
                    return;
                }
            } else if let Some(needed) = self.pending.take() {
                if let Some(applied) = frame_iteration(frame) {
                    if applied < needed {
                        self.pending = Some(needed);
                        return;
                    }
                    if request.valid(child) {
                        // Never confirm a stale request if the overlay was
                        // hidden or recreated while WGC applied the filter.
                        let Ok(state) = FILTER.try_lock() else {
                            // Contention is not an acknowledgement. Retry on the
                            // next frame unless the request has since changed.
                            self.pending = Some(needed);
                            return;
                        };
                        let current = state.request == request;
                        drop(state);
                        if current {
                            self.confirmed = request.clone();
                            sink.emit_event(CaptureEvent::OverlayFilter(request.generation));
                        }
                        return;
                    }
                }
            } else {
                return;
            }
            sink.emit_event(CaptureEvent::Log(
                "WGC · окна VOID защищены от захвата до подтверждения фильтра".into(),
            ));
        }
    }

    pub(super) struct WinRtApartment(std::marker::PhantomData<std::rc::Rc<()>>);

    impl WinRtApartment {
        pub(super) fn init() -> Result<Self, PlatformError> {
            // SAFETY: initializes WinRT MTA on this dedicated capture worker thread.
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|e| PlatformError::Win32 {
                action: "RoInitialize",
                detail: e.to_string(),
            })?;
            Ok(Self(std::marker::PhantomData))
        }
    }

    impl Drop for WinRtApartment {
        fn drop(&mut self) {
            // SAFETY: balances `RoInitialize` on the same worker thread.
            unsafe { RoUninitialize() };
        }
    }

    struct WakeEvent {
        handle: HANDLE,
        closed: AtomicBool,
    }

    // SAFETY: Win32 event HANDLE is safe to signal across threads via `SetEvent`.
    unsafe impl Send for WakeEvent {}
    // SAFETY: Win32 event HANDLE is safe to signal concurrently via `SetEvent`.
    unsafe impl Sync for WakeEvent {}

    impl WakeEvent {
        fn new() -> Result<Self, PlatformError> {
            // SAFETY: creates an unnamed auto-reset event.
            let handle = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
                PlatformError::Win32 { action: "CreateEventW", detail: e.to_string() }
            })?;
            Ok(Self { handle, closed: AtomicBool::new(false) })
        }

        fn signal(&self) {
            // SAFETY: `self.handle` stays live until `WakeEvent` drops after event handlers revoke.
            let _ = unsafe { SetEvent(self.handle) };
        }
    }

    impl Drop for WakeEvent {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                // SAFETY: uniquely owned event handle.
                let _ = unsafe { CloseHandle(self.handle) };
            }
        }
    }

    struct Gpu {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        video: ID3D11VideoDevice,
        processor: ID3D11VideoContext1,
    }

    impl Gpu {
        fn create_device(
            adapter: &IDXGIAdapter1,
            video: bool,
        ) -> Result<(ID3D11Device, ID3D11DeviceContext), PlatformError> {
            let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            if video {
                flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            }
            let mut device = None;
            let mut context = None;
            // SAFETY: adapter is a borrowed live COM object. UNKNOWN is required
            // for explicit adapters, and both output slots live through this call.
            unsafe {
                D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    Some(&raw mut context),
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "D3D11CreateDevice",
                detail: e.to_string(),
            })?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err(PlatformError::msg("Не удалось создать устройство D3D11"));
            };
            let multithread: ID3D11Multithread = context.cast().map_err(|e| {
                PlatformError::Win32 { action: "ID3D11Multithread", detail: e.to_string() }
            })?;
            // SAFETY: set protection on the live context before sharing it with WGC and FFmpeg.
            let _ = unsafe { multithread.SetMultithreadProtected(true) };
            Ok((device, context))
        }

        fn init(adapter: &IDXGIAdapter1) -> Result<Self, PlatformError> {
            let (device, context) = Self::create_device(adapter, true)?;
            let video: ID3D11VideoDevice = device.cast().map_err(|e| PlatformError::Win32 {
                action: "ID3D11VideoDevice",
                detail: e.to_string(),
            })?;
            let processor: ID3D11VideoContext1 = context.cast().map_err(|e| {
                PlatformError::Win32 { action: "ID3D11VideoContext1", detail: e.to_string() }
            })?;
            Ok(Self { device, context, video, processor })
        }

        fn wgc_device(device: &ID3D11Device) -> Result<IDirect3DDevice, PlatformError> {
            let dxgi: IDXGIDevice = device.cast().map_err(|e| PlatformError::Win32 {
                action: "IDXGIDevice",
                detail: e.to_string(),
            })?;
            // SAFETY: wraps our DXGI device into a WinRT `IDirect3DDevice`.
            let inspectable =
                unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(|e| {
                    PlatformError::Win32 {
                        action: "CreateDirect3D11DeviceFromDXGIDevice",
                        detail: e.to_string(),
                    }
                })?;
            inspectable.cast().map_err(|e| PlatformError::Win32 {
                action: "IDirect3DDevice",
                detail: e.to_string(),
            })
        }
    }

    fn create_factory() -> Result<IDXGIFactory1, PlatformError> {
        // SAFETY: creates a DXGI factory for adapter and HDR enumeration.
        unsafe { CreateDXGIFactory1() }.map_err(|e| PlatformError::Win32 {
            action: "CreateDXGIFactory1",
            detail: e.to_string(),
        })
    }

    pub(super) fn available_encoders() -> Vec<Encoder> {
        let cards = create_factory()
            .map_or_else(|_| Vec::new(), |factory| adapters::enumerate(&factory, |_| {}));
        selection::available(&cards, encoder_present)
    }

    pub(super) fn graphics_cards() -> Vec<String> {
        let mut lines = Vec::new();
        match create_factory() {
            Ok(factory) => {
                let cards = adapters::enumerate(&factory, |problem| lines.push(problem));
                lines.extend(
                    cards
                        .iter()
                        .map(|card| format!("{} · {}", card.name(), card.device.driver_info())),
                );
            }
            Err(error) => lines.push(error.to_string()),
        }
        lines
    }

    fn check_sdr(dxgi: &IDXGIFactory1, display: HMONITOR) -> Result<(), PlatformError> {
        if display.is_invalid() {
            return Ok(());
        }
        for adapter_idx in 0_u32.. {
            // SAFETY: enumerates adapters.
            let Ok(adapter) = (unsafe { dxgi.EnumAdapters1(adapter_idx) }) else {
                return Ok(());
            };
            for out_idx in 0_u32.. {
                // SAFETY: enumerates outputs per adapter.
                let Ok(output) = (unsafe { adapter.EnumOutputs(out_idx) }) else {
                    break;
                };
                let Ok(out6) = output.cast::<IDXGIOutput6>() else {
                    continue;
                };
                // SAFETY: queries output HDR color space.
                let Ok(desc) = (unsafe { out6.GetDesc1() }) else {
                    continue;
                };
                if desc.Monitor != display {
                    continue;
                }
                if desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                    return Err(PlatformError::msg(
                        "Дисплей работает в HDR. Включите SDR в параметрах экрана и повторите захват.",
                    ));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    struct StreamGuard([D3D11_VIDEO_PROCESSOR_STREAM; 1]);

    impl StreamGuard {
        fn new(frame_index: u32, input: &ID3D11VideoProcessorInputView) -> Self {
            Self([D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: BOOL(1),
                InputFrameOrField: frame_index,
                pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
                ..Default::default()
            }])
        }
    }

    impl Drop for StreamGuard {
        fn drop(&mut self) {
            if let Some(slot) = self.0.first_mut() {
                // SAFETY: `StreamGuard` uniquely owns the cloned COM reference stored in `pInputSurface`.
                unsafe { std::mem::ManuallyDrop::drop(&mut slot.pInputSurface) };
            }
        }
    }

    struct Converter {
        formats: Option<ID3D11VideoProcessorEnumerator>,
        processor: Option<ID3D11VideoProcessor>,
        input_tex: Option<ID3D11Texture2D>,
        input_view: Option<ID3D11VideoProcessorInputView>,
        output_views: [Option<ID3D11VideoProcessorOutputView>; 8],
        size: SizeInt32,
        frame_index: u32,
        try_direct: bool,
        width: i32,
        height: i32,
        fps: i32,
    }

    impl Converter {
        const fn new(width: i32, height: i32, fps: i32) -> Self {
            Self {
                formats: None,
                processor: None,
                input_tex: None,
                input_view: None,
                output_views: [const { None }; 8],
                size: SizeInt32 { Width: 0, Height: 0 },
                frame_index: 0,
                try_direct: false,
                width,
                height,
                fps,
            }
        }

        #[allow(clippy::too_many_lines)]
        fn resize(&mut self, gpu: &Gpu, src: SizeInt32) -> Result<(), PlatformError> {
            self.output_views = [const { None }; 8];
            self.input_view = None;
            self.input_tex = None;
            self.processor = None;
            self.formats = None;
            self.frame_index = 0;
            self.size = src;

            let fps_u32 = u32::try_from(self.fps.max(1)).unwrap_or(60);
            let src_w = u32::try_from((src.Width + 1) & !1).unwrap_or(2);
            let src_h = u32::try_from((src.Height + 1) & !1).unwrap_or(2);
            let dst_w = u32::try_from(self.width).unwrap_or(1920);
            let dst_h = u32::try_from(self.height).unwrap_or(1080);

            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: fps_u32, Denominator: 1 },
                InputWidth: src_w,
                InputHeight: src_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: fps_u32, Denominator: 1 },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            // SAFETY: creates video processor enumerator on `gpu.video`.
            let formats = unsafe { gpu.video.CreateVideoProcessorEnumerator(&raw const desc) }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateVideoProcessorEnumerator",
                    detail: e.to_string(),
                })?;
            let enum1: ID3D11VideoProcessorEnumerator1 =
                formats.cast().map_err(|e| PlatformError::Win32 {
                    action: "ID3D11VideoProcessorEnumerator1",
                    detail: e.to_string(),
                })?;
            let src_space = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            let dst_space = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
            // SAFETY: checks driver BGRA -> NV12 BT.709 support.
            let supported = unsafe {
                enum1.CheckVideoProcessorFormatConversion(
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    src_space,
                    DXGI_FORMAT_NV12,
                    dst_space,
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "CheckVideoProcessorFormatConversion",
                detail: e.to_string(),
            })?;
            if !supported.as_bool() {
                return Err(PlatformError::msg(
                    "Драйвер D3D11 не поддерживает BGRA → NV12 BT.709.",
                ));
            }
            // SAFETY: creates video processor instance.
            let vp = unsafe { gpu.video.CreateVideoProcessor(&formats, 0) }.map_err(|e| {
                PlatformError::Win32 { action: "CreateVideoProcessor", detail: e.to_string() }
            })?;

            self.try_direct = (src.Width & 1) == 0 && (src.Height & 1) == 0;
            let scale = (f64::from(self.width) / f64::from(src.Width))
                .min(f64::from(self.height) / f64::from(src.Height));
            #[allow(clippy::cast_possible_truncation)]
            let fit_w =
                ((f64::from(src.Width).mul_add(scale, 0.5)) as i32 & !1).clamp(2, self.width);
            #[allow(clippy::cast_possible_truncation)]
            let fit_h =
                ((f64::from(src.Height).mul_add(scale, 0.5)) as i32 & !1).clamp(2, self.height);
            let off_x = ((self.width - fit_w) / 2) & !1;
            let off_y = ((self.height - fit_h) / 2) & !1;
            let area = RECT { left: 0, top: 0, right: src.Width, bottom: src.Height };
            let fit = RECT { left: off_x, top: off_y, right: off_x + fit_w, bottom: off_y + fit_h };
            let full = RECT { left: 0, top: 0, right: self.width, bottom: self.height };
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 },
                },
            };
            // SAFETY: configures color spaces, letterboxing, and frame format on `vp`.
            unsafe {
                gpu.processor.VideoProcessorSetStreamFrameFormat(
                    &vp,
                    0,
                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                );
            }
            // SAFETY: disables automatic driver processing.
            unsafe { gpu.processor.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false) };
            // SAFETY: sets input RGB BT.709 color space.
            unsafe { gpu.processor.VideoProcessorSetStreamColorSpace1(&vp, 0, src_space) };
            // SAFETY: sets output YCbCr BT.709 studio-range color space.
            unsafe { gpu.processor.VideoProcessorSetOutputColorSpace1(&vp, dst_space) };
            // SAFETY: sets source crop rect.
            unsafe {
                gpu.processor.VideoProcessorSetStreamSourceRect(
                    &vp,
                    0,
                    true,
                    Some(&raw const area),
                );
            }
            // SAFETY: sets aspect-preserving destination rect.
            unsafe {
                gpu.processor.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&raw const fit));
            }
            // SAFETY: sets full output target rect.
            unsafe {
                gpu.processor.VideoProcessorSetOutputTargetRect(&vp, true, Some(&raw const full));
            }
            // SAFETY: sets solid black letterbox background.
            unsafe {
                gpu.processor.VideoProcessorSetOutputBackgroundColor(&vp, false, &raw const black);
            }

            self.formats = Some(formats);
            self.processor = Some(vp);
            Ok(())
        }

        fn acquire_output(
            &mut self,
            gpu: &Gpu,
            encoder: &mut VideoEncoder,
            size: SizeInt32,
        ) -> Result<Option<usize>, PlatformError> {
            if size.Width != self.size.Width || size.Height != self.size.Height {
                self.resize(gpu, size)?;
            }
            let Some((slot, texture)) = encoder.acquire_surface() else {
                return Ok(None);
            };
            if texture.is_null() {
                return Err(PlatformError::msg("Пустая выходная текстура NV12"));
            }
            let Some(view) = self.output_views.get_mut(slot) else {
                return Err(PlatformError::msg("Неверный слот текстуры NV12"));
            };
            if view.is_some() {
                return Ok(Some(slot));
            }
            let Some(formats) = &self.formats else {
                return Err(PlatformError::msg("Видеопроцессор D3D11 не инициализирован"));
            };
            // SAFETY: acquire_surface returns the ID3D11Texture2D owned by
            // this encoder's slot. The encoder stays borrowed, and the view
            // takes its own reference before this resource borrow ends.
            let resource = unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) }
                .ok_or_else(|| PlatformError::msg("Не удалось получить ID3D11Texture2D"))?;
            let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPOV {
                        MipSlice: 0,
                    },
                },
            };
            // SAFETY: resource and formats refer to this GPU. The output
            // slot is empty, exclusively borrowed and valid through the call.
            unsafe {
                gpu.video.CreateVideoProcessorOutputView(
                    resource,
                    formats,
                    &raw const desc,
                    Some(&raw mut *view),
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "CreateVideoProcessorOutputView",
                detail: e.to_string(),
            })?;
            if view.is_none() {
                return Err(PlatformError::msg("Не создана выходная поверхность NV12"));
            }
            Ok(Some(slot))
        }

        #[allow(clippy::too_many_lines)]
        fn convert(
            &mut self,
            gpu: &Gpu,
            texture: &ID3D11Texture2D,
            slot: usize,
        ) -> Result<(), PlatformError> {
            let (Some(formats), Some(vp)) = (self.formats.as_ref(), self.processor.as_ref()) else {
                return Err(PlatformError::msg("Видеопроцессор D3D11 не инициализирован"));
            };
            let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: the source frame lease remains alive until the GPU reads have been issued.
            unsafe { texture.GetDesc(&raw mut tex_desc) };
            #[cfg(test)]
            mode_test::simulate_old_width(&mut tex_desc);
            if tex_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                || tex_desc.ArraySize != 1
                || tex_desc.SampleDesc.Count != 1
            {
                return Err(PlatformError::msg("Неподдерживаемый формат текстуры захвата."));
            }
            if tex_desc.Width < self.size.Width.cast_unsigned()
                || tex_desc.Height < self.size.Height.cast_unsigned()
            {
                // ContentSize can already be the new mode while WGC still
                // lends a texture from the old pool. Never blit past its bounds.
                return Err(PlatformError::StaleSurface);
            }

            let Some(out_view) = self.output_views.get(slot).and_then(Option::as_ref) else {
                return Err(PlatformError::msg("Нет выходного view NV12"));
            };

            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };

            if self.try_direct {
                if tex_desc.Width == u32::try_from(self.size.Width).unwrap_or(0)
                    && tex_desc.Height == u32::try_from(self.size.Height).unwrap_or(0)
                {
                    let mut borrowed_view = None;
                    // SAFETY: attempts zero-copy video processor input view on the live WGC texture.
                    let ok = unsafe {
                        gpu.video.CreateVideoProcessorInputView(
                            texture,
                            formats,
                            &raw const in_desc,
                            Some(&raw mut borrowed_view),
                        )
                    }
                    .is_ok();
                    if ok && let Some(bv) = borrowed_view {
                        let stream = StreamGuard::new(self.frame_index, &bv);
                        // SAFETY: converts BGRA -> NV12 directly on GPU without an intermediate copy.
                        let blt_ok = unsafe {
                            gpu.processor.VideoProcessorBlt(
                                vp,
                                out_view,
                                self.frame_index,
                                &stream.0,
                            )
                        }
                        .is_ok();
                        drop(stream);
                        drop(bv);
                        if blt_ok {
                            self.frame_index = self.frame_index.wrapping_add(1);
                            return Ok(());
                        }
                    }
                }
                self.try_direct = false;
            }

            if self.input_tex.is_none() {
                let tex_desc = D3D11_TEXTURE2D_DESC {
                    Width: u32::try_from((self.size.Width + 1) & !1).unwrap_or(2),
                    Height: u32::try_from((self.size.Height + 1) & !1).unwrap_or(2),
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: u32::try_from(D3D11_BIND_RENDER_TARGET.0).unwrap_or(0),
                    ..Default::default()
                };
                let mut created = None;
                // SAFETY: creates reusable BGRA staging texture for incompatible/odd-sized surfaces.
                unsafe {
                    gpu.device.CreateTexture2D(&raw const tex_desc, None, Some(&raw mut created))
                }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateTexture2D",
                    detail: e.to_string(),
                })?;
                let Some(tex) = created else {
                    return Err(PlatformError::msg("Не удалось создать текстуру BGRA"));
                };
                let mut view = None;
                // SAFETY: creates input view bound to our reusable BGRA texture.
                unsafe {
                    gpu.video.CreateVideoProcessorInputView(
                        &tex,
                        formats,
                        &raw const in_desc,
                        Some(&raw mut view),
                    )
                }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateVideoProcessorInputView",
                    detail: e.to_string(),
                })?;
                self.input_tex = Some(tex);
                self.input_view = view;
            }

            let (Some(in_tex), Some(in_view)) = (self.input_tex.as_ref(), self.input_view.as_ref())
            else {
                return Err(PlatformError::msg("Нет входной текстуры BGRA"));
            };
            let region = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: u32::try_from(self.size.Width).unwrap_or(0),
                bottom: u32::try_from(self.size.Height).unwrap_or(0),
                back: 1,
            };
            // SAFETY: copies WGC surface region into our reusable even-sized BGRA texture.
            unsafe {
                gpu.context.CopySubresourceRegion(
                    in_tex,
                    0,
                    0,
                    0,
                    0,
                    texture,
                    0,
                    Some(&raw const region),
                );
            };
            let stream = StreamGuard::new(self.frame_index, in_view);
            // SAFETY: converts BGRA -> NV12 on GPU into `out_view`.
            let blt_res = unsafe {
                gpu.processor.VideoProcessorBlt(vp, out_view, self.frame_index, &stream.0)
            };
            drop(stream);
            self.frame_index = self.frame_index.wrapping_add(1);
            blt_res.map_err(|e| PlatformError::Win32 {
                action: "VideoProcessorBlt",
                detail: e.to_string(),
            })
        }
    }

    // Local to the video worker. Release processor views before the FFmpeg
    // surfaces they reference, and drop the D3D device last on early return.
    struct Pipeline {
        converter: Converter,
        encoder: VideoEncoder,
        wgc_device: IDirect3DDevice,
        gpu: Gpu,
    }

    impl Pipeline {
        fn open(
            card: &adapters::GraphicsAdapter,
            size: SizeInt32,
            config: VideoEncoderConfig,
        ) -> Result<Self, PlatformError> {
            let gpu = Gpu::init(&card.handle)?;
            let wgc_device = Gpu::wgc_device(&gpu.device)?;
            // Reject unsupported BGRA -> NV12 paths while another device can
            // still be selected, not after the first frame reaches the session.
            let mut converter = Converter::new(config.width, config.height, config.fps);
            converter.resize(&gpu, size)?;
            // SAFETY: gpu owns the live ID3D11Device for the entire call.
            // VideoEncoder borrows it here, acquiring its own reference if retained.
            let mut encoder = unsafe { VideoEncoder::new(gpu.device.as_raw(), config) }?;
            // Check a real pool texture before WGC starts. Merely acquiring a
            // slot advances the cursor without submitting or holding a frame.
            if converter.acquire_output(&gpu, &mut encoder, size)?.is_none() {
                return Err(PlatformError::msg("Нет доступной поверхности NV12"));
            }
            Ok(Self { converter, encoder, wgc_device, gpu })
        }
    }

    struct CaptureGuard {
        pool: Option<Direct3D11CaptureFramePool>,
        session: Option<GraphicsCaptureSession>,
    }

    impl Drop for CaptureGuard {
        fn drop(&mut self) {
            if let Some(session) = self.session.take() {
                let _ = session.Close();
            }
            if let Some(pool) = self.pool.take() {
                let _ = pool.Close();
            }
        }
    }

    /// Optional diagnostic. Read only the frame configuration number. This
    /// code never requests the pixel surface and has no encoder or audio path.
    pub(super) fn probe_exclusions(windows: &[WindowHandle]) -> Option<(bool, bool)> {
        let _apartment = WinRtApartment::init().ok()?;
        // Test the same verified recorder and renderer windows as a live session.
        let child = FILTER.lock().ok()?.child.clone();
        let request = FilterRequest::checked(1, windows, child.as_deref())?;
        let panel = HWND(windows.first()?.0 as *mut c_void);
        // SAFETY: the target belongs to this process and was validated above.
        let display = unsafe {
            MonitorFromWindow(panel, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST)
        };
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        // SAFETY: display is a borrowed HMONITOR on the same desktop.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(display) }.ok()?;
        // The exclusion probe needs only a BGRA capture device. No video
        // processor, vendor-specific driver or FFmpeg encoder is required.
        let dev = adapters::enumerate(&create_factory().ok()?, |_| {}).iter().find_map(|card| {
            let (device, _context) = Gpu::create_device(&card.device.handle, false).ok()?;
            Gpu::wgc_device(&device).ok()
        })?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item.Size().ok()?,
        )
        .ok()?;
        let session = pool.CreateCaptureSession(&item).ok()?;
        let _guard = CaptureGuard { pool: Some(pool.clone()), session: Some(session.clone()) };
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture().ok()?;
        let borderless = matches!(session.IsBorderRequired(), Ok(false));
        if !request.valid(child.as_deref()) {
            return None;
        }
        let Some(expected) = exclude_overlay(&session, windows) else {
            return Some((borderless, false));
        };
        for _ in 0..100 {
            if let Ok(frame) = pool.TryGetNextFrame() {
                let applied = frame_iteration(&frame).is_some_and(|n| n >= expected);
                let _ = frame.Close();
                if applied {
                    return Some((borderless, request.valid(child.as_deref())));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
        Some((borderless, false))
    }

    pub(super) fn run_video(
        sink: &WorkerSink,
        source: &Source,
        settings: &Settings,
    ) -> Result<(), PlatformError> {
        run_with(sink, source, settings, monitor::Screen::presentation)
    }

    #[allow(clippy::too_many_lines)]
    fn run_with(
        sink: &WorkerSink,
        source: &Source,
        settings: &Settings,
        mut presentation: impl FnMut(monitor::Screen) -> monitor::Presentation,
    ) -> Result<(), PlatformError> {
        let _apartment = WinRtApartment::init()?;
        if let Ok(info) = AnalyticsInfo::VersionInfo()
            && let Ok(ver_str) = info.DeviceFamilyVersion()
            && let Ok(v) = ver_str.to_string_lossy().parse::<u64>()
        {
            sink.emit_event(CaptureEvent::Log(format!(
                "Windows, сборка {}.{}",
                (v >> 16) & 0xFFFF,
                v & 0xFFFF
            )));
        }

        let target = source.hwnd;
        let width = settings.width;
        let height = settings.height;
        let fps = settings.fps;
        let bitrate = settings.mbps.saturating_mul(1_000_000);
        let fast = settings.fast_nvenc;
        if target == 0 || width < 2 || height < 2 || (width & 1) != 0 || (height & 1) != 0 {
            return Err(PlatformError::msg(
                "Проверьте выбранное окно, размер видео, частоту и битрейт.",
            ));
        }
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(PlatformError::msg(
                "Захват Windows Graphics Capture недоступен. Проверьте параметры конфиденциальности.",
            ));
        }

        let window = HWND(target as *mut c_void);
        let same_window = || {
            let mut pid = 0;
            // SAFETY: read back the owner of the captured HWND, never retarget it.
            let thread = unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
            thread != 0 && pid != 0 && pid == source.pid
        };
        if !source.monitor {
            // SAFETY: validates that target HWND is a real application window.
            let invalid = !unsafe { IsWindow(Some(window)) }.as_bool()
                || !same_window()
                // SAFETY: rejects desktop window.
                || window == unsafe { GetDesktopWindow() }
                // SAFETY: rejects shell window.
                || window == unsafe { GetShellWindow() };
            if invalid {
                return Err(PlatformError::msg(
                    "Выберите доступное окно игры. Для записи экрана выберите монитор явно.",
                ));
            }
        }
        let get_display = || {
            if source.monitor {
                HMONITOR(target as *mut c_void)
            } else {
                // SAFETY: queries monitor hosting the captured window.
                unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONULL) }
            }
        };

        let mut dxgi = create_factory()?;
        let mut current_display = get_display();
        check_sdr(&dxgi, current_display)?;

        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| {
                PlatformError::Win32 {
                    action: "IGraphicsCaptureItemInterop",
                    detail: e.to_string(),
                }
            })?;
        let mut identity = None;
        let mut display = None;
        let mut window_item: Option<GraphicsCaptureItem> = None;
        let pool_size = if source.monitor {
            let (id, screen) = monitor::Monitor::identify(current_display)
                .ok_or_else(|| PlatformError::msg("Выбранный монитор недоступен."))?;
            identity = Some(id);
            display = Some(screen);
            screen.size()
        } else {
            // SAFETY: same_window checks the selected HWND before and after the call.
            let item: GraphicsCaptureItem =
                unsafe { interop.CreateForWindow(window) }.map_err(|e| PlatformError::Win32 {
                    action: "CreateForWindow",
                    detail: e.to_string(),
                })?;
            if !same_window() {
                return Err(PlatformError::msg("Окно игры сменилось. Выберите источник заново."));
            }
            let size = item.Size().map_err(|e| PlatformError::Win32 {
                action: "GraphicsCaptureItem::Size",
                detail: e.to_string(),
            })?;
            window_item = Some(item);
            size
        };
        if pool_size.Width <= 0 || pool_size.Height <= 0 {
            return Err(PlatformError::msg("Разверните окно игры перед началом захвата."));
        }
        let log = |msg| sink.emit_event(CaptureEvent::Log(msg));
        let opened = selection::open(
            &adapters::enumerate(&dxgi, log),
            settings.encoder,
            encoder_present,
            |card, encoder| {
                if sink.is_stopped() {
                    return Err(PlatformError::msg("Запуск захвата отменён."));
                }
                let config = VideoEncoderConfig { encoder, width, height, fps, bitrate, fast };
                let pipeline = Pipeline::open(card, pool_size, config)?;
                log(format!("{}, FFmpeg {}", card.driver_info(), version_info()));
                Ok(pipeline)
            },
            log,
        );
        if sink.is_stopped() {
            return Ok(());
        }
        let (selected, mut pipeline) = opened?;
        let mut input = if let Some(item) = window_item {
            if !same_window() {
                return Err(PlatformError::msg("Окно игры сменилось. Выберите источник заново."));
            }
            Some(Input::windows(item, &pipeline, sink)?)
        } else {
            None
        };
        sink.emit_event(CaptureEvent::EncoderSelected(selected));
        sink.emit_track(Track {
            id: TrackId::Video,
            width_or_rate: width,
            height_or_channels: height,
            extra: pipeline.encoder.extradata().to_vec(),
        });
        let label = selected.label();
        log(format!(
            "{label} H.264 {} {width}x{height} {fps} fps {} kbps",
            selected.preset(fast),
            bitrate / 1000
        ));
        // SAFETY: reads monotonic tick count for device health checks.
        let started = unsafe { GetTickCount64() };
        let mut next_health = started.saturating_add(1000);
        let mut next_mode = started;
        let windows = crate::system::windows_build();
        let mut mode = input::DesktopMode::new(windows);
        let mut watch = None;
        let mut cadence = input::Cadence::default();
        let mut next_warning = started;
        let mut stale_since = None;
        let mut unavailable = None;
        let mut last_submit_ms = started;
        let mut rearmed = false;
        let mut next_rearm = started;
        let mut clock = FrameClock::new(i64::from(fps));
        let mut captured = 0_u64;
        let mut submitted = 0_u64;
        let mut source_closed = false;
        let mut restart = false;
        let mut restarts_total = 0_u32;
        #[cfg(test)]
        let mut timings = mode_test::Timings::default();
        while !sink.is_stopped() {
            // SAFETY: reads monotonic tick count.
            let now_ms = unsafe { GetTickCount64() };
            let closed = std::mem::take(&mut restart) || input.as_ref().is_some_and(Input::closed);
            if !source.monitor && (closed || (now_ms >= next_health && !same_window())) {
                source_closed = true;
                break;
            }
            if now_ms >= next_health {
                // SAFETY: the encoder and processor both retain this live device.
                unsafe { pipeline.gpu.device.GetDeviceRemovedReason() }.map_err(|e| {
                    PlatformError::Win32 {
                        action: "Видеоустройство потеряно. Запустите повтор заново",
                        detail: e.to_string(),
                    }
                })?;
                if submitted >= 4
                    && !pipeline.encoder.has_output()
                    && now_ms.saturating_sub(started) > 8000
                {
                    return Err(PlatformError::msg(format!(
                        "Нет видеопакетов. Разверните игру и проверьте захват и кодировщик {label}."
                    )));
                }
                if !source.monitor {
                    let screen = get_display();
                    // SAFETY: reads topology validity through an owned factory.
                    if screen != current_display || !unsafe { dxgi.IsCurrent() }.as_bool() {
                        dxgi = create_factory()?;
                        current_display = screen;
                        check_sdr(&dxgi, current_display)?;
                    }
                }
                if !closed
                    && !rearmed
                    && now_ms >= next_rearm
                    && !sink.in_standby()
                    && now_ms.saturating_sub(last_submit_ms) >= 3000
                    && crate::capture::idle_ms().is_some_and(|ms| ms < 1000)
                    && let Some(Input::Windows(reader)) = &mut input
                {
                    rearmed = true;
                    next_rearm = now_ms.saturating_add(15_000);
                    reader.recreate(&pipeline.wgc_device, reader.size, sink)?;
                }
                next_health = now_ms.saturating_add(1000);
            }
            if sink.in_standby() {
                watch = None;
                cadence = input::Cadence::default();
                mode.arm(now_ms);
                std::thread::sleep(std::time::Duration::from_millis(150));
                continue;
            }

            // Mode changes invalidate output handles and may not send another WGC frame.
            // Revalidate this specific monitor independently of the captured content.
            if let Some(id) = &identity
                && (now_ms >= next_mode || closed || input.is_none())
            {
                next_mode = now_ms.saturating_add(180);
                let mut screen = id.current(current_display);
                // SAFETY: IsCurrent is a read-only query on the retained COM factory.
                let topology = !unsafe { dxgi.IsCurrent() }.as_bool();
                let changed =
                    closed || topology || screen != display || screen.is_none() || input.is_none();
                if changed {
                    dxgi = create_factory()?;
                    screen = id.resolve(&dxgi);
                }
                let Some(screen) = screen else {
                    if let Some(old) = input.take() {
                        old.retire(sink)?;
                    }
                    if now_ms.saturating_sub(*unavailable.get_or_insert(now_ms)) > 4000 {
                        return Err(PlatformError::msg(
                            "Выбранный монитор отключён. Выберите источник заново.",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                };
                if changed {
                    if display != Some(screen) {
                        mode = input::DesktopMode::new(windows);
                    }
                    current_display = screen.handle;
                    display = Some(screen);
                    check_sdr(&dxgi, current_display)?;
                }
                let state = presentation(screen);
                let reopen = mode.reopen(state);
                let mut desired = mode.prefer_dxgi(state, now_ms);
                let desktop = input.as_ref().is_some_and(Input::desktop);
                let stalled = state != monitor::Presentation::Desktop
                    && !changed
                    && mode.stalled(now_ms, crate::capture::idle_ms);
                if stalled {
                    if mode.starved() {
                        desired = mode.prefer_dxgi(state, now_ms);
                    }
                    log("Нет новых кадров при активном вводе, переподключаю монитор".into());
                }
                if changed || desired != desktop || stalled || reopen {
                    watch = None;
                    if let Some(old) = input.take() {
                        old.retire(sink)?;
                    }
                    if sink.is_stopped() {
                        break;
                    }
                    match Input::monitor(screen, desired, &interop, &dxgi, &pipeline, sink) {
                        Ok(next) => {
                            // The same dimensions can now refer to a texture from a
                            // different API. Give zero-copy conversion another try.
                            let src = pipeline.converter.size;
                            pipeline.converter.try_direct =
                                (src.Width & 1) == 0 && (src.Height & 1) == 0;
                            mode.arm(now_ms);
                            cadence = input::Cadence::default();
                            if !next.desktop() && desired {
                                mode.unavailable(now_ms);
                            }
                            if unavailable.is_some() || captured > 0 {
                                restarts_total = restarts_total.saturating_add(1);
                            }
                            input = Some(next);
                            unavailable = None;
                            last_submit_ms = now_ms;
                            rearmed = false;
                        }
                        Err(error) => {
                            if mode.needs_watch() && mode.starved() {
                                log(format!("Не удалось открыть WGC · {error} · пробую DXGI"));
                                next_mode = now_ms;
                                continue;
                            }
                            if now_ms.saturating_sub(*unavailable.get_or_insert(now_ms)) > 4000 {
                                return Err(error);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                            continue;
                        }
                    }
                }
            }

            let Some(reader) = input.as_mut() else { continue };
            let desktop = reader.desktop();
            if mode.needs_watch() && !desktop && watch.is_none() {
                watch = motion::MonitorWatch::new(&pipeline.gpu);
                if watch.is_none() {
                    mode.starved();
                    next_mode = now_ms;
                    log("Проверка кадров WGC недоступна · пробую DXGI".into());
                    continue;
                }
            }
            #[cfg(test)]
            let read_time = crate::desktop::now();
            let frame = match reader.next(&pipeline, source.monitor, sink) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(error) if source.monitor => {
                    log(format!("Смена режима захвата · {error}"));
                    if desktop {
                        mode.lost(now_ms);
                    } else if mode.needs_watch() {
                        mode.starved();
                    }
                    restart = true;
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    continue;
                }
                Err(error) => return Err(error),
            };
            mode.arm(now_ms);
            if desktop {
                mode.presented();
                #[cfg(test)]
                mode_test::count_desktop_read();
            }
            captured = captured.saturating_add(1);
            if !handoff::accepts(source, current_display, &frame) {
                // Drain real frames and process WGC protection acknowledgements
                // normally, but never submit a transition surface to the encoder.
                continue;
            }
            #[cfg(test)]
            let received_at = crate::desktop::now();
            let (slot, pts_us, still) =
                match frame.convert(&mut pipeline, &clock, sink, watch.as_mut(), now_ms) {
                    Ok(Some(value)) => value,
                    Ok(None) => continue,
                    Err(PlatformError::StaleSurface) => {
                        drop(frame);
                        // The monitor identity and rectangle may already be current.
                        // Reopen only the reader, keeping the encoder and ring intact.
                        let since = *stale_since.get_or_insert(now_ms);
                        if now_ms.saturating_sub(since) >= 5_000 {
                            return Err(PlatformError::StaleSurface);
                        }
                        if since == now_ms {
                            log("Смена разрешения · пропускаю кадр старого размера".into());
                        }
                        sink.emit_event(CaptureEvent::VideoResize);
                        if source.monitor {
                            restart = true;
                        } else if let Input::Windows(wgc) = reader {
                            wgc.recreate(&pipeline.wgc_device, wgc.size, sink)?;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }
                    Err(error) => {
                        drop(frame);
                        // A WGC frame can still reference the old texture during a display
                        // transition. Retry only on evidence of a source change, never
                        // on an arbitrary encoder or allocation failure.
                        if source.monitor
                            && let Some(id) = &identity
                            && (id.current(current_display) != display || reader.closed())
                        {
                            log(format!("Изменение размера кадра · {error}"));
                            restart = true;
                            sink.emit_event(CaptureEvent::VideoResize);
                            continue;
                        }
                        return Err(error);
                    }
                };
            // Return WGC surfaces immediately. DXGI coalesces desktop changes
            // while we own the frame, so release it just before the next read.
            let lease = match frame {
                input::Frame::Windows(wgc, _) => {
                    drop(wgc);
                    None
                }
                input::Frame::Desktop(dxgi) => Some(dxgi),
            };
            stale_since = None;
            #[cfg(test)]
            let converted_time = crate::desktop::now();
            pipeline.encoder.submit(slot, pts_us, &mut |pkt| {
                sink.emit_packet(TrackId::Video, pkt.pts_us, pkt.duration_us, pkt.is_idr, pkt.data);
            })?;
            clock.submit(pts_us);
            if still && mode.starved() {
                log("WGC · изображение не меняется · пробую DXGI на том же мониторе".into());
                next_mode = now_ms;
            }
            #[cfg(test)]
            timings.submit(pts_us, read_time, received_at, converted_time, crate::desktop::now());
            if let Some(slow) = cadence.observe(pts_us, fps)
                && crate::capture::idle_ms().is_some_and(|ms| ms < 1000)
            {
                let switch = slow.sustained && mode.starved();
                if switch || now_ms >= next_warning {
                    let backend = if desktop { "DXGI" } else { "WGC" };
                    let change = if switch { " · переключаю захват" } else { "" };
                    log(format!(
                        "{backend} · {} из {fps} кадр/с, пауз {}, до {} мс{change}",
                        slow.fps, slow.gaps, slow.worst_ms
                    ));
                    next_warning = now_ms.saturating_add(30_000);
                }
                if switch {
                    next_mode = now_ms;
                }
            }
            last_submit_ms = now_ms;
            rearmed = false;
            submitted = submitted.saturating_add(1);
            if lease.is_some() && !sink.is_stopped() && !sink.in_standby() {
                let wait = clock.wait_us(crate::desktop::now());
                if wait >= 1000 {
                    std::thread::sleep(std::time::Duration::from_micros(wait));
                }
            }
            drop(lease);
        }
        drop(input);
        pipeline.encoder.finish(&mut |pkt| {
            sink.emit_packet(TrackId::Video, pkt.pts_us, pkt.duration_us, pkt.is_idr, pkt.data);
        })?;
        log(format!("Захват {captured}, {label} {submitted}, смен источника {restarts_total}"));
        if source_closed {
            sink.emit_event(CaptureEvent::SourceClosed("Источник видео закрыт".into()));
        }
        Ok(())
    }
    #[cfg(test)]
    mod overlay_tests {
        use super::{Arc, FilterRequest, Owner, UiProcess, WindowHandle};

        #[test]
        fn stale_protection_reply_cannot_authorize_a_new_reader() -> Result<(), crate::PlatformError>
        {
            use super::super::{revoke_overlay, take_overlay_revocation};
            use std::sync::atomic::Ordering;

            let first = revoke_overlay()?;
            let stale =
                take_overlay_revocation().ok_or_else(|| crate::PlatformError::msg("first"))?;
            assert!(stale.pending());
            drop(first);
            assert!(!stale.pending());
            let next = revoke_overlay()?;
            stale.confirm();
            assert!(!next.load(Ordering::Acquire));
            let current =
                take_overlay_revocation().ok_or_else(|| crate::PlatformError::msg("next"))?;
            assert!(take_overlay_revocation().is_none());
            current.confirm();
            assert!(next.load(Ordering::Acquire));
            Ok(())
        }

        #[test]
        fn reopening_rejects_a_previous_confirmation_even_with_the_same_hwnd() {
            let mut request = FilterRequest::default();
            let first = request.invalidate();
            assert!(first > 0);
            request.windows = [WindowHandle(42)].into();
            request.owners = [Owner { pid: std::process::id(), thread: 1 }].into();
            assert!(request.authorized(None));
            let old = request.clone();
            request.invalidate();
            assert!(request.windows.is_empty() && request.owners.is_empty());
            let second = request.invalidate();
            request.windows = Arc::clone(&old.windows);
            request.owners = Arc::clone(&old.owners);
            assert!(second > 0);
            assert_ne!(first, second);
            assert!(old != request);
            request.generation = i32::MAX;
            assert_eq!(request.invalidate(), 1);
        }

        #[test]
        fn owners_require_an_exact_process_and_live_thread() {
            let host = std::process::id();
            let ui = if host == 1 { 2 } else { 1 };
            let other = if host == 3 { 4 } else { 3 };
            assert!(Owner { pid: host, thread: 1 }.allowed(None));
            assert!(!Owner { pid: 0, thread: 1 }.allowed(Some(0)));
            assert!(!Owner { pid: host, thread: 0 }.allowed(Some(ui)));
            assert!(Owner { pid: ui, thread: 2 }.allowed(Some(ui)));
            assert!(!Owner { pid: ui, thread: 2 }.allowed(None));
            assert!(!Owner { pid: other, thread: 3 }.allowed(Some(ui)));
            assert!(UiProcess::open(0).is_none());
            assert!(UiProcess::open(host).is_none());
            assert!(FilterRequest::checked(1, &[], None).is_none());
            assert!(FilterRequest::checked(1, &[WindowHandle(0)], None).is_none());
            let mixed = FilterRequest {
                generation: 1,
                windows: [WindowHandle(10), WindowHandle(20)].into(),
                owners: [Owner { pid: host, thread: 1 }, Owner { pid: other, thread: 2 }].into(),
            };
            assert!(!mixed.authorized(None));
        }
    }
}

/// Return the configured choices in automatic selection order. DXGI and
/// FFmpeg can advertise a codec that the driver refuses at session startup.
#[must_use]
pub fn available_encoders() -> Vec<Encoder> {
    #[cfg(windows)]
    {
        imp::available_encoders()
    }
    #[cfg(not(windows))]
    {
        vec![Encoder::Auto, Encoder::Cpu]
    }
}

#[cfg(windows)]
pub(crate) fn graphics_cards() -> Vec<String> {
    imp::graphics_cards()
}

/// Keep WinRT initialized on the recorder thread between captures.
///
/// If the last apartment is torn down when a worker exits, asynchronous WGC cleanup
/// can outlive GraphicsCapture.dll. The thread-affine guard outlives all sessions.
#[cfg(windows)]
pub fn recorder_runtime() -> Result<impl Drop, PlatformError> {
    imp::WinRtApartment::init()
}

/// Return a stable monitor device interface path for restoring an explicit
/// selection. Never persist an HMONITOR or a display ordinal as an identity.
#[cfg(windows)]
#[must_use]
pub fn monitor_identity(handle: WindowHandle) -> Option<String> {
    monitor::identity(windows::Win32::Graphics::Gdi::HMONITOR(handle.0 as *mut _))
}

#[cfg(not(windows))]
#[must_use]
pub const fn monitor_identity(_handle: WindowHandle) -> Option<String> {
    None
}

/// Register the direct UI child launched by the recorder, or revoke it with 0.
///
/// A change invalidates all pending WGC filter acknowledgements. Keep every
/// window protected until the new group has been confirmed on this session.
pub fn set_ui_process(pid: u32) {
    #[cfg(windows)]
    imp::set_ui_process(pid);
    #[cfg(not(windows))]
    let _ = pid;
}

/// Arm capture protection before the renderer creates a presentation surface.
#[must_use]
pub fn reserve_fullscreen(pid: u32, origin: crate::desktop::FullscreenOrigin) -> bool {
    #[cfg(windows)]
    {
        imp::handoff::reserve(pid, origin)
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, origin);
        false
    }
}

/// Coordinate the renderer's fullscreen handoff with the current capture.
#[must_use]
pub fn guard_fullscreen(
    viewport: WindowHandle,
    pid: u32,
    origin: crate::desktop::FullscreenOrigin,
    reserved: bool,
) -> bool {
    #[cfg(windows)]
    {
        imp::handoff::begin(viewport, pid, origin, reserved)
    }
    #[cfg(not(windows))]
    {
        let _ = (viewport, pid, origin, reserved);
        false
    }
}

pub fn finish_fullscreen() {
    #[cfg(windows)]
    imp::handoff::finish();
}

#[cfg(windows)]
pub(crate) fn is_ui_process(pid: u32) -> bool {
    imp::is_ui_process(pid)
}

/// Keep top-level windows protected until WGC confirms the monitor session.
///
/// Only a matching positive `CaptureEvent::OverlayFilter` authorizes
/// relaxing display affinity for this group. An empty slice cancels the request.
#[must_use]
pub fn request_overlay_filter(overlay: &[WindowHandle]) -> i32 {
    #[cfg(windows)]
    {
        imp::request_overlay_filter(overlay)
    }
    #[cfg(not(windows))]
    {
        let _ = overlay;
        0
    }
}

#[cfg(not(windows))]
mod imp {
    use void_core::{Settings, Source};

    use crate::{capture::WorkerSink, error::PlatformError};

    pub(super) const fn run_video(
        _sink: &WorkerSink,
        _source: &Source,
        _settings: &Settings,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedPlatform)
    }
}

#[allow(clippy::missing_const_for_fn)]
pub(crate) fn run_video(
    sink: &WorkerSink,
    source: &Source,
    settings: &Settings,
) -> Result<(), PlatformError> {
    imp::run_video(sink, source, settings)
}

/// Called by an explicit settings action. Do not block the UI thread on consent.
#[cfg(windows)]
pub fn request_borderless() -> Result<impl FnOnce() -> bool + Send, PlatformError> {
    use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
    use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
    let op = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
        .map_err(|e| PlatformError::Win32 {
            action: "Разрешение захвата без рамки",
            detail: e.to_string(),
        })?;
    Ok(move || op.join().is_ok_and(|status| status == AppCapabilityAccessStatus::Allowed))
}
#[cfg(not(windows))]
pub fn request_borderless() -> Result<fn() -> bool, PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}

/// Diagnostic flag only. No surfaces are mapped or stored.
#[cfg(windows)]
#[must_use]
pub fn probe_exclusions(windows: &[WindowHandle]) -> Option<(bool, bool)> {
    imp::probe_exclusions(windows)
}

#[cfg(not(windows))]
#[must_use]
pub const fn probe_exclusions(_windows: &[WindowHandle]) -> Option<(bool, bool)> {
    None
}
