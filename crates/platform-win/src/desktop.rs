// Module: void-platform-win::desktop
// Purpose: Win32 single-instance mutex, hidden message window, tray icon/menu, global and game-scoped hotkeys, click-through toast popup, source enumeration, and file helpers.
// Key items: SingleInstanceGuard, DesktopGuard, set_hide_from_capture, set_tray_mode, show_notice, bind_hotkeys, poll_action, sources, now, free_space, move_file_no_replace.
// The panel, overlay and native notifications have independent display affinities.

use std::path::Path;

use void_core::{HotkeyCode, ProcessId, Source, WindowHandle};

use crate::error::PlatformError;

/// Original HWND, PID and owner thread. IPC transports only values. Recheck
/// all three on the UI thread before showing anything or returning focus.
pub type FullscreenOrigin = (usize, u32, u32);

#[cfg(windows)]
mod imp {
    mod fullscreen;
    mod glass;
    mod overlay_input;
    pub use fullscreen::{
        FullscreenStartup, begin_fullscreen, fullscreen_origin, pending_handoff, warm_fullscreen,
    };
    use std::{
        cell::RefCell,
        collections::VecDeque,
        ffi::c_void,
        marker::PhantomData,
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    use void_core::{HotkeyCode, ProcessId, Source, WindowHandle, locale::Language};
    use windows::{
        Win32::{
            Foundation::{
                COLORREF, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS,
                ERROR_GEN_FAILURE, ERROR_INVALID_DATA, ERROR_INVALID_WINDOW_HANDLE, GetLastError,
                HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_FAILED,
                WAIT_TIMEOUT, WPARAM,
            },
            Graphics::{
                Dwm::{
                    DWMSBT_NONE, DWMWA_CLOAKED, DWMWA_SYSTEMBACKDROP_TYPE, DwmFlush,
                    DwmGetWindowAttribute, DwmSetWindowAttribute,
                },
                Gdi::{
                    BeginPaint, ClientToScreen, CombineRgn, CreateFontW, CreateRectRgn,
                    CreateRoundRectRgn, DC_BRUSH, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_NOPREFIX,
                    DT_RIGHT, DT_RTLREADING, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteObject,
                    DrawTextW, Ellipse, EndPaint, EnumDisplayMonitors, EqualRgn, FONT_CHARSET,
                    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, FillRect, GdiFlush,
                    GetClipBox, GetDC, GetMonitorInfoW, GetPixel, GetStockObject,
                    GetTextExtentPoint32W, GetWindowRgn, HBRUSH, HDC, HMONITOR, HRGN,
                    IntersectRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
                    MONITORINFOEXW, MonitorFromWindow, NULL_PEN, NULLREGION, OffsetRgn,
                    PAINTSTRUCT, Polygon, PtInRegion, RDW_INVALIDATE, RDW_UPDATENOW, RGN_ERROR,
                    RGN_OR, RedrawWindow, ReleaseDC, RoundRect, SelectObject, SetBkMode,
                    SetDCBrushColor, SetTextColor, SetWindowRgn, TRANSPARENT,
                },
            },
            Storage::FileSystem::{GetDiskFreeSpaceExW, MoveFileW},
            System::{
                LibraryLoader::GetModuleHandleW,
                Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
                Threading::{
                    GR_GDIOBJECTS, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
                    GetGuiResources, OpenProcess, PROCESS_NAME_FORMAT,
                    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                    QueryFullProcessImageNameW, WaitForSingleObject,
                },
            },
            UI::{
                HiDpi::{
                    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                    GetDpiForWindow, SetThreadDpiAwarenessContext,
                },
                Input::KeyboardAndMouse::{
                    GetCapture, HOT_KEY_MODIFIERS, IsWindowEnabled, MOD_NOREPEAT, RegisterHotKey,
                    ReleaseCapture, UnregisterHotKey,
                },
                Shell::{
                    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                    NOTIFYICONDATAW, Shell_NotifyIconW,
                },
                WindowsAndMessaging::{
                    AllowSetForegroundWindow, AppendMenuW, CreateIcon, CreatePopupMenu,
                    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
                    DispatchMessageW, EnumThreadWindows, EnumWindows, FindWindowW, GA_ROOT,
                    GW_HWNDPREV, GWL_EXSTYLE, GetAncestor, GetClientRect, GetCursorPos,
                    GetForegroundWindow, GetWindow, GetWindowDisplayAffinity, GetWindowLongPtrW,
                    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HTTRANSPARENT,
                    HWND_TOPMOST, IDI_APPLICATION, IsChild, IsIconic, IsWindowVisible, KillTimer,
                    LWA_ALPHA, LoadIconW, MA_NOACTIVATE, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
                    MB_RIGHT, MB_RTLREADING, MB_SETFOREGROUND, MESSAGEBOX_STYLE, MF_SEPARATOR,
                    MF_STRING, MSG, MWMO_INPUTAVAILABLE, MessageBoxW, MsgWaitForMultipleObjectsEx,
                    PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT, RegisterClassW,
                    RegisterWindowMessageW, SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
                    SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
                    SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
                    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
                    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP, WM_ERASEBKGND, WM_HOTKEY,
                    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_NULL, WM_PAINT, WM_QUIT,
                    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED,
                    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
                },
            },
        },
        core::{BOOL, Owned, PCWSTR, PWSTR, w},
    };

    use crate::error::PlatformError;

    const HOST_CLASS: PCWSTR = w!("VoidReplayHostV1");
    fn host_title() -> PCWSTR {
        static TITLE: std::sync::LazyLock<Vec<u16>> = std::sync::LazyLock::new(|| {
            wide(concat!("VoidReplay.Instance.", env!("CARGO_PKG_VERSION")))
        });
        PCWSTR(TITLE.as_ptr())
    }
    const TRAY_CALLBACK_MSG: u32 = WM_APP + 10;
    const ACTIVATE_EXISTING_MSG: u32 = WM_APP + 11;
    const WAKE_MSG: u32 = WM_APP + 12;
    const DISMISS_FULLSCREEN: u32 = WM_APP + 41;
    const HOST_TIMER_ID: usize = 2;
    const TOAST_TIMER_ID: usize = 1;
    const HOTKEY_BASE_ID: i32 = 20;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], text: &str) {
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(N.saturating_sub(1)).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    fn from_wide_nul(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(buf.get(..len).unwrap_or(&[]))
    }

    #[derive(Debug)]
    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is uniquely owned by this guard.
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
            }
        }
    }

    #[derive(Debug)]
    pub struct SingleInstanceGuard {
        _mutex: Option<OwnedHandle>,
    }

    impl SingleInstanceGuard {
        #[must_use]
        pub fn acquire(open_overlay: bool, language: impl FnOnce() -> Language) -> Option<Self> {
            Self::claim(Some(open_overlay), language)
        }

        /// A duplicate --tray launch must leave the existing UI and focus alone.
        #[must_use]
        pub fn acquire_silent() -> Option<Self> {
            Self::claim(None, Language::default)
        }

        fn claim(request: Option<bool>, language: impl FnOnce() -> Language) -> Option<Self> {
            // Share the mutex with earlier 0.1 releases. Only the background
            // process takes it, and only matching host versions accept messages.
            // SAFETY: creates a named session-local mutex with no security descriptor.
            let handle = unsafe {
                windows::Win32::System::Threading::CreateMutexW(
                    None,
                    false,
                    w!("Local\\VoidReplay.Single.0.1"),
                )
            }
            .ok()?;
            // SAFETY: reads the thread-local error immediately after `CreateMutexW`.
            let last_err = unsafe { GetLastError() };
            let owned = OwnedHandle(handle);
            if last_err == ERROR_ALREADY_EXISTS {
                let open_overlay = request?;
                // SAFETY: searches for our own host window by class and title.
                if let Ok(existing) = unsafe { FindWindowW(HOST_CLASS, host_title()) } {
                    let mut pid = 0_u32;
                    // SAFETY: queries owner PID of the existing host window.
                    let _ = unsafe { GetWindowThreadProcessId(existing, Some(&raw mut pid)) };
                    let _ = allow_foreground(pid);
                    // SAFETY: asks the running instance to show its main panel.
                    let _ = unsafe {
                        PostMessageW(
                            Some(existing),
                            ACTIVATE_EXISTING_MSG,
                            WPARAM(usize::from(open_overlay)),
                            LPARAM(0),
                        )
                    };
                } else {
                    // This is the only case where a secondary instance needs the profile.
                    message_box(
                        language(),
                        "VOID уже запущен. Для обновления сохраните нужные моменты, выберите «Выйти» в трее и снова запустите VOID.",
                        MB_ICONINFORMATION,
                    );
                }
                drop(owned);
                return None;
            }
            Some(Self { _mutex: Some(owned) })
        }
    }

    fn message_box(language: Language, text: &str, icon: MESSAGEBOX_STYLE) {
        let message = wide(&language.text(text));
        let mut flags = MB_OK | MB_SETFOREGROUND | icon;
        if language.rtl() {
            flags |= MB_RTLREADING | MB_RIGHT;
        }
        // SAFETY: the terminated message remains alive until the dialog closes.
        unsafe { MessageBoxW(None, PCWSTR(message.as_ptr()), w!("VOID//REPLAY"), flags) };
    }

    /// Tell the user why VOID could not start. Blocks until the dialog closes.
    pub fn report_failure(language: Language, text: &str) {
        message_box(language, text, MB_ICONERROR);
    }

    /// Give a known child process permission to activate its own UI, if
    /// Windows granted us that right for this tray click or keyboard request.
    #[must_use]
    pub fn allow_foreground(pid: u32) -> bool {
        pid != 0 && pid != u32::MAX
            // SAFETY: pass a specific PID; never grant ASFW_ANY.
            && unsafe { AllowSetForegroundWindow(pid) }.is_ok()
    }

    /// Wait once, then drain a bounded batch so IPC and capture events still
    /// get serviced during a stream of window messages. Zero is nonblocking.
    #[must_use]
    pub fn pump_background(wait_ms: u32) -> bool {
        if wait_ms != 0 {
            // SAFETY: wait on this thread's message queue only, with no HANDLE array.
            let status = unsafe {
                MsgWaitForMultipleObjectsEx(
                    None,
                    wait_ms.min(u32::MAX - 1),
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if status == WAIT_TIMEOUT {
                return true;
            }
            if status == WAIT_FAILED {
                return false;
            }
        }
        let mut message = MSG::default();
        for _ in 0..128 {
            // SAFETY: the initialized MSG belongs to this thread and is writable.
            if !unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                break;
            }
            if message.message == WM_QUIT {
                return false;
            }
            // SAFETY: translate and dispatch only a message removed from our queue.
            let _ = unsafe { TranslateMessage(&raw const message) };
            // SAFETY: message is live; no DESKTOP borrow crosses the callback.
            unsafe { DispatchMessageW(&raw const message) };
        }
        true
    }

    #[derive(Default)]
    #[allow(clippy::struct_excessive_bools)]
    struct DesktopState {
        host: HWND,
        panel: HWND,
        main_panel: HWND,
        previous: Option<(HWND, u32, u32)>,
        next_monitor: Option<HMONITOR>,
        notice_until: Option<Instant>,
        toast: Option<HWND>,
        toast_shared: bool,
        dot: Option<Indicator>,
        notice: String,
        actions: VecDeque<(i32, i64)>,
        wanted: [u32; 5],
        registered: [u32; 5],
        blocked: u32,
        selected: HWND,
        ui_overlay: HWND,
        active_global: bool,
        editing: bool,
        ni: NOTIFYICONDATAW,
        custom_icon: bool,
        state: i32,
        language: Language,
        taskbar_msg: u32,
        diagnostic: bool,
        frontend: bool,
        wake_ui: Option<fn()>,
    }

    thread_local! {
        static DESKTOP: RefCell<Option<DesktopState>> = const { RefCell::new(None) };
    }

    fn refresh_icon(ni: &NOTIFYICONDATAW) -> bool {
        // SAFETY: this is an owned snapshot for this host and icon id.
        let found = unsafe { Shell_NotifyIconW(NIM_MODIFY, ni) }.as_bool();
        // SAFETY: retry registration if Explorer lost the tray icon.
        found || unsafe { Shell_NotifyIconW(NIM_ADD, ni) }.as_bool()
    }

    fn push_action(st: &mut DesktopState, index: i32) {
        if index == 6 && st.actions.back().is_some_and(|&(idx, _)| idx == 6) {
            return;
        }
        if st.actions.len() < 64 {
            st.actions.push_back((index, now()));
        }
        if st.wake_ui.is_none() {
            // A standalone host consumes actions immediately after dispatch.
            return;
        }
        // eframe can run its update synchronously. Finish borrowing the queue first.
        // SAFETY: post a value-only message to the owning UI thread.
        let _ = unsafe { PostMessageW(Some(st.host), WAKE_MSG, WPARAM(0), LPARAM(0)) };
    }

    /// Remember the visible UI child's overlay only as a focus hint. The host
    /// never mutates the child window or tries to own its lifetime.
    pub fn set_ui_overlay(raw: WindowHandle) {
        DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else { return };
            let Some(st) = guard.as_mut() else { return };
            let next = HWND(raw.0 as *mut c_void);
            if st.wake_ui.is_none() && st.ui_overlay != next {
                st.ui_overlay = next;
                sync_bindings(st);
            }
        });
    }

    /// Wake the visible viewport on a close hotkey. eframe may throttle the
    /// hidden root for 100 ms. Normal IPC still owns the actual shutdown.
    pub fn dismiss_fullscreen(pid: u32) {
        let window = DESKTOP.with(|cell| {
            let state = cell.try_borrow().ok()?;
            let state = state.as_ref()?;
            (!state.diagnostic && state.wake_ui.is_none()).then_some(state.ui_overlay)
        });
        let Some(hwnd) = window.filter(|h| !h.is_invalid()) else { return };
        let mut owner = 0;
        // SAFETY: a borrowed window previously reported by this renderer.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut owner)) };
        if pid != 0 && owner == pid && crate::video::is_ui_process(pid)
            // SAFETY: a read-only foreground snapshot.
            && unsafe { GetForegroundWindow() } == hwnd
        {
            // SAFETY: private value-only notification, no pointers or waiting.
            let _ = unsafe { PostMessageW(Some(hwnd), DISMISS_FULLSCREEN, WPARAM(0), LPARAM(0)) };
        }
    }

    fn game_active(st: &DesktopState) -> bool {
        // A monitor has no foreground HWND. Global shortcuts remain active
        // through focus transitions where GetForegroundWindow returns NULL.
        if st.active_global {
            return true;
        }
        // SAFETY: this only queries the current foreground window.
        let fg = unsafe { GetForegroundWindow() };
        !fg.0.is_null()
            && (st.selected == fg
                || st.ui_overlay == fg
                || (fg == st.panel && st.panel != st.main_panel))
    }

    const fn key_enabled(st: &DesktopState, idx: usize, game: bool) -> bool {
        !st.editing
            && match idx {
                4 => true,
                1 => game,
                0 => game && st.state > 0 && st.state & 1 != 0,
                2 | 3 => game && st.state > 0 && st.state & 2 != 0,
                _ => false,
            }
    }

    fn register(host: HWND, id: i32, key: u32) -> bool {
        let mods = HOT_KEY_MODIFIERS((key >> 16) | MOD_NOREPEAT.0);
        // SAFETY: this is the current UI thread's message-only host.
        unsafe { RegisterHotKey(Some(host), id, mods, key & 0xffff) }.is_ok()
    }
    fn unregister(host: HWND, id: i32) {
        // SAFETY: remove only our registration for this host and ID.
        let _ = unsafe { UnregisterHotKey(Some(host), id) };
    }
    fn sync_bindings(st: &mut DesktopState) {
        if st.diagnostic || st.frontend {
            return;
        }
        let game = game_active(st);
        // Release changed assignments before installing any of them (including
        // a swap). Leave every unaffected registration intact.
        for (i, key) in st.wanted.into_iter().enumerate() {
            let enabled = key_enabled(st, i, game);
            let Some(current) = st.registered.get_mut(i) else { continue };
            if *current != 0 && (!enabled || *current != key) {
                unregister(st.host, HOTKEY_BASE_ID + i32::try_from(i).unwrap_or_default());
                *current = 0;
            }
            if !enabled {
                st.blocked &= !(1 << i);
            }
        }
        for (i, key) in st.wanted.into_iter().enumerate() {
            if key == 0 || !key_enabled(st, i, game) || st.registered.get(i) != Some(&0) {
                continue;
            }
            let idx = i32::try_from(i).unwrap_or_default();
            if register(st.host, HOTKEY_BASE_ID + idx, key) {
                if let Some(slot) = st.registered.get_mut(i) {
                    *slot = key;
                }
                st.blocked &= !(1 << i);
            } else {
                if st.blocked & (1 << i) == 0 {
                    push_action(st, 10 + idx);
                }
                st.blocked |= 1 << i;
            }
        }
    }

    fn changed_keys(old: &[u32; 5], new: &[u32; 5]) -> u32 {
        old.iter().zip(new).enumerate().fold(0, |mask, (i, (a, b))| mask | (u32::from(a != b) << i))
    }

    fn probe_keys(st: &DesktopState, next: &[u32; 5], changed: u32) -> u32 {
        let mut fail = 0;
        for (i, &key) in next.iter().enumerate() {
            // An unchanged conflict elsewhere must not reject an unrelated
            // edit. Keys already owned by this app can be moved without probing.
            if changed & (1 << i) == 0 || st.registered.contains(&key) {
                continue;
            }
            let probe_id = HOTKEY_BASE_ID + 5 + i32::try_from(i).unwrap_or_default();
            if register(st.host, probe_id, key) {
                unregister(st.host, probe_id);
            } else {
                fail |= 1 << i;
            }
        }
        fail
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let handled = DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return None;
            };
            let st = guard.as_mut()?;
            if hwnd == st.host && st.taskbar_msg != 0 && msg == st.taskbar_msg {
                let ni = st.ni;
                drop(guard);
                if !refresh_icon(&ni) {
                    // Explorer is unavailable. Route through the same safe wake path
                    // as a left click, so a hidden application stays accessible.
                    if let Ok(mut state) = cell.try_borrow_mut()
                        && let Some(current) = state.as_mut().filter(|s| s.host == hwnd)
                    {
                        push_action(current, 6);
                    }
                }
                return Some(LRESULT(0));
            }
            if hwnd == st.host && msg == WAKE_MSG {
                let wake = st.wake_ui;
                drop(guard);
                if let Some(wake) = wake {
                    wake();
                }
                return Some(LRESULT(0));
            }
            if msg == WM_TIMER {
                if hwnd == st.host && wp.0 == HOST_TIMER_ID {
                    if !st.diagnostic {
                        sync_bindings(st);
                    }
                    // Actions already wake egui through WAKE_MSG. Drive periodic scans
                    // via request_repaint_after, keeping an idle tray free of redraws.
                    let wake = st.wake_ui.filter(|_| st.diagnostic || !st.actions.is_empty());
                    drop(guard);
                    if let Some(wake) = wake {
                        wake();
                    }
                    return Some(LRESULT(0));
                }
                if st.toast == Some(hwnd) && wp.0 == TOAST_TIMER_ID {
                    drop(guard);
                    maintain_notice();
                }
                return Some(LRESULT(0));
            }
            if hwnd == st.host
                && !st.diagnostic
                && msg == WM_HOTKEY
                && let Some(idx) = wp.0.checked_sub(HOTKEY_BASE_ID as usize).filter(|&i| i < 5)
                && let Ok(payload) = u32::try_from(lp.0)
            {
                // Ignore a queued message for an old assignment after the ID is reused.
                let packed = payload.rotate_left(16) & !(MOD_NOREPEAT.0 << 16);
                if st.registered.get(idx).is_some_and(|&key| key != 0 && key == packed)
                    && key_enabled(st, idx, game_active(st))
                    && st.actions.len() < 32
                {
                    push_action(st, i32::try_from(idx).unwrap_or(0));
                }
                return Some(LRESULT(0));
            }
            if hwnd == st.host && msg == ACTIVATE_EXISTING_MSG {
                push_action(st, if wp.0 == 1 { 16 } else { 6 });
                return Some(LRESULT(0));
            }
            if hwnd == st.host && msg == TRAY_CALLBACK_MSG {
                let event = u32::try_from(lp.0 & 0xFFFF).unwrap_or(0);
                if event == WM_LBUTTONUP {
                    push_action(st, 6);
                } else if !st.diagnostic && event == WM_RBUTTONUP {
                    // TrackPopupMenu runs a nested message loop, including timers and repaints.
                    let (mode, language) = (st.state, st.language);
                    drop(guard);
                    if let Some(action) = show_tray_menu(mode, hwnd, language)
                        && let Ok(mut state) = cell.try_borrow_mut()
                        && let Some(current) = state.as_mut().filter(|s| s.host == hwnd)
                    {
                        push_action(current, action);
                    }
                }
                return Some(LRESULT(0));
            }
            if st.toast == Some(hwnd) {
                match msg {
                    WM_NCHITTEST => return Some(LRESULT(HTTRANSPARENT as isize)),
                    WM_MOUSEACTIVATE => {
                        return Some(LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or_default()));
                    }
                    WM_ERASEBKGND => return Some(LRESULT(1)),
                    _ => {}
                }
            }
            if st.toast == Some(hwnd) && msg == WM_PAINT {
                let (notice, language, dot) = (st.notice.clone(), st.language, st.dot);
                drop(guard);
                dot.map_or_else(|| paint_toast(hwnd, &notice, language), |value| value.paint(hwnd));
                return Some(LRESULT(0));
            }
            None
        });
        handled.unwrap_or_else(|| {
            // SAFETY: delegates unhandled window messages to the default Win32 procedure.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        })
    }

    #[cfg(test)]
    mod tray_regression {
        use super::*;
        use std::cell::Cell;

        thread_local! {
            static MENU_CHOICE: Cell<Option<i32>> = const { Cell::new(None) };
            static EVENTS: RefCell<Vec<(bool, Option<i32>)>> = const { RefCell::new(Vec::new()) };
            static ENTERED: Cell<usize> = const { Cell::new(0) };
        }

        // No real window, tray icon, timers, menu or registered keys. A NULL
        // HWND only posts WAKE_MSG to this unit test's own thread queue.
        fn dispatch(msg: u32, wp: usize, lp: u32) {
            // SAFETY: synthetic value-only messages to our own procedure.
            unsafe {
                wnd_proc(
                    HWND::default(),
                    msg,
                    WPARAM(wp),
                    LPARAM(isize::try_from(lp).unwrap_or_default()),
                );
            }
        }

        fn wake() {
            let free = DESKTOP.with(|cell| cell.try_borrow_mut().is_ok());
            set_tray_mode(0, Language::Russian); // unchanged state avoids Shell_NotifyIcon
            let action = poll_action().map(|(index, _)| index);
            EVENTS.with(|log| log.borrow_mut().push((free, action)));
        }

        pub(super) fn nested() -> Option<i32> {
            if DESKTOP.with(|cell| cell.try_borrow_mut().is_ok()) {
                ENTERED.set(ENTERED.get() + 1);
            }
            set_tray_mode(0, Language::Russian);
            dispatch(TRAY_CALLBACK_MSG, 1, WM_LBUTTONUP);
            dispatch(ACTIVATE_EXISTING_MSG, 0, 0); // coalesce duplicate show
            dispatch(WM_TIMER, HOST_TIMER_ID, 0);
            dispatch(WM_HOTKEY, 24, 1 << 16); // only an in-process handler call
            dispatch(WAKE_MSG, 0, 0);
            MENU_CHOICE.get()
        }

        // A temporary test host has a distinct HWND. The user's instance is not
        // touched, no hotkey is registered and this test never activates a panel.
        #[test]
        #[ignore = "requires interactive Explorer with a notification area"]
        fn explorer_restores_the_test_icon() -> Result<(), PlatformError> {
            let desktop = DesktopGuard::init(WindowHandle(0), false, || {})?;
            assert!(desktop.ensure_tray());
            for mode in [0, 1, 2, 3, 6, 0] {
                set_tray_mode(mode, Language::Russian);
                assert!(desktop.ensure_tray());
            }
            let ni = DESKTOP.with(|cell| cell.borrow().as_ref().map(|st| st.ni));
            let Some(ni) = ni else {
                return Err(PlatformError::msg("Missing local host"));
            };
            // SAFETY: this is only the test icon, identified by its own HWND and uID.
            assert!(unsafe { Shell_NotifyIconW(NIM_DELETE, &raw const ni) }.as_bool());
            assert!(desktop.ensure_tray());
            // SAFETY: modify succeeds only if Explorer has registered the icon again.
            assert!(unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const ni) }.as_bool());
            drop(desktop);
            assert!(DESKTOP.with(|cell| cell.borrow().is_none()));
            Ok(())
        }

        #[derive(Debug)]
        struct HiddenWindow(HWND);

        impl HiddenWindow {
            fn new(title: PCWSTR) -> Result<Self, PlatformError> {
                // SAFETY: the test owns this STATIC popup for its entire lifetime.
                unsafe {
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        w!("STATIC"),
                        title,
                        WS_POPUP,
                        0,
                        0,
                        300,
                        120,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .map(Self)
                .map_err(|e| PlatformError::msg(e.to_string()))
            }

            fn handle(&self) -> WindowHandle {
                WindowHandle(self.0.0 as usize)
            }
        }

        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                // SAFETY: owned synthetic window, dropped on the thread that created it.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        #[test]
        #[ignore = "requires interactive Windows desktop with DWM"]
        fn overlay_mask_preserves_holes_and_releases_regions() -> Result<(), PlatformError> {
            let main = HiddenWindow::new(w!("VOID · Панель для теста"))?;
            let _desktop = DesktopGuard::init(main.handle(), true, || {})?;
            let overlay = HiddenWindow::new(w!("VOID · Оверлей"))?;
            let handle = overlay.handle();
            let initial = [[8, 8, 88, 108, 12], [208, 12, 290, 108, 20], [60, 4, 100, 36, 4]];
            let moved = [[110, 15, 190, 105, 12]];
            assert!(!set_overlay_regions(main.handle(), &initial, &[]));
            assert!(set_overlay_regions(handle, &[], &[]));
            assert!(test_overlay_regions(handle, &[]));
            let contains = |x, y| {
                let region = diagnostic_region(overlay.0)
                    .ok_or_else(|| PlatformError::msg("Missing window region"))?;
                let offset = client_offset(overlay.0)
                    .ok_or_else(|| PlatformError::msg("Missing client offset"))?;
                Ok::<_, PlatformError>(region_contains(*region, offset, x, y))
            };
            assert!(set_overlay_regions(handle, &initial, &[]));
            assert!(test_overlay_regions(handle, &initial));
            assert!(contains(45, 55)? && contains(250, 50)? && contains(96, 18)?);
            assert!(!contains(8, 8)? && !contains(150, 50)?);
            let before = gdi_count();
            for _ in 0..32 {
                assert!(set_overlay_regions(handle, &moved, &[]));
                assert!(test_overlay_regions(handle, &moved));
                assert!(contains(150, 50)? && !contains(45, 55)? && !contains(250, 50)?);
                // A rejected second rectangle must free the partial union and
                // leave the prior window-owned mask unchanged.
                assert!(!set_overlay_regions(handle, &[initial[0], [3, 0, 3, 9, 2]], &[]));
                assert!(test_overlay_regions(handle, &moved));
                assert!(set_overlay_regions(handle, &[], &[]));
                assert!(!contains(150, 50)?);
                assert!(set_overlay_regions(handle, &initial, &[]));
            }
            let after = gdi_count();
            assert!(before > 0 && after > 0 && after <= before.saturating_add(2));
            assert!(!visible(overlay.0));
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive Windows desktop with DWM"]
        fn overlay_policy_before_first_paint() -> Result<(), PlatformError> {
            let main = HiddenWindow::new(w!("VOID · Панель для теста"))?;
            let _desktop = DesktopGuard::init(main.handle(), true, || {})?;
            let overlay = HiddenWindow::new(w!("VOID · Оверлей"))?;
            let handle = overlay.handle();
            assert_eq!(find_overlay_hidden(), Some(handle));
            assert_eq!(find_overlay(), None);
            assert_eq!(overlay_affinity(main.handle(), true), 0);
            assert_eq!(overlay_affinity(main.handle(), false), 0);
            assert!(!position_overlay(main.handle(), WindowHandle(0), false));
            assert_eq!(overlay_affinity(handle, false), 0);
            set_root(handle);
            assert!(position_overlay(handle, main.handle(), false));
            activate_panel();
            assert!(
                DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.panel == overlay.0))
            );
            assert!(!visible(main.0));
            assert!(!visible(overlay.0));
            assert_eq!(overlay_affinity(handle, true), 0);
            assert_eq!(overlay_affinity(handle, false), 0);
            restore_focus();
            set_root(main.handle());
            assert!(!visible(main.0));
            assert!(
                DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.panel == main.0))
            );
            drop(overlay);
            assert!(find_overlay_hidden().is_none());
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive desktop and display affinity support"]
        fn hidden_toast_accepts_paint_before_first_notice() -> Result<(), PlatformError> {
            let _desktop = DesktopGuard::init(WindowHandle(0), true, || {})?;
            let toast = DESKTOP
                .with(|cell| cell.borrow().as_ref().and_then(|st| st.toast))
                .ok_or_else(|| PlatformError::msg("Missing diagnostic toast"))?;
            assert!(!visible(toast));
            let expected = vec![WindowHandle(toast.0 as usize)];
            assert_eq!(capture_windows(), expected);
            assert!(share_notice(true));
            assert_eq!(capture_windows(), expected);
            assert!(share_notice(false));
            for _ in 0..4 {
                // SAFETY: invalidate only this diagnostic host's own hidden popup.
                let _ = unsafe {
                    windows::Win32::Graphics::Gdi::InvalidateRect(Some(toast), None, false)
                };
                // SAFETY: reproduce the pre-notification paint on its owning UI thread.
                let result = unsafe { wnd_proc(toast, WM_PAINT, WPARAM(0), LPARAM(0)) };
                assert_eq!(result.0, 0);
            }
            assert!(!visible(toast));
            assert!(
                DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.notice.is_empty()))
            );
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive desktop and display affinity support"]
        fn status_dot_reuses_protected_toast_and_releases_it() -> Result<(), PlatformError> {
            let _desktop = DesktopGuard::init(WindowHandle(0), true, || {})?;
            let hwnd = DESKTOP
                .with(|cell| cell.borrow().as_ref().and_then(|st| st.toast))
                .ok_or_else(|| PlatformError::msg("Missing diagnostic toast"))?;
            let before = capture_windows();
            for corner in 0..4 {
                set_indicator(9, corner, 50, WindowHandle(0), false);
                assert!(visible(hwnd));
                assert_eq!(capture_windows(), before);
                let mut affinity = 0;
                // SAFETY: query this test's own notification window.
                assert!(unsafe { GetWindowDisplayAffinity(hwnd, &raw mut affinity) }.is_ok());
                assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE.0);
            }
            assert!(show_notice("Проверка VOID"));
            set_indicator(1, 1, 80, WindowHandle(0), false);
            assert!(DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.dot.is_none())));
            hide_notice();
            set_indicator(2, 1, 80, WindowHandle(0), false);
            assert!(visible(hwnd));
            set_indicator(0, 1, 80, WindowHandle(0), false);
            assert!(!visible(hwnd));
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive desktop and display affinity support"]
        fn toast_is_topmost_excluded_and_releases_gdi() -> Result<(), PlatformError> {
            let _desktop = DesktopGuard::init(WindowHandle(0), true, || {})?;
            assert!(test_notice());
            Ok(())
        }

        #[test]
        fn affinity_errors_preserve_the_hresult_facility() {
            assert_eq!(affinity_error(0), ERROR_GEN_FAILURE.0);
            assert_eq!(affinity_error(0x8007_0005_u32.cast_signed()), ERROR_ACCESS_DENIED.0);
            assert_eq!(affinity_error(0x8026_3001_u32.cast_signed()), 0x8026_3001);
            assert_eq!(affinity_error(0x8000_4005_u32.cast_signed()), 0x8000_4005);
        }

        #[test]
        fn matching_executable_names_only() {
            assert!(is_void_executable("VoidReplay.exe"));
            assert!(is_void_executable("VOID-REPLAY.EXE"));
            assert!(!is_void_executable("VoidReplay Editor.exe"));
            assert!(!is_void_executable("void.exe"));
            assert!(!is_void_executable(""));
        }

        #[test]
        fn background_pumps_synthetic_actions_without_registration() -> Result<(), PlatformError> {
            let desktop = DesktopGuard::background(true)?;
            assert!(!desktop.ensure_tray());
            assert!(!foreground());
            set_tray_mode(1, Language::Russian);
            set_ui_overlay(WindowHandle(0));
            assert!(DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| {
                st.panel.0.is_null()
                    && st.wake_ui.is_none()
                    && st.ni.hIcon.is_invalid()
                    && st.registered == [0; 5]
                    && st.taskbar_msg == 0
            })));
            test_open();
            assert!(pump_background(100));
            assert_eq!(poll_action().map(|(index, _)| index), Some(6));
            assert!(poll_action().is_none());
            // SAFETY: this test runs on its own thread and consumes the quit immediately.
            unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) };
            assert!(!pump_background(0));
            drop(desktop);
            assert!(DESKTOP.with(|cell| cell.borrow().is_none()));
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive desktop and display affinity support"]
        fn frontend_owns_no_host_tray_or_keys() -> Result<(), PlatformError> {
            let main = HiddenWindow::new(w!("VOID · Отдельная панель"))?;
            let desktop = DesktopGuard::frontend(main.handle(), wake)?;
            assert!(!desktop.ensure_tray());
            assert_eq!(capture_windows(), [] as [WindowHandle; 0]);
            set_tray_mode(1, Language::Russian);
            assert!(!show_notice("Тест"));
            assert!(DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| {
                st.panel == main.0
                    && st.host.0.is_null()
                    && st.ni.hIcon.is_invalid()
                    && !st.diagnostic
                    && st.toast.is_none()
                    && st.registered == [0; 5]
            })));
            drop(desktop);
            assert!(own_window(main.0));
            Ok(())
        }

        #[test]
        #[ignore = "requires interactive desktop and display affinity support"]
        fn panel_show_block_is_scoped_to_frontend() -> Result<(), PlatformError> {
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
            let main = HiddenWindow::new(w!("VOID · Скрытая панель"))?;
            let overlay = HiddenWindow::new(w!("VOID · Оверлей"))?;
            let desktop = DesktopGuard::frontend(main.handle(), wake)?;
            set_root(overlay.handle());
            block_panel_show(true);
            block_panel_show(true);
            assert!(panel_hidden());
            // SAFETY: simulate a first reveal on the isolated panel without focus changes.
            let _ = unsafe { ShowWindow(main.0, SW_SHOWNOACTIVATE) };
            assert!(!visible(main.0));
            block_panel_show(false);
            assert!(!visible(main.0));
            // SAFETY: exercise normal reveal on our isolated test panel, without activation.
            let _ = unsafe { ShowWindow(main.0, SW_SHOWNOACTIVATE) };
            assert!(visible(main.0));
            block_panel_show(true);
            drop(desktop);
            assert!(!visible(main.0));
            Ok(())
        }

        fn synthetic_desktop() {
            DESKTOP.with(|cell| {
                *cell.borrow_mut() = Some(DesktopState {
                    host: HWND::default(),
                    panel: HWND::default(),
                    main_panel: HWND::default(),
                    previous: None,
                    next_monitor: None,
                    notice_until: None,
                    toast: None,
                    toast_shared: false,
                    dot: None,
                    notice: String::new(),
                    actions: VecDeque::new(),
                    wanted: [0, 0, 0, 0, 1],
                    registered: [0, 0, 0, 0, 1],
                    blocked: 0,
                    selected: HWND::default(),
                    ui_overlay: HWND::default(),
                    active_global: false,
                    editing: false,
                    ni: NOTIFYICONDATAW::default(),
                    custom_icon: false,
                    state: 0,
                    language: Language::Russian,
                    taskbar_msg: 0,
                    diagnostic: false,
                    frontend: false,
                    wake_ui: Some(wake),
                });
            });
        }

        #[test]
        fn monitor_mode_delivers_page_down_and_alt_v_and_ignores_stale_bindings() {
            synthetic_desktop();
            let old = ["PgDn", "F9", "Shift+F9", "F10", "Ctrl+Alt+V"].map(String::from);
            let new = ["PgDn", "F9", "Shift+F9", "F10", "Alt+V"].map(String::from);
            let old = void_core::validate_keys(&old).unwrap().map(HotkeyCode::raw);
            let next = void_core::validate_keys(&new).unwrap().map(HotkeyCode::raw);
            assert_eq!(changed_keys(&old, &next), 1 << 4);
            DESKTOP.with(|cell| {
                let mut guard = cell.borrow_mut();
                let st = guard.as_mut().unwrap();
                st.registered = next;
                st.wanted = next;
                st.active_global = true;
                st.state = 1;
                st.selected = HWND::default();
            });
            // Deliver to the actual handler, never inject system keyboard input.
            dispatch(WM_HOTKEY, 20, 0x22 << 16);
            dispatch(WM_HOTKEY, 24, (0x56 << 16) | 3);
            dispatch(WM_HOTKEY, 24, (0x56 << 16) | 1);
            assert_eq!(poll_action().map(|(i, _)| i), Some(0));
            assert_eq!(poll_action().map(|(i, _)| i), Some(4));
            assert!(poll_action().is_none());
            DESKTOP.with(|cell| cell.borrow_mut().as_mut().unwrap().editing = true);
            dispatch(WM_HOTKEY, 20, 0x22 << 16);
            dispatch(WM_HOTKEY, 24, (0x56 << 16) | 1);
            assert!(poll_action().is_none());
            DESKTOP.with(|cell| {
                cell.borrow_mut().take();
            });
        }

        #[test]
        fn twenty_nested_tray_cycles() {
            synthetic_desktop();
            for n in 0..20 {
                let expected = [Some(6), Some(4), None, Some(9)][n % 4];
                MENU_CHOICE.set(expected);
                dispatch(TRAY_CALLBACK_MSG, 1, WM_RBUTTONUP);
                dispatch(WAKE_MSG, 0, 0);
                assert_eq!(ENTERED.get(), n + 1);
                let log = EVENTS.with(RefCell::take);
                assert_eq!(log, [(true, Some(6)), (true, Some(4)), (true, expected)]);
                assert!(poll_action().is_none());
            }
            dispatch(ACTIVATE_EXISTING_MSG, 1, 0);
            assert_eq!(poll_action().map(|(index, _)| index), Some(16));
            dispatch(WM_HOTKEY, 25, 0);
            assert!(poll_action().is_none());
            DESKTOP.with(|cell| {
                cell.borrow_mut().take();
            });
        }
    }

    fn show_tray_menu(mode: i32, hwnd: HWND, language: Language) -> Option<i32> {
        #[cfg(test)]
        if hwnd.0.is_null() {
            return tray_regression::nested();
        }
        // SAFETY: creates a popup menu destroyed before returning.
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return None;
        };
        let record = if mode & 2 != 0 {
            "Завершить запись"
        } else {
            "Начать запись"
        };
        let replay = if mode & 1 != 0 {
            "Выключить повтор"
        } else {
            "Включить повтор"
        };
        for (command, label) in [
            (7, "Открыть VOID//REPLAY"),
            (5, "Оверлей"),
            (10, "Перезапустить панель"),
            (0, ""),
            (1, "Сохранить клип"),
            (2, record),
            (9, replay),
            (0, ""),
            (8, "Выйти"),
        ] {
            if command == 0 {
                // SAFETY: a separator has no associated text.
                let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
            } else {
                let caption = wide(&language.text(label));
                // SAFETY: AppendMenuW copies this null-terminated string before returning.
                let _ = unsafe { AppendMenuW(menu, MF_STRING, command, PCWSTR(caption.as_ptr())) };
            }
        }

        let mut pt = POINT::default();
        // SAFETY: retrieves current cursor screen coordinates.
        let _ = unsafe { GetCursorPos(&raw mut pt) };
        // SAFETY: required by Win32 before `TrackPopupMenu` on tray hosts.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        let mut flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
        if language.rtl() {
            flags |= windows::Win32::UI::WindowsAndMessaging::TPM_LAYOUTRTL;
        }
        // SAFETY: displays modal popup menu synchronously on the UI thread.
        let choice = unsafe { TrackPopupMenu(menu, flags, pt.x, pt.y, Some(0), hwnd, None) };
        // SAFETY: required by Win32 to dismiss stray tray menus cleanly.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
        // SAFETY: destroys menu created above.
        let _ = unsafe { DestroyMenu(menu) };
        (choice.0 > 0).then(|| choice.0 - 1)
    }

    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF(u32::from_le_bytes([r, g, b, 0]))
    }

    fn tint(dc: HDC, color: COLORREF) {
        // SAFETY: the DC is borrowed from BeginPaint on this thread.
        unsafe { SetDCBrushColor(dc, color) };
    }

    fn paint_icon(dc: HDC, scale: &impl Fn(i32) -> i32, text: &str, offset: i32) -> COLORREF {
        let saved = ["Клип сохранён", "Запись сохранена", "Видео сохранено"]
            .iter()
            .any(|&p| text.starts_with(p));
        let failed = ["Ошибка", "Не удалось", "Запись прервана", "Клип не сохранён"]
            .iter()
            .any(|&p| text.starts_with(p));
        let recording = text.starts_with("Запись включена");
        let (accent, background) = if saved {
            (rgb(110, 224, 182), rgb(30, 58, 54))
        } else if recording {
            (rgb(255, 116, 142), rgb(68, 35, 51))
        } else if failed {
            (rgb(255, 172, 128), rgb(68, 45, 38))
        } else {
            (rgb(192, 174, 255), rgb(49, 43, 76))
        };
        let tile = |l, t, r, b, radius| {
            // SAFETY: valid drawing context and positive logical coordinates.
            let _ = unsafe {
                RoundRect(
                    dc,
                    offset + scale(l),
                    scale(t),
                    offset + scale(r),
                    scale(b),
                    scale(radius),
                    scale(radius),
                )
            };
        };
        let glyph = |path: &[(i32, i32)]| {
            let points: Vec<_> =
                path.iter().map(|&(x, y)| POINT { x: offset + scale(x), y: scale(y) }).collect();
            // SAFETY: GDI reads the slice synchronously on this paint pass.
            let _ = unsafe { Polygon(dc, &points) };
        };
        tint(dc, background);
        tile(16, 17, 62, 63, 30);
        tint(dc, accent);
        if recording {
            // SAFETY: valid DC and logical circle coordinates.
            let _ = unsafe {
                Ellipse(dc, offset + scale(29), scale(30), offset + scale(49), scale(50))
            };
        } else if text.starts_with("Запись выключена") {
            tile(31, 32, 47, 48, 7);
        } else if text.starts_with("Запись на паузе") {
            tile(31, 30, 37, 50, 5);
            tile(41, 30, 47, 50, 5);
        } else if failed {
            tile(37, 28, 41, 43, 4);
            tile(37, 46, 41, 51, 4);
        } else if text.starts_with("Сохраняю клип") || text.starts_with("Сохраняю копию")
        {
            glyph(&[
                (37, 28),
                (41, 28),
                (41, 39),
                (46, 34),
                (49, 37),
                (39, 47),
                (29, 37),
                (32, 34),
                (37, 39),
            ]);
            tile(28, 49, 50, 52, 3);
        } else if text.starts_with("Уведомления включены") {
            tile(37, 28, 41, 33, 4);
            tile(31, 30, 47, 46, 15);
            glyph(&[
                (31, 38),
                (47, 38),
                (47, 42),
                (50, 46),
                (50, 47),
                (28, 47),
                (28, 46),
                (31, 42),
            ]);
            tile(36, 49, 42, 52, 3);
        } else if saved {
            glyph(&[(27, 40), (30, 37), (37, 44), (48, 32), (51, 35), (37, 50)]);
        } else {
            glyph(&[(27, 31), (33, 31), (39, 43), (45, 31), (51, 31), (41, 50), (37, 50)]);
        }
        accent
    }

    fn with_font<R>(dc: HDC, size: i32, paint: impl FnOnce() -> R) -> R {
        // SAFETY: temporary UI font for this synchronous paint pass.
        let font = unsafe {
            CreateFontW(
                -size,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(5),
                0,
                w!("Segoe UI"),
            )
        };
        if font.is_invalid() {
            return paint();
        }
        // SAFETY: select the newly allocated font into the paint DC.
        let old = unsafe { SelectObject(dc, font.into()) };
        let result = paint();
        if !old.is_invalid() {
            // SAFETY: restore the original font before releasing the new one.
            unsafe { SelectObject(dc, old) };
        }
        // SAFETY: only the temporary font belongs to this call.
        let _ = unsafe { DeleteObject(font.into()) };
        result
    }

    fn paint_toast(hwnd: HWND, text: &str, language: Language) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: called only for WM_PAINT on our own notification window.
        let dc = unsafe { BeginPaint(hwnd, &raw mut ps) };
        if dc.is_invalid() {
            return;
        }
        // Even a hidden layered window can receive WM_PAINT before the first
        // notification. DrawTextW can read *text when the count is zero, and
        // an empty Vec<u16> has a dangling 0x2 pointer.
        if text.is_empty() {
            // SAFETY: finish this paint pass without sending empty text to GDI.
            let _ = unsafe { EndPaint(hwnd, &raw const ps) };
            return;
        }
        let scale = dpi_scale(hwnd);
        let mut rect = RECT::default();
        // SAFETY: writes only our local RECT.
        let _ = unsafe { GetClientRect(hwnd, &raw mut rect) };
        // SAFETY: stock objects are borrowed from GDI, not owned.
        let brush = unsafe { GetStockObject(DC_BRUSH) };
        // SAFETY: borrow the stock null pen for borderless filled shapes.
        let pen = unsafe { GetStockObject(NULL_PEN) };
        // SAFETY: select these borrowed objects for this paint pass.
        let old_brush = unsafe { SelectObject(dc, brush) };
        // SAFETY: retain the previous pen for restoration.
        let old_pen = unsafe { SelectObject(dc, pen) };
        tint(dc, rgb(105, 101, 135));
        // SAFETY: fill within the window's client rectangle.
        unsafe { FillRect(dc, &raw const rect, HBRUSH(brush.0)) };
        tint(dc, rgb(23, 22, 34));
        let side = scale(1);
        // SAFETY: round the inner fill to match the window region.
        let _ = unsafe {
            RoundRect(dc, side, side, rect.right - side, rect.bottom - side, scale(32), scale(32))
        };
        let offset = if language.rtl() { rect.right - scale(78) } else { 0 };
        let accent = paint_icon(dc, &scale, text, offset);
        // Keep the original event for the icon. Windows shapes the translated text itself.
        let localized = language.text(text);
        let text = localized.as_ref();
        // SAFETY: restore original GDI pen.
        unsafe { SelectObject(dc, old_pen) };
        // SAFETY: restore original GDI brush.
        unsafe { SelectObject(dc, old_brush) };
        // SAFETY: use the painted background for text antialiasing.
        unsafe { SetBkMode(dc, TRANSPARENT) };
        let label = |line: &mut [u16], top, bottom, color, flags| {
            let mut area = RECT {
                left: scale(if language.rtl() { 16 } else { 78 }),
                top: scale(top),
                right: rect.right - scale(if language.rtl() { 78 } else { 16 }),
                bottom: scale(bottom),
            };
            // SAFETY: drawing state belongs to the current paint DC.
            unsafe { SetTextColor(dc, color) };
            let flags = if language.rtl() { flags | DT_RIGHT | DT_RTLREADING } else { flags };
            // SAFETY: DrawTextW gets a bounded UTF-16 slice and local rectangle.
            unsafe { DrawTextW(dc, line, &raw mut area, flags | DT_NOPREFIX | DT_END_ELLIPSIS) };
        };
        let single = with_font(dc, scale(17), || {
            let mut body = wide(text);
            let mut metrics = SIZE::default();
            // SAFETY: calculate text width in the selected font before wrapping.
            let fits = unsafe { GetTextExtentPoint32W(dc, &body, &raw mut metrics) }.as_bool()
                && metrics.cx <= rect.right - scale(94)
                && !text.contains(['\r', '\n']);
            let (top, bottom, flags) = if fits {
                (34, 62, DT_SINGLELINE | DT_VCENTER)
            } else {
                (27, 73, DT_WORDBREAK | DT_EDITCONTROL)
            };
            label(&mut body, top, bottom, rgb(246, 245, 255), flags);
            fits
        });
        with_font(dc, scale(12), || {
            let mut title = wide("VOID // REPLAY");
            let (top, bottom) = if single { (16, 33) } else { (8, 25) };
            label(&mut title, top, bottom, accent, DT_SINGLELINE | DT_VCENTER);
        });
        // SAFETY: pair exactly with BeginPaint above.
        let _ = unsafe { EndPaint(hwnd, &raw const ps) };
    }

    // Both processes need this class. In the frontend only the local glass
    // backdrops use it, so no extra host window or tray is necessary.
    fn register_desktop_class() -> Result<HMODULE, PlatformError> {
        // SAFETY: retrieve a borrowed handle to the current process module.
        let module = unsafe { GetModuleHandleW(None) }.map_err(|e| PlatformError::Win32 {
            action: "GetModuleHandleW",
            detail: e.to_string(),
        })?;
        let wc = WNDCLASSW {
            hInstance: module.into(),
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: HOST_CLASS,
            ..Default::default()
        };
        // SAFETY: the module, class name and callback live for this process.
        if unsafe { RegisterClassW(&raw const wc) } == 0 {
            // SAFETY: read the thread error immediately after RegisterClassW.
            let code = unsafe { GetLastError() };
            if code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(PlatformError::Win32 {
                    action: "RegisterClassW",
                    detail: code.0.to_string(),
                });
            }
        }
        Ok(module)
    }

    #[derive(Debug)]
    struct ThreadDpi(DPI_AWARENESS_CONTEXT);
    impl Drop for ThreadDpi {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: restored on this same thread after all its windows close.
                let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    #[derive(Debug)]
    pub struct DesktopGuard {
        _thread_affine: PhantomData<*mut ()>,
        _dpi: Option<ThreadDpi>,
    }

    impl DesktopGuard {
        /// Own tray, hotkeys and native notifications, without creating an
        /// eframe panel or viewport. The caller pumps this thread's queue.
        pub fn background(diagnostic: bool) -> Result<Self, PlatformError> {
            // The standalone process has no winit to set physical coordinates.
            // SAFETY: changes only this thread and the guard restores the previous value.
            let previous = ThreadDpi(unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            });
            Self::start(WindowHandle(0), diagnostic, None, Some(previous))
        }

        /// Attach only to this UI thread's existing panel. The separate host
        /// owns the instance mutex, message window, timers, keys and toast.
        pub fn frontend(panel: WindowHandle, wake: fn()) -> Result<Self, PlatformError> {
            let panel = HWND(panel.0 as *mut c_void);
            if !own_window(panel) {
                return Err(PlatformError::msg("Окно не принадлежит текущему потоку"));
            }
            if DESKTOP.with(|cell| cell.try_borrow().map_or(true, |st| st.is_some())) {
                return Err(PlatformError::msg("Окно управления уже создано"));
            }
            register_desktop_class()?;
            // Protect before the first paint. The panel stays usable without it:
            // the app reads the result back and the host never records it.
            // SAFETY: panel is owned by this UI thread.
            let _ = unsafe { SetWindowDisplayAffinity(panel, WDA_EXCLUDEFROMCAPTURE) };
            DESKTOP.with(|cell| {
                *cell.borrow_mut() = Some(DesktopState {
                    panel,
                    main_panel: panel,
                    frontend: true,
                    wake_ui: Some(wake),
                    ..Default::default()
                });
            });
            Ok(Self { _thread_affine: PhantomData, _dpi: None })
        }

        /// Check with Explorer immediately before hiding the only user window.
        /// No thread-local borrow crosses either synchronous shell call.
        #[must_use]
        pub fn ensure_tray(&self) -> bool {
            let Some(ni) = DESKTOP.with(|cell| {
                let guard = cell.try_borrow().ok()?;
                let st = guard.as_ref()?;
                (!st.diagnostic && !st.ni.hIcon.is_invalid()).then_some(st.ni)
            }) else {
                return false;
            };
            refresh_icon(&ni)
        }

        pub fn init(
            panel_hwnd: WindowHandle,
            diagnostic: bool,
            wake: fn(),
        ) -> Result<Self, PlatformError> {
            Self::start(panel_hwnd, diagnostic, Some(wake), None)
        }

        #[allow(clippy::too_many_lines)]
        fn start(
            panel_hwnd: WindowHandle,
            diagnostic: bool,
            wake_ui: Option<fn()>,
            dpi: Option<ThreadDpi>,
        ) -> Result<Self, PlatformError> {
            let panel = HWND(panel_hwnd.0 as *mut c_void);
            if DESKTOP.with(|cell| cell.try_borrow().map_or(true, |st| st.is_some())) {
                return Err(PlatformError::msg("Окно управления уже создано"));
            }
            if !panel.0.is_null() && !own_window(panel) {
                return Err(PlatformError::msg("Окно не принадлежит текущему потоку"));
            }
            let taskbar_msg = if diagnostic {
                0
            } else {
                // SAFETY: registers standard Explorer restart notification message.
                unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
            };
            let hinst = register_desktop_class()?;
            let title = if diagnostic { w!("VOID test") } else { host_title() };
            // SAFETY: creates hidden popup host window for tray and hotkey messages.
            let host = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    HOST_CLASS,
                    title,
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "CreateWindowExW",
                detail: e.to_string(),
            })?;
            // A standalone diagnostic has neither bindings nor an egui wake callback.
            if (!diagnostic || wake_ui.is_some())
                // SAFETY: creates a timer on our own host for focus-dependent bindings.
                && unsafe { SetTimer(Some(host), HOST_TIMER_ID, 100, None) } == 0
            {
                // SAFETY: cleans up `host` before returning error.
                let _ = unsafe { DestroyWindow(host) };
                return Err(PlatformError::Win32 { action: "SetTimer", detail: "failed".into() });
            }

            let mut toast = None;
            let mut ni = NOTIFYICONDATAW {
                cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
                ..Default::default()
            };
            {
                // SAFETY: creates click-through topmost toast window.
                if let Ok(t) = unsafe {
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW
                            | WS_EX_TOPMOST
                            | WS_EX_NOACTIVATE
                            | WS_EX_TRANSPARENT
                            | WS_EX_LAYERED,
                        HOST_CLASS,
                        w!("VOID · Уведомление"),
                        WS_POPUP,
                        0,
                        0,
                        1,
                        1,
                        None,
                        None,
                        Some(hinst.into()),
                        None,
                    )
                } {
                    // SAFETY: sets toast window opacity.
                    if unsafe { SetLayeredWindowAttributes(t, COLORREF(0), 249, LWA_ALPHA) }.is_ok()
                        // SAFETY: the application owns this native toast. Fail closed.
                        && unsafe { SetWindowDisplayAffinity(t, WDA_EXCLUDEFROMCAPTURE) }.is_ok()
                    {
                        toast = Some(t);
                    } else {
                        // SAFETY: don't keep an unprotected toast.
                        let _ = unsafe { DestroyWindow(t) };
                    }
                }
            }
            if !diagnostic {
                if !panel.0.is_null() {
                    // SAFETY: the panel belongs to this thread; the overlay is separate.
                    let _ = unsafe { SetWindowDisplayAffinity(panel, WDA_EXCLUDEFROMCAPTURE) };
                }
                ni.hWnd = host;
                ni.uID = 1;
                ni.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
                ni.uCallbackMessage = TRAY_CALLBACK_MSG;
                // SAFETY: loads shared default application icon (must NOT be destroyed).
                if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
                    ni.hIcon = icon;
                }
                copy_wide_fixed(&mut ni.szTip, "VOID//REPLAY");
                // SAFETY: adds the tray icon.
                let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &raw const ni) };
            }

            DESKTOP.with(|cell| {
                *cell.borrow_mut() = Some(DesktopState {
                    host,
                    panel,
                    main_panel: panel,
                    toast,
                    ni,
                    state: -1,
                    language: Language::Russian,
                    taskbar_msg,
                    diagnostic,
                    wake_ui,
                    ..Default::default()
                });
            });
            Ok(Self { _thread_affine: PhantomData, _dpi: dpi })
        }
    }

    impl Drop for DesktopGuard {
        fn drop(&mut self) {
            glass::protect_new(false);
            glass::hide();
            DESKTOP.with(|cell| {
                let Some(mut st) = cell.borrow_mut().take() else {
                    return;
                };
                if st.frontend {
                    if own_window(st.main_panel) {
                        remove_panel_block(st.main_panel);
                    }
                    // The panel and overlay belong to eframe, not this guard.
                    return;
                }
                st.wake_ui = None;
                // SAFETY: stops host timer.
                let _ = unsafe { KillTimer(Some(st.host), HOST_TIMER_ID) };
                if !st.diagnostic {
                    for idx in 0..5_i32 {
                        // SAFETY: unregisters any active global hotkey on teardown.
                        let _ = unsafe { UnregisterHotKey(Some(st.host), HOTKEY_BASE_ID + idx) };
                    }
                    // SAFETY: removes tray icon.
                    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &raw const st.ni) };
                    if st.custom_icon && !st.ni.hIcon.is_invalid() {
                        // SAFETY: destroys only custom icons created by `CreateIcon`, never `IDI_APPLICATION`.
                        let _ = unsafe { DestroyIcon(st.ni.hIcon) };
                    }
                }
                if let Some(toast) = st.toast {
                    // SAFETY: cancels any pending message before destruction.
                    let _ = unsafe { KillTimer(Some(toast), TOAST_TIMER_ID) };
                    // SAFETY: destroys toast popup window, including in diagnostics.
                    let _ = unsafe { DestroyWindow(toast) };
                }
                // SAFETY: destroys host window.
                let _ = unsafe { DestroyWindow(st.host) };
            });
        }
    }

    #[must_use]
    pub(super) fn now() -> i64 {
        let mut count = 0_i64;
        let mut freq = 1_i64;
        // SAFETY: reads process-independent monotonic QPC counter.
        let _ = unsafe { QueryPerformanceCounter(&raw mut count) };
        // SAFETY: reads constant QPC frequency.
        let _ = unsafe { QueryPerformanceFrequency(&raw mut freq) };
        if freq <= 0 {
            return 0;
        }
        let sec = count / freq;
        let rem = count % freq;
        sec.saturating_mul(1_000_000).saturating_add(rem.saturating_mul(1_000_000) / freq)
    }

    #[must_use]
    pub(super) fn free_space(path: &Path) -> Option<u64> {
        let dir = path.ancestors().find(|p| p.is_dir())?;
        let wide_dir = wide(&dir.to_string_lossy());
        let mut free_bytes = 0_u64;
        // SAFETY: `wide_dir` is NUL-terminated and outlives the synchronous OS call.
        unsafe {
            GetDiskFreeSpaceExW(PCWSTR(wide_dir.as_ptr()), Some(&raw mut free_bytes), None, None)
        }
        .ok()?;
        Some(free_bytes)
    }

    pub(super) fn move_file_no_replace(from: &Path, to: &Path) -> Result<(), PlatformError> {
        let w_from = wide(&from.to_string_lossy());
        let w_to = wide(&to.to_string_lossy());
        // SAFETY: `MoveFileW` refuses to replace an existing destination and copies both paths synchronously.
        unsafe { MoveFileW(PCWSTR(w_from.as_ptr()), PCWSTR(w_to.as_ptr())) }
            .map_err(|e| PlatformError::Win32 { action: "MoveFileW", detail: e.to_string() })
    }

    #[must_use]
    pub(super) fn foreground() -> bool {
        DESKTOP.with(|cell| {
            let guard = cell.borrow();
            let Some(st) = guard.as_ref() else {
                return false;
            };
            // SAFETY: compare only an actual UI root, never NULL == NULL.
            !st.panel.0.is_null() && unsafe { GetForegroundWindow() == st.panel }
        })
    }

    #[must_use]
    pub(super) fn alive(pid: ProcessId) -> bool {
        // SAFETY: opens process handle solely to poll exit status.
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid.0) }) else {
            // SAFETY: inspects error immediately after `OpenProcess`.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        };
        let owned = OwnedHandle(handle);
        // SAFETY: zero-timeout wait checks whether the process is still running.
        unsafe { WaitForSingleObject(owned.0, 0) == WAIT_TIMEOUT }
    }

    pub(super) fn activate_panel() {
        DESKTOP.with(|cell| {
            let guard = cell.borrow();
            let Some(st) = guard.as_ref() else {
                return;
            };
            let (host, panel, diagnostic) = (st.host, st.panel, st.diagnostic);
            drop(guard);
            if !own_window(panel) {
                return;
            }
            // SAFETY: queries current mouse capture owner on UI thread.
            let capture = unsafe { GetCapture() };
            if !capture.0.is_null()
                && (capture == host
                    || capture == panel
                    // SAFETY: checks whether capture belongs to a child control of our panel.
                    || unsafe { IsChild(panel, capture) }.as_bool())
            {
                // SAFETY: releases capture on our own controls only.
                let _ = unsafe { ReleaseCapture() };
            }
            if !diagnostic && !overlay_input::passive(panel) {
                // SAFETY: checks current foreground window.
                if unsafe { GetForegroundWindow() } != panel {
                    // SAFETY: brings panel to foreground.
                    let _ = unsafe { SetForegroundWindow(panel) };
                }
            }
        });
        maintain_notice();
        DESKTOP.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(st) = guard.as_mut()
            {
                sync_bindings(st);
            }
        });
    }

    #[must_use]
    pub(super) fn monitor_for_target(target: WindowHandle, is_monitor: bool) -> isize {
        if target.0 != 0 && is_monitor {
            return isize::try_from(target.0).unwrap_or(0);
        }
        DESKTOP.with(|cell| {
            let guard = cell.borrow();
            let panel = guard.as_ref().map_or_else(HWND::default, |st| st.panel);
            let active = if target.0 != 0 {
                HWND(target.0 as *mut c_void)
            } else {
                // SAFETY: reads foreground window handle.
                unsafe { GetForegroundWindow() }
            };
            let fallback = if active.0.is_null() { panel } else { active };
            // SAFETY: resolves nearest monitor handle without dereferencing the window.
            unsafe { MonitorFromWindow(fallback, MONITOR_DEFAULTTONEAREST) }.0 as isize
        })
    }

    pub(super) fn set_hide_from_capture(hidden: bool) {
        let affinity = if hidden { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        if let Some(panel) =
            DESKTOP.with(|cell| cell.try_borrow().ok()?.as_ref().map(|st| st.main_panel))
            && !panel.0.is_null()
        {
            // SAFETY: only the application's original top-level panel is affected.
            let _ = unsafe { SetWindowDisplayAffinity(panel, affinity) };
        }
    }

    fn own_window(hwnd: HWND) -> bool {
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0;
        // SAFETY: queries the owning thread and process by handle.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
        // SAFETY: returns current thread ID.
        let this_thread = unsafe { GetCurrentThreadId() };
        // SAFETY: returns current process ID.
        thread == this_thread && pid == unsafe { GetCurrentProcessId() }
    }

    const PANEL_BLOCK_ID: usize = 2;

    fn remove_panel_block(hwnd: HWND) {
        // SAFETY: this exact pair only belongs to the UI thread's main panel.
        let _ = unsafe {
            windows::Win32::UI::Shell::RemoveWindowSubclass(
                hwnd,
                Some(panel_block_proc),
                PANEL_BLOCK_ID,
            )
        };
    }

    unsafe extern "system" fn panel_block_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        use windows::Win32::UI::{
            Shell::DefSubclassProc,
            WindowsAndMessaging::{
                SW_HIDE, SWP_HIDEWINDOW, WINDOWPOS, WM_NCDESTROY, WM_WINDOWPOSCHANGED,
                WM_WINDOWPOSCHANGING,
            },
        };
        if msg == WM_WINDOWPOSCHANGING && lp.0 != 0 {
            // SAFETY: Windows supplies a mutable WINDOWPOS for this synchronous
            // message. Release the borrow before forwarding to the next proc.
            let pos = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
            if pos.hwnd == hwnd && pos.flags.contains(SWP_SHOWWINDOW) {
                pos.flags = (pos.flags & !SWP_SHOWWINDOW) | SWP_NOACTIVATE | SWP_HIDEWINDOW;
            }
        } else if msg == WM_WINDOWPOSCHANGED && visible(hwnd) {
            // ShowWindow may set WS_VISIBLE without a cancellable position change.
            // SAFETY: this subclass is scoped to the current thread's own root.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        } else if msg == WM_NCDESTROY {
            remove_panel_block(hwnd);
        }
        // SAFETY: keep geometry, DPI, hiding and destruction on the normal chain.
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }

    /// Suppress eframe's automatic first reveal during overlay-only startup.
    /// Removing the block does not show the panel or change the current root.
    pub fn block_panel_show(block: bool) {
        let Some(panel) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            guard.as_ref().filter(|st| st.frontend).map(|st| st.main_panel)
        }) else {
            return;
        };
        if !own_window(panel) {
            return;
        }
        if block {
            // The composited surface must also stay invisible while the OS processes
            // queued visibility commands from the first eframe paint.
            let cloak = BOOL(1);
            // SAFETY: current process owns this root and passes a live 32-bit flag.
            let _ = unsafe {
                DwmSetWindowAttribute(
                    panel,
                    windows::Win32::Graphics::Dwm::DWMWA_CLOAK,
                    (&raw const cloak).cast(),
                    4,
                )
            };
            // Hide a previously visible main panel synchronously. Restrict its
            // entire non-client frame too, so no frame can show behind the overlay
            // even if the window manager temporarily ignores a visibility command.
            // SAFETY: panel is the current UI thread's top-level window.
            let _ = unsafe { ShowWindow(panel, SW_HIDE) };
            if let Some(mut region) = empty_region() {
                // SAFETY: transfer ownership only if Windows accepts the empty region.
                if unsafe { SetWindowRgn(panel, Some(*region), false) } != 0 {
                    *region = HRGN::default();
                }
            }
            // SAFETY: no borrowed callback data. Reinstalling the same pair
            // is idempotent and only affects the owning thread's root HWND.
            let _ = unsafe {
                windows::Win32::UI::Shell::SetWindowSubclass(
                    panel,
                    Some(panel_block_proc),
                    PANEL_BLOCK_ID,
                    0,
                )
            };
        } else {
            remove_panel_block(panel);
            // SAFETY: restore the standard frame only on explicit panel activation.
            let _ = unsafe { SetWindowRgn(panel, None, true) };
            let cloak = BOOL(0);
            // SAFETY: remove the cloak we installed above on this UI thread.
            let _ = unsafe {
                DwmSetWindowAttribute(
                    panel,
                    windows::Win32::Graphics::Dwm::DWMWA_CLOAK,
                    (&raw const cloak).cast(),
                    4,
                )
            };
        }
    }

    #[must_use]
    pub fn panel_hidden() -> bool {
        DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| !visible(st.main_panel)))
    }

    fn visible(hwnd: HWND) -> bool {
        // SAFETY: queries a live or recently destroyed window, without dereferencing the handle.
        unsafe { IsWindowVisible(hwnd) }.as_bool()
    }

    fn minimized(hwnd: HWND) -> bool {
        // SAFETY: reads the window's current minimized state.
        unsafe { IsIconic(hwnd) }.as_bool()
    }

    struct OverlaySearch {
        visible_only: bool,
        found: Option<WindowHandle>,
    }

    // The title of the existing viewport can still be in the previous language
    // until winit processes the next frame. Compare exact, NUL-terminated titles.
    static OVERLAY_TITLES: std::sync::LazyLock<[Vec<u16>; Language::OPTIONS.len()]> =
        std::sync::LazyLock::new(|| {
            Language::OPTIONS.map(|(code, _)| wide(&Language::from_code(code).overlay_title()))
        });

    unsafe extern "system" fn match_overlay(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: EnumThreadWindows receives an exclusive pointer to this
        // stack value; the synchronous callback does not retain it.
        let query = unsafe { &mut *(data.0 as *mut OverlaySearch) };
        if !own_window(hwnd) || (query.visible_only && !visible(hwnd)) {
            return BOOL(1);
        }
        let mut text = [0_u16; 64];
        // SAFETY: the binding passes the capacity of this UTF-16 buffer.
        let length = unsafe { GetWindowTextW(hwnd, &mut text) };
        if length > 0 && OVERLAY_TITLES.iter().any(|title| text.starts_with(title)) {
            query.found = Some(WindowHandle(hwnd.0 as usize));
            return BOOL(0);
        }
        BOOL(1)
    }

    fn locate_overlay(visible_only: bool) -> Option<WindowHandle> {
        let mut query = OverlaySearch { visible_only, found: None };
        // SAFETY: current thread is the eframe UI thread.
        let thread = unsafe { GetCurrentThreadId() };
        // SAFETY: synchronous enumeration of this thread's top-level windows.
        let _ = unsafe {
            EnumThreadWindows(thread, Some(match_overlay), LPARAM((&raw mut query) as isize))
        };
        query.found
    }

    /// Find the visible egui overlay owned by this GUI thread.
    #[must_use]
    pub fn find_overlay() -> Option<WindowHandle> {
        locate_overlay(true)
    }

    /// Locate a viewport before its first frame, including while hidden.
    #[must_use]
    pub fn find_overlay_hidden() -> Option<WindowHandle> {
        locate_overlay(false)
    }

    #[must_use]
    pub fn passive_overlay(handle: WindowHandle) -> bool {
        overlay_input::passive(HWND(handle.0 as *mut c_void))
    }

    #[must_use]
    pub fn test_passive_overlay(handle: WindowHandle) -> bool {
        DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.diagnostic))
            && overlay_input::check(HWND(handle.0 as *mut c_void))
    }

    /// Change the active input root without showing the other window.
    pub fn set_root(handle: WindowHandle) {
        let next = HWND(handle.0 as *mut c_void);
        if !own_window(next) {
            return;
        }
        let Some((old, main, diagnostic)) = DESKTOP.with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            let st = guard.as_mut()?;
            if st.main_panel.0.is_null() || next == st.host || Some(next) == st.toast {
                return None;
            }
            if next == st.main_panel {
                st.previous = None;
            } else if next != st.panel && !st.diagnostic {
                // SAFETY: remember the foreground app only while entering the overlay.
                let mut previous = fullscreen::prepared().map_or_else(
                    || unsafe { GetForegroundWindow() },
                    |game| HWND(game.0 as *mut _),
                );
                if previous.0.is_null()
                    || previous == next
                    || previous == st.main_panel
                    || previous == st.host
                    || Some(previous) == st.toast
                {
                    previous = st.selected;
                }
                let mut pid = 0;
                let thread = if !previous.0.is_null() && visible(previous) && !minimized(previous) {
                    // SAFETY: store both IDs so we can reject stale HWNDs on return.
                    unsafe { GetWindowThreadProcessId(previous, Some(&raw mut pid)) }
                } else {
                    0
                };
                st.previous = (pid != 0 && thread != 0).then_some((previous, pid, thread));
            }
            let old = std::mem::replace(&mut st.panel, next);
            sync_bindings(st);
            Some((old, st.main_panel, st.diagnostic))
        }) else {
            return;
        };
        if next == main {
            fullscreen::end(old);
            glass::hide();
        } else {
            if old != next {
                overlay_input::prepare(next, diagnostic);
            }
            // SAFETY: this is our UI thread's overlay viewport.
            let ex = unsafe { GetWindowLongPtrW(next, GWL_EXSTYLE) };
            let tool = isize::try_from(WS_EX_TOOLWINDOW.0).unwrap_or_default();
            let app = isize::try_from(WS_EX_APPWINDOW.0).unwrap_or_default();
            let block = isize::try_from(WS_EX_NOACTIVATE.0).unwrap_or_default();
            let style = if overlay_input::passive(next) {
                (ex | tool | block) & !app
            } else {
                (ex | tool) & !(app | block)
            };
            if style != ex {
                // SAFETY: remove the overlay's taskbar entry, without changing visibility.
                let _ = unsafe { SetWindowLongPtrW(next, GWL_EXSTYLE, style) };
                // SAFETY: apply the style to this HWND without activating or moving it.
                let _ = unsafe {
                    SetWindowPos(
                        next,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
        }
        if old != next {
            release_pointer(old);
        }
    }

    fn release_pointer(old: HWND) {
        // SAFETY: checks the current mouse capture owner on this UI thread.
        let capture = unsafe { GetCapture() };
        if !old.0.is_null() && !capture.0.is_null()
            // SAFETY: release only this application's previous input root.
            && (capture == old || unsafe { IsChild(old, capture) }.as_bool())
        {
            // SAFETY: capture belongs to the old root, as verified above.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    /// Return focus only if the user has not switched away from the overlay.
    pub fn restore_focus() {
        let Some(((target, expected, thread), panel)) = DESKTOP.with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            let st = guard.as_mut()?;
            let previous = st.previous.take()?;
            (!st.diagnostic && st.panel != st.main_panel).then_some((previous, st.panel))
        }) else {
            return;
        };
        release_pointer(panel);
        let mut pid = 0;
        // SAFETY: only use the remembered HWND if it still belongs to the same app.
        let owner = unsafe { GetWindowThreadProcessId(target, Some(&raw mut pid)) };
        let passive = overlay_input::passive(panel);
        if owner == thread
            && expected == pid
            // SAFETY: only reactivate a different application.
            && pid != unsafe { GetCurrentProcessId() }
            && visible(target)
            // SAFETY: verify that the target accepts focus before restoring it.
            && unsafe { IsWindowEnabled(target) }.as_bool()
            && if passive {
                fullscreen::can_return(panel, (target.0 as usize, expected, thread))
            } else {
                // SAFETY: ensure the ordinary active panel still owns the foreground.
                unsafe { GetForegroundWindow() == panel }
            }
        {
            if minimized(target) {
                use windows::Win32::UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync};
                // SAFETY: only a previously visible, non-minimized foreground
                // window while VOID still has focus. Do not block on its thread.
                let _ = unsafe { ShowWindowAsync(target, SW_RESTORE) };
            }
            // SAFETY: uses the verified former foreground HWND.
            let _ = unsafe { SetForegroundWindow(target) };
        }
        fullscreen::end(panel);
    }

    // Keep the monitor selected on entry. Activating the overlay can itself
    // trigger a display-mode switch and change the foreground HWND.
    #[derive(Clone, Copy)]
    struct OverlayTarget {
        window: HWND,
        monitor: HMONITOR,
        area: RECT,
        dpi: u32,
    }

    thread_local! {
        static OVERLAY_TARGET: std::cell::Cell<Option<OverlayTarget>> = const { std::cell::Cell::new(None) };
    }

    fn display_bounds(monitor: HMONITOR) -> Option<(HMONITOR, RECT)> {
        let area = monitor_info(monitor)?.rcMonitor;
        (area.right > area.left && area.bottom > area.top).then_some((monitor, area))
    }

    /// Size the borderless egui viewport to the target monitor in physical
    /// pixels. Preserve visibility while Windows handles the DPI transition.
    #[must_use]
    pub fn position_overlay(handle: WindowHandle, target: WindowHandle, is_monitor: bool) -> bool {
        let hwnd = HWND(handle.0 as *mut c_void);
        if find_overlay_hidden() != Some(handle)
            || DESKTOP.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return true;
                };
                guard.as_ref().is_none_or(|st| {
                    hwnd == st.main_panel || hwnd == st.host || Some(hwnd) == st.toast
                })
            })
        {
            return false;
        }
        let display = HMONITOR(monitor_for_target(target, is_monitor) as *mut c_void);
        let Some((display, area)) = display_bounds(display).or_else(|| {
            display_bounds(HMONITOR(monitor_for_target(WindowHandle(0), false) as *mut c_void))
        }) else {
            return false;
        };
        // Reusing the same (procedure, id) pair updates the existing subclass.
        // SAFETY: only our thread's overlay. No context pointer or borrowed state
        // survives the call. The callback removes itself on WM_NCDESTROY.
        if !unsafe { windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(overlay_proc), 1, 0) }
            .as_bool()
        {
            return false;
        }
        // A backdrop on this monitor-sized window also blurs the holes in its HRGN.
        let material = DWMSBT_NONE;
        // SAFETY: DWM copies this 32-bit enum during the call for our own HWND.
        let _ = unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const material).cast(), 4)
        };
        fit_overlay(hwnd, display, area)
    }

    fn fit_overlay(hwnd: HWND, monitor: HMONITOR, area: RECT) -> bool {
        // SAFETY: own top-level viewport, never show or activate it here.
        if unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                area.left,
                area.top,
                area.right.saturating_sub(area.left),
                area.bottom.saturating_sub(area.top),
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS,
            )
        }
        .is_err()
        {
            return false;
        }
        // SAFETY: sample the window's DPI after synchronous DPI-change processing.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        OVERLAY_TARGET.set(Some(OverlayTarget { window: hwnd, monitor, area, dpi }));
        true
    }

    /// Reconcile the current display with the live viewport on the existing UI
    /// tick. A true result invalidates the renderer's cached mask and input map.
    #[must_use]
    pub fn refresh_overlay_display(handle: WindowHandle) -> bool {
        let hwnd = HWND(handle.0 as *mut c_void);
        let Some(old) = OVERLAY_TARGET.get().filter(|s| s.window == hwnd) else {
            return false;
        };
        let Some((monitor, area)) = display_bounds(old.monitor).or_else(|| {
            // SAFETY: USER32 resolves the current display if a mode switch
            // replaced the previous HMONITOR. Do not follow another app.
            display_bounds(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
        }) else {
            return false;
        };
        let mut current = RECT::default();
        // SAFETY: output is a writable local for our thread's own viewport.
        if unsafe { GetWindowRect(hwnd, &raw mut current) }.is_err() {
            return false;
        }
        fullscreen::resize(hwnd, area);
        if current == area && old.area == area && old.monitor == monitor && old.dpi != 0
            // SAFETY: read-only query on the same live HWND.
            && old.dpi == unsafe { GetDpiForWindow(hwnd) }
        {
            return false;
        }
        // Hide old hit targets and retire their glass before moving the HWND.
        // Never hold renderer state across reentrant USER32 calls. If the
        // monitor is still switching, the next tick retries the same target.
        if !set_overlay_regions(handle, &[], &[]) {
            return false;
        }
        release_pointer(hwnd);
        let _ = fit_overlay(hwnd, monitor, area);
        true
    }

    // SetWindowRgn uses the outer window's origin, including any invisible
    // non-client border. ClientToScreen and GetWindowRect use the UI thread's DPI.
    fn client_offset(hwnd: HWND) -> Option<POINT> {
        let mut origin = POINT::default();
        let mut window = RECT::default();
        // SAFETY: both APIs fill stack values for our own overlay on this thread.
        if !unsafe { ClientToScreen(hwnd, &raw mut origin) }.as_bool() {
            return None;
        }
        // SAFETY: the output lives until the synchronous call returns.
        unsafe { GetWindowRect(hwnd, &raw mut window) }.ok()?;
        Some(POINT { x: origin.x.checked_sub(window.left)?, y: origin.y.checked_sub(window.top)? })
    }

    fn empty_region() -> Option<Owned<HRGN>> {
        // SAFETY: valid empty bounds, newly allocated caller-owned region.
        let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
        // SAFETY: only the new valid HRGN is adopted, released by DeleteObject.
        (!region.is_invalid()).then(|| unsafe { Owned::new(region) })
    }

    fn widget_region(rects: &[[i32; 5]], offset: POINT) -> Option<Owned<HRGN>> {
        let union = empty_region()?;
        for &[left, top, right, bottom, radius] in rects {
            let width = right.checked_sub(left)?;
            let height = bottom.checked_sub(top)?;
            if width <= 0 || height <= 0 || radius < 0 {
                return None;
            }
            let diameter = radius.saturating_mul(2).min(width).min(height);
            let piece = if diameter < 2 {
                // SAFETY: finite integer coordinates, positive dimensions.
                unsafe { CreateRectRgn(left, top, right, bottom) }
            } else {
                // Unlike CreateRectRgn, the rounded rasterizer subtracts a pixel
                // from the right/bottom edges. Keep the same half-open bounds.
                let x = right.checked_add(1)?;
                let y = bottom.checked_add(1)?;
                // SAFETY: valid rectangle and a bounded, positive ellipse diameter.
                unsafe { CreateRoundRectRgn(left, top, x, y, diameter, diameter) }
            };
            if piece.is_invalid() {
                return None;
            }
            // SAFETY: this call allocated a new, uniquely owned region above.
            let piece = unsafe { Owned::new(piece) };
            // SAFETY: CombineRgn permits the destination to alias the first source.
            if unsafe { CombineRgn(Some(*union), Some(*union), Some(*piece), RGN_OR) } == RGN_ERROR
            {
                return None;
            }
        }
        // SAFETY: uniquely owned, still independent from the window.
        if unsafe { OffsetRgn(*union, offset.x, offset.y) } == RGN_ERROR {
            return None;
        }
        Some(union)
    }

    /// Set the overlay's visible and clickable surface. Each entry is
    /// [left, top, right, bottom, radius] in physical client pixels.
    /// No entries means an empty region, never a rectangular full-screen window.
    #[must_use]
    pub fn set_overlay_regions(
        handle: WindowHandle,
        rects: &[[i32; 5]],
        panes: &[[i32; 5]],
    ) -> bool {
        use windows::Win32::Graphics::Dwm::{
            DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DwmEnableBlurBehindWindow,
        };
        if find_overlay_hidden() != Some(handle) {
            return false;
        }
        let hwnd = HWND(handle.0 as *mut c_void);
        let Some(mut region) = client_offset(hwnd).and_then(|offset| widget_region(rects, offset))
        else {
            return false;
        };
        let blur = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: BOOL(1),
            hRgnBlur: *region,
            fTransitionOnMaximized: BOOL(0),
        };
        // SAFETY: DWM borrows our live mask before SetWindowRgn takes ownership.
        let _ = unsafe { DwmEnableBlurBehindWindow(hwnd, &raw const blur) };
        let redraw = visible(hwnd);
        // SAFETY: own UI-thread viewport, no RefCell borrow held across this
        // reentrant call. Windows takes ownership only if it succeeds.
        if unsafe { SetWindowRgn(hwnd, Some(*region), redraw) } == 0 {
            // USER32 kept the old shape. Restore the corresponding DWM mask
            // too, while the UI schedules a bounded retry for the new geometry.
            // SAFETY: the failed transfer left this HRGN owned and writable.
            if unsafe { GetWindowRgn(hwnd, *region) } != RGN_ERROR {
                // SAFETY: blur still references our live, now restored HRGN.
                let _ = unsafe { DwmEnableBlurBehindWindow(hwnd, &raw const blur) };
            }
            return false;
        }
        *region = HRGN::default();
        if redraw {
            // An expanded region can uncover old pixels cached in the HWND
            // bitmap. Clear only when geometry changes, clipped to our HRGN.
            if !rects.is_empty() && !clear_backing_bitmap(hwnd) {
                glass::hide();
                return false;
            }
            // The optional full-monitor dimmer is painted by egui alone. Never
            // create a monitor-sized DWM popup, even when acrylic falls back to grey.
            if panes.iter().all(|r| r[4] > 0 && rects.contains(r)) {
                glass::update(hwnd, panes);
            } else {
                glass::update(hwnd, &[]);
            }
        }
        true
    }

    // DirectComposition draws above the HWND's own bitmap. An egui clear
    // cannot erase stale pixels underneath the transparent part of the visual.
    fn erase_underlay(hwnd: HWND, dc: HDC) -> bool {
        use windows::Win32::Graphics::Gdi::{BLACKNESS, PatBlt};
        let mut rect = RECT::default();
        // SAFETY: called with the live viewport and its borrowed client DC.
        if dc.is_invalid() || unsafe { GetClientRect(hwnd, &raw mut rect) }.is_err() {
            return false;
        }
        let mut clip = RECT::default();
        // SAFETY: the message's DC can be completely clipped before the first
        // animation frame. There are no pixels to clear in that case.
        if unsafe { GetClipBox(dc, &raw mut clip) } == NULLREGION {
            return true;
        }
        // SAFETY: zero the clipped BGRA pixels. No GDI objects are retained.
        unsafe { PatBlt(dc, 0, 0, rect.right, rect.bottom, BLACKNESS) }.as_bool()
    }

    unsafe extern "system" fn overlay_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        use windows::Win32::UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass},
            WindowsAndMessaging::{
                WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT,
            },
        };
        if msg == DISMISS_FULLSCREEN {
            fullscreen::dismiss(hwnd);
            return LRESULT(0);
        }
        // SAFETY: pass the original live USER32 arguments to this viewport's filter.
        if let Some(result) = unsafe { overlay_input::filter(hwnd, msg, wp, lp) } {
            return result;
        }
        // winit keeps WS_CAPTION on a top-level undecorated HWND. USER32
        // can still paint its title bar into the bitmap below DirectComposition
        // when activation or a new window region invalidates the frame.
        if msg == WM_NCPAINT {
            return LRESULT(0);
        }
        if msg == WM_NCACTIVATE {
            // SAFETY: keep winit's focus handling. The documented -1 sentinel
            // tells DefWindowProc to skip drawing the non-client area.
            return unsafe { DefSubclassProc(hwnd, msg, wp, LPARAM(-1)) };
        }
        if msg == WM_ERASEBKGND && erase_underlay(hwnd, HDC(wp.0 as *mut c_void)) {
            return LRESULT(1);
        }
        // Do not resize recursively inside winit's scale-factor callback.
        // WM_DISPLAYCHANGE can arrive after Windows already resized the HWND.
        if matches!(msg, WM_DISPLAYCHANGE | WM_DPICHANGED | WM_NCDESTROY) {
            let _ = OVERLAY_TARGET.try_with(|cell| {
                if let Some(old) = cell.get().filter(|s| s.window == hwnd) {
                    cell.set((msg != WM_NCDESTROY).then_some(OverlayTarget { dpi: 0, ..old }));
                }
            });
        }
        if msg == WM_NCDESTROY
            || (msg == windows::Win32::UI::WindowsAndMessaging::WM_SHOWWINDOW && wp.0 == 0)
        {
            fullscreen::end(hwnd);
            glass::hide();
        }
        if msg == WM_NCDESTROY {
            // SAFETY: final notification for the HWND that owns this subclass.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(overlay_proc), id) };
        }
        // SAFETY: forward all unhandled messages to the next window procedure.
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }

    /// A hidden window can have an empty clipping region. Clear once after
    /// showing as well, even when Windows reuses the bitmap without an erase.
    #[must_use]
    pub fn clear_overlay_background(handle: WindowHandle) -> bool {
        if find_overlay() != Some(handle) {
            return false;
        }
        clear_backing_bitmap(HWND(handle.0 as *mut c_void))
    }

    fn clear_backing_bitmap(hwnd: HWND) -> bool {
        // SAFETY: borrow only the visible overlay's client DC on its UI thread.
        let dc = unsafe { GetDC(Some(hwnd)) };
        if dc.is_invalid() {
            return false;
        }
        let ok = erase_underlay(hwnd, dc);
        // SAFETY: release the same DC with the original HWND on the same thread.
        unsafe { ReleaseDC(Some(hwnd), dc) };
        ok
    }

    /// Set the main or overlay viewport's sharing policy. Zero indicates success.
    #[must_use]
    pub fn overlay_affinity(handle: WindowHandle, share: bool) -> u32 {
        let hwnd = HWND(handle.0 as *mut c_void);
        let allowed = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            Some(hwnd == st.main_panel || find_overlay_hidden() == Some(handle))
        });
        if allowed != Some(true) || !own_window(hwnd)
            // SAFETY: window display affinity is supported for top-level windows only.
            || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd
        {
            return ERROR_INVALID_WINDOW_HANDLE.0;
        }
        apply_affinity(hwnd, share)
    }

    // Unwrap only HRESULT_FROM_WIN32 errors. DWM and other facilities have
    // their own codes; dropping the high word would misidentify failures.
    const fn affinity_error(code: i32) -> u32 {
        let bits = code.cast_unsigned();
        match bits {
            0 => ERROR_GEN_FAILURE.0,
            0x8007_0001..=0x8007_ffff => bits & 0xffff,
            _ => bits,
        }
    }

    fn apply_affinity(hwnd: HWND, share: bool) -> u32 {
        let desired = if share { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        if share
            && visible(hwnd)
            // SAFETY: DwmFlush has no parameters and waits for this thread's compositor updates.
            && let Err(e) = unsafe { DwmFlush() }
        {
            return affinity_error(e.code().0);
        }
        // SAFETY: checked top-level window owned by this process and UI thread.
        if let Err(e) = unsafe { SetWindowDisplayAffinity(hwnd, desired) } {
            return affinity_error(e.code().0);
        }
        let mut actual = 0;
        // SAFETY: reads back the state where the compositor supports this query.
        if let Err(e) = unsafe { GetWindowDisplayAffinity(hwnd, &raw mut actual) } {
            return affinity_error(e.code().0);
        }
        if actual != desired.0 {
            return ERROR_INVALID_DATA.0;
        }
        if !share
            && visible(hwnd)
            // SAFETY: DwmFlush has no parameters and completes queued compositor updates.
            && let Err(e) = unsafe { DwmFlush() }
        {
            return affinity_error(e.code().0);
        }
        0
    }

    pub fn protect_new_glass(protect: bool) {
        glass::protect_new(protect);
    }
    /// All auxiliary windows, including the hidden toast, in deterministic order.
    #[must_use]
    pub fn capture_windows() -> Vec<WindowHandle> {
        let toast = DESKTOP.with(|cell| cell.try_borrow().ok()?.as_ref()?.toast);
        let mut handles = glass::windows()
            .into_iter()
            .chain(toast)
            .map(|w| WindowHandle(w.0 as usize))
            .collect::<Vec<_>>();
        handles.sort_unstable_by_key(|h| h.0);
        handles
    }
    /// Fail if Windows cannot apply the toast's capture policy before recording.
    #[must_use]
    pub fn share_notice(share: bool) -> bool {
        let Some((toast, current)) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            Some((st.toast, st.toast_shared))
        }) else {
            return false;
        };
        let Some(hwnd) = toast else {
            return true;
        };
        if current == share {
            let desired = if share { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
            let mut actual = 0;
            // SAFETY: this is our own native notification window. Check for
            // a partial change after a previous readback or DwmFlush failure.
            if unsafe { GetWindowDisplayAffinity(hwnd, &raw mut actual) }.is_ok()
                && actual == desired.0
            {
                return true;
            }
        }
        if apply_affinity(hwnd, share) != 0 {
            return false;
        }
        DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut().filter(|s| s.toast == Some(hwnd)) else {
                return false;
            };
            st.toast_shared = share;
            true
        })
    }

    /// False means the requested policy could not be confirmed on every pane.
    /// Remaining windows are protected and missing panes are retried on sync.
    #[must_use]
    pub fn share_glass(share: bool) -> bool {
        glass::share(share)
    }
    #[must_use]
    pub fn test_glass() -> (usize, bool) {
        glass::status()
    }

    fn diagnostic_region(hwnd: HWND) -> Option<Owned<HRGN>> {
        if !DESKTOP.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.diagnostic)) {
            return None;
        }
        let region = empty_region()?;
        // SAFETY: the API copies our diagnostic window's shape into a distinct,
        // caller-owned region. A missing window region is an error here.
        if unsafe { GetWindowRgn(hwnd, *region) } == RGN_ERROR {
            return None;
        }
        Some(region)
    }

    fn region_contains(region: HRGN, offset: POINT, x: i32, y: i32) -> bool {
        // SAFETY: queried while its owning guard is still alive.
        unsafe { PtInRegion(region, x.saturating_add(offset.x), y.saturating_add(offset.y)) }
            .as_bool()
    }

    /// Probe the overlay's own backing store, never the desktop or other apps.
    /// A center sample alone misses caption pixels near the toolbar's upper edge.
    #[must_use]
    pub fn test_overlay_edge(rect: [i32; 5], activate: bool) -> Option<Vec<u32>> {
        let hwnd = HWND(find_overlay()?.0 as *mut c_void);
        let region = diagnostic_region(hwnd)?;
        let offset = client_offset(hwnd)?;
        if activate {
            use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NCACTIVATE};
            // SAFETY: simulate a caption activation only on this diagnostic HWND.
            unsafe { SendMessageW(hwnd, WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(0))) };
        }
        let [left, top, right, bottom, _] = rect;
        let x = i32::midpoint(left, right);
        // SAFETY: current visible diagnostic window on this thread.
        let dc = unsafe { GetDC(Some(hwnd)) };
        if dc.is_invalid() {
            return None;
        }
        let samples = (top..bottom.min(top.saturating_add(12)))
            .map(|y| {
                if !region_contains(*region, offset, x, y) {
                    return u32::MAX;
                }
                // SAFETY: only sample points inside our own window mask.
                unsafe { GetPixel(dc, x, y) }.0
            })
            .collect();
        // SAFETY: release exactly once, using the HWND which supplied the DC.
        unsafe { ReleaseDC(Some(hwnd), dc) };
        Some(samples)
    }

    /// Check the actual Windows region and one visible backing pixel per widget.
    /// Only enabled for the in-process diagnostic viewport.
    #[must_use]
    pub fn test_overlay_regions(handle: WindowHandle, rects: &[[i32; 5]]) -> bool {
        if find_overlay_hidden() != Some(handle) {
            return false;
        }
        let hwnd = HWND(handle.0 as *mut c_void);
        let Some(actual) = diagnostic_region(hwnd) else { return false };
        let Some(offset) = client_offset(hwnd) else { return false };
        let Some(expected) = widget_region(rects, offset) else { return false };
        // SAFETY: live, independently owned copies of the two regions.
        if !unsafe { EqualRgn(*actual, *expected) }.as_bool() {
            return false;
        }
        if !visible(hwnd) || rects.is_empty() {
            return true;
        }
        let mut client = RECT::default();
        // SAFETY: the output is initialized and owned by this thread.
        if unsafe { GetClientRect(hwnd, &raw mut client) }.is_err() {
            return false;
        }
        // SAFETY: only the validated diagnostic window's client DC is borrowed.
        let dc = unsafe { GetDC(Some(hwnd)) };
        if dc.is_invalid() {
            return false;
        }
        let clear = rects.iter().all(|&[x, y, right, bottom, _]| {
            let x = i32::midpoint(x.max(0), right.min(client.right));
            let y = i32::midpoint(y.max(0), bottom.min(client.bottom));
            region_contains(*actual, offset, x, y)
                // SAFETY: test the visible client DC synchronously. An invalid
                // color inside a widget must fail the check as well.
                && unsafe { GetPixel(dc, x, y) }.0 == 0
        });
        // SAFETY: balanced with the GetDC above on this thread and HWND.
        unsafe { ReleaseDC(Some(hwnd), dc) };
        clear
    }

    /// Inspect only our own diagnostic viewport's backing bitmap, below the
    /// `DirectComposition` visual. An egui screenshot cannot see this layer.
    #[must_use]
    pub fn test_overlay_background() -> Option<[u32; 4]> {
        let hwnd = HWND(find_overlay()?.0 as *mut c_void);
        let region = diagnostic_region(hwnd)?;
        let offset = client_offset(hwnd)?;
        let mut rect = RECT::default();
        // SAFETY: find_overlay returns our visible viewport on this thread.
        unsafe { GetClientRect(hwnd, &raw mut rect) }.ok()?;
        let (w, h) = (rect.right, rect.bottom);
        // SAFETY: use the viewport DC only, never the desktop or another app.
        let dc = unsafe { GetDC(Some(hwnd)) };
        if dc.is_invalid() {
            return None;
        }
        let samples =
            [(w / 4, h / 3), (w / 3, h / 2), (w / 2, h / 2), (w - w / 4, h / 2)].map(|(x, y)| {
                if !region_contains(*region, offset, x, y) {
                    // The desktop shows through here. There is no backing
                    // pixel to sample and GetPixel may return CLR_INVALID.
                    return 0;
                }
                // SAFETY: query the borrowed DC synchronously in client coordinates.
                unsafe { GetPixel(dc, x, y) }.0
            });
        // SAFETY: release on the same thread with the HWND used to acquire it.
        unsafe { ReleaseDC(Some(hwnd), dc) };
        Some(samples)
    }

    pub fn test_open() {
        if let Some(host) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            st.diagnostic.then_some(st.host)
        }) {
            // SAFETY: queues a simulated left click to our diagnostic host only.
            let _ = unsafe {
                PostMessageW(
                    Some(host),
                    TRAY_CALLBACK_MSG,
                    WPARAM(1),
                    LPARAM(isize::try_from(WM_LBUTTONUP).unwrap_or_default()),
                )
            };
        }
    }

    pub(super) fn set_tray_mode(mode: i32, language: Language) {
        DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else { return };
            let Some(st) = guard.as_mut() else {
                return;
            };
            if st.diagnostic || st.frontend {
                st.language = language;
                return;
            }
            if st.state == mode && st.language == language {
                return;
            }
            st.state = mode;
            st.language = language;
            sync_bindings(st);
            let mut pixels = [0_u32; 32 * 32];
            let mask = [0_u8; 128];
            let color = if (mode & 2) != 0 {
                0xFFEF_4366_u32
            } else if (mode & 1) != 0 {
                0xFF10_A88A_u32
            } else {
                0xFF78_57DE_u32
            };
            for y in 0..32_i32 {
                for x in 0..32_i32 {
                    let dx = x - 16;
                    let dy = y - 16;
                    let idx = usize::try_from(y * 32 + x).unwrap_or(0);
                    if let Some(px) = pixels.get_mut(idx) {
                        if dx * dx + dy * dy < 225 {
                            *px = color;
                        }
                        if (9..24).contains(&y) && (dx.abs() - (24 - y) / 2).abs() <= 2 {
                            *px = 0xFFFF_FFFF;
                        }
                    }
                }
            }
            // SAFETY: gets current module handle for `CreateIcon`.
            let hinst = unsafe { GetModuleHandleW(None) }.ok();
            // SAFETY: creates a 32x32 ARGB tray icon from stack buffers.
            let new_icon = unsafe {
                CreateIcon(
                    hinst.map(Into::into),
                    32,
                    32,
                    1,
                    32,
                    mask.as_ptr(),
                    pixels.as_ptr().cast::<u8>(),
                )
            };
            if let Ok(icon) = new_icon {
                let prev = st.ni.hIcon;
                let was_custom = st.custom_icon;
                st.ni.hIcon = icon;
                st.custom_icon = true;
                let tip = if (mode & 4) != 0 {
                    "VOID · Пауза записи"
                } else if mode == 3 {
                    "VOID · Повтор и запись"
                } else if (mode & 2) != 0 {
                    "VOID · Запись"
                } else if mode == 1 {
                    "VOID · Мгновенный повтор"
                } else {
                    "VOID · Захват выключен"
                };
                copy_wide_fixed(&mut st.ni.szTip, &language.text(tip));
                let ni = st.ni;
                drop(guard);
                let _ = refresh_icon(&ni);
                if was_custom && !prev.is_invalid() {
                    // SAFETY: destroys only previously allocated custom icons.
                    let _ = unsafe { DestroyIcon(prev) };
                }
            }
        });
    }

    fn active_monitor(st: &DesktopState) -> HMONITOR {
        // SAFETY: selects the application currently owning focus.
        let fg = unsafe { GetForegroundWindow() };
        let window =
            if fg.0.is_null() || fg == st.host || Some(fg) == st.toast { st.panel } else { fg };
        // SAFETY: resolves by handle even if the foreground window just disappeared.
        unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) }
    }

    fn monitor_of(hwnd: HWND) -> HMONITOR {
        // SAFETY: a stale or missing window returns a null monitor.
        unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }
    }

    /// Set a one-shot display hint. The current replay may still be using a
    /// different source from the one highlighted by the settings panel.
    pub fn notice_target(target: WindowHandle, is_monitor: bool) {
        DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return;
            };
            let Some(st) = guard.as_mut() else {
                return;
            };
            let monitor = if target.0 != 0 {
                if is_monitor {
                    HMONITOR(target.0 as *mut c_void)
                } else {
                    monitor_of(HWND(target.0 as *mut c_void))
                }
            } else if !st.panel.0.is_null() && visible(st.panel) && !minimized(st.panel) {
                monitor_of(st.panel)
            } else {
                active_monitor(st)
            };
            st.next_monitor = (!monitor.0.is_null()).then_some(monitor);
        });
    }

    pub fn hide_notice() {
        let Some(toast) = DESKTOP.with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            let st = guard.as_mut()?;
            st.notice_until = None;
            st.dot = None;
            st.next_monitor = None;
            st.toast
        }) else {
            return;
        };
        // SAFETY: cancel only the timer on our notification window.
        let _ = unsafe { KillTimer(Some(toast), TOAST_TIMER_ID) };
        // SAFETY: no RefCell borrow crosses ShowWindow, which can re-enter wnd_proc.
        let _ = unsafe { ShowWindow(toast, SW_HIDE) };
    }

    fn bounds(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT::default();
        // SAFETY: the caller owns a writable RECT for the duration of the call.
        unsafe { GetWindowRect(hwnd, &raw mut rect) }.ok()?;
        Some(rect)
    }

    fn maintain_notice() {
        let Some((toast, until)) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            Some((st.toast?, st.notice_until?))
        }) else {
            return;
        };
        if Instant::now() >= until || !visible(toast) {
            hide_notice();
            return;
        }
        let Some(area) = bounds(toast) else {
            return;
        };
        // A fullscreen game can re-enter the topmost group after us. Limit the
        // scan and only raise our window if another visible window overlaps.
        let mut current = toast;
        for _ in 0..128 {
            // SAFETY: inspect the next window above ours in z-order.
            let Ok(other) = (unsafe { GetWindow(current, GW_HWNDPREV) }) else {
                break;
            };
            current = other;
            if other == toast || !visible(other) || minimized(other) {
                continue;
            }
            let Some(rect) = bounds(other) else {
                continue;
            };
            let mut overlap = RECT::default();
            // SAFETY: all three rectangles live on the current stack.
            if unsafe { IntersectRect(&raw mut overlap, &raw const area, &raw const rect) }
                .as_bool()
            {
                // SAFETY: restore z-order without moving the notification or activating it.
                let _ = unsafe {
                    SetWindowPos(
                        toast,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE,
                    )
                };
                break;
            }
        }
    }

    fn dpi_scale(hwnd: HWND) -> impl Fn(i32) -> i32 {
        // SAFETY: obtains the current DPI of the target toast window.
        let dpi = i32::try_from(unsafe { GetDpiForWindow(hwnd) }).unwrap_or(96);
        let dpi = if dpi == 0 { 96 } else { dpi };
        move |n| (n * dpi + 48) / 96
    }

    // The dot borrows the existing click-through, capture-protected toast.
    // Notices take priority. No timer or graphics context is needed for a steady dot.
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Indicator {
        mode: u8,
        corner: u8,
        alpha: u8,
        work: RECT,
    }

    impl Indicator {
        fn paint(self, hwnd: HWND) {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: this is WM_PAINT for our thread's layered notification window.
            let dc = unsafe { BeginPaint(hwnd, &raw mut ps) };
            if dc.is_invalid() {
                return;
            }
            let scale = dpi_scale(hwnd);
            let mut rect = RECT::default();
            // SAFETY: writes to this local rectangle.
            let _ = unsafe { GetClientRect(hwnd, &raw mut rect) };
            // SAFETY: borrow GDI's standard solid brush.
            let stock = unsafe { GetStockObject(DC_BRUSH) };
            // SAFETY: temporarily select the stock brush in this paint DC.
            let brush = unsafe { SelectObject(dc, stock) };
            // SAFETY: borrow the standard borderless pen.
            let null = unsafe { GetStockObject(NULL_PEN) };
            // SAFETY: remember the original pen for restoration.
            let pen = unsafe { SelectObject(dc, null) };
            let color = match self.mode & 7 {
                1 => rgb(53, 222, 171),
                2 => rgb(255, 73, 106),
                3 => rgb(255, 191, 79),
                _ => rgb(162, 155, 187),
            };
            for (inset, fill) in [(0, rgb(17, 17, 26)), (scale(3), color)] {
                tint(dc, fill);
                // SAFETY: all coordinates are relative to the dot client rectangle.
                let _ =
                    unsafe { Ellipse(dc, inset, inset, rect.right - inset, rect.bottom - inset) };
            }
            if self.mode & 8 != 0 {
                let mid = rect.bottom / 2;
                tint(dc, rgb(17, 17, 26));
                // SAFETY: draw a dark dash to signal a disabled microphone.
                let _ = unsafe {
                    RoundRect(
                        dc,
                        scale(6),
                        mid - scale(1),
                        rect.right - scale(6),
                        mid + scale(1),
                        2,
                        2,
                    )
                };
            }
            // SAFETY: restore the DC's original pen.
            unsafe { SelectObject(dc, pen) };
            // SAFETY: restore the DC's original brush.
            unsafe { SelectObject(dc, brush) };
            // SAFETY: pair with the successful BeginPaint call.
            let _ = unsafe { EndPaint(hwnd, &raw const ps) };
        }

        fn show(self, hwnd: HWND) -> bool {
            let scale = dpi_scale(hwnd);
            let size = scale(20);
            let pad = scale(16);
            let x = if self.corner & 1 == 0 {
                self.work.left + pad
            } else {
                self.work.right - size - pad
            };
            let y = if self.corner & 2 == 0 {
                self.work.top + pad
            } else {
                self.work.bottom - size - pad
            };
            // SAFETY: owned layered window. Its capture policy remains unchanged.
            if unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), self.alpha, LWA_ALPHA) }
                .is_err()
            {
                return false;
            }
            // SAFETY: dimensions are bounded by the current display scale.
            let r = unsafe { CreateRoundRectRgn(0, 0, size + 1, size + 1, size, size) };
            if r.is_invalid() {
                return false;
            }
            // SAFETY: USER32 owns the region only after a successful call.
            if unsafe { SetWindowRgn(hwnd, Some(r), false) } == 0 {
                // SAFETY: failed transfer leaves this region owned by us.
                let _ = unsafe { DeleteObject(r.into()) };
                return false;
            }
            // SAFETY: no state borrow crosses a potentially synchronous paint or move.
            let positioned = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    size,
                    size,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )
            }
            .is_ok();
            // SAFETY: invalidate the owned window after updating its region.
            positioned
                && unsafe { RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW) }
                    .as_bool()
        }
    }

    pub fn set_indicator(
        mode: u8,
        corner: u8,
        opacity: u8,
        target: WindowHandle,
        is_monitor: bool,
    ) {
        let Some((hwnd, previous, selected)) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            if st.notice_until.is_some() || (mode == 0 && st.dot.is_none()) {
                return None;
            }
            let mon = if target.0 == 0 {
                active_monitor(st)
            } else if is_monitor {
                HMONITOR(target.0 as *mut c_void)
            } else {
                monitor_of(HWND(target.0 as *mut c_void))
            };
            Some((st.toast?, st.dot, mon))
        }) else {
            return;
        };
        let Some(info) = monitor_info(selected).filter(|_| mode != 0) else {
            if previous.is_some() {
                hide_notice();
            }
            return;
        };
        let dot = Indicator {
            mode,
            corner,
            alpha: u8::try_from(u16::from(opacity.clamp(20, 100)) * 255 / 100).unwrap_or(255),
            work: info.rcWork,
        };
        if previous == Some(dot) {
            return;
        }
        DESKTOP.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.dot = Some(dot);
            }
        });
        if !dot.show(hwnd) {
            hide_notice();
        }
    }

    fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
        let mut info = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: Windows checks monitor validity and writes to initialized MONITORINFO.
        unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool().then_some(info)
    }

    fn position_notice(toast: HWND, monitor: HMONITOR, work: RECT) -> bool {
        // SAFETY: restore the standard opacity when replacing a status dot.
        if unsafe { SetLayeredWindowAttributes(toast, COLORREF(0), 249, LWA_ALPHA) }.is_err() {
            return false;
        }
        if monitor_of(toast) != monitor {
            hide_notice();
            // SAFETY: the target monitor's DPI is available after this hidden move.
            if unsafe {
                SetWindowPos(toast, None, work.left, work.top, 1, 1, SWP_NOACTIVATE | SWP_NOZORDER)
            }
            .is_err()
            {
                return false;
            }
        }
        let scale = dpi_scale(toast);
        let pad = scale(20);
        let width = scale(376).min(work.right - work.left - 2 * pad);
        let height = scale(80);
        if width <= scale(100) || height > work.bottom - work.top - pad {
            return false;
        }
        // SAFETY: create a fresh rounded region for this DPI and work area.
        let region: HRGN =
            unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, scale(34), scale(34)) };
        if region.is_invalid()
            // SAFETY: on success the OS takes ownership of the region.
            || unsafe { SetWindowRgn(toast, Some(region), false) } == 0
        {
            if !region.is_invalid() {
                // SAFETY: on failure we still own the region and must free it.
                let _ = unsafe { DeleteObject(region.into()) };
            }
            // SAFETY: clear any prior region if the DPI changed.
            let _ = unsafe { SetWindowRgn(toast, None, false) };
        }
        let armed = DESKTOP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut().filter(|st| st.toast == Some(toast)) else {
                return false;
            };
            st.notice_until = Some(Instant::now() + Duration::from_secs(3));
            true
        });
        // SAFETY: scoped timer on our notification window, refreshed on every replacement.
        if !armed || unsafe { SetTimer(Some(toast), TOAST_TIMER_ID, 250, None) } == 0 {
            return false;
        }
        // SAFETY: position above all windows without taking focus or ownership.
        if unsafe {
            SetWindowPos(
                toast,
                Some(HWND_TOPMOST),
                work.right - pad - width,
                work.top + pad,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )
        }
        .is_err()
        {
            return false;
        }
        // SAFETY: paint after all thread-local references have been released.
        let drawn =
            unsafe { RedrawWindow(Some(toast), None, None, RDW_INVALIDATE | RDW_UPDATENOW) }
                .as_bool();
        // SAFETY: verify the toast left keyboard focus unchanged.
        drawn && visible(toast) && unsafe { GetForegroundWindow() } != toast
    }

    pub(super) fn show_notice(text: &str) -> bool {
        if text.is_empty() {
            hide_notice();
            return true;
        }
        let Some((toast, preferred, fallback)) = DESKTOP.with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            let st = guard.as_mut()?;
            let monitor = st.next_monitor.take().unwrap_or_else(|| monitor_of(st.selected));
            st.dot = None;
            st.notice = text.chars().take(511).collect();
            Some((st.toast?, monitor, active_monitor(st)))
        }) else {
            return false;
        };
        let ok = [preferred, fallback]
            .into_iter()
            .find_map(|m| monitor_info(m).map(|info| (m, info.rcWork)))
            .is_some_and(|(m, work)| position_notice(toast, m, work));
        if !ok {
            hide_notice();
        }
        ok
    }

    fn gdi_count() -> u32 {
        // SAFETY: flush local pending GDI operations before measuring.
        let _ = unsafe { GdiFlush() };
        // SAFETY: borrowed pseudo-handle for this process.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: read only this process's GDI object count.
        unsafe { GetGuiResources(process, GR_GDIOBJECTS) }
    }

    /// Exercise the actual notification window only on an isolated diagnostic host.
    #[must_use]
    pub fn test_notice() -> bool {
        let Some((toast, shared)) = DESKTOP.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let st = guard.as_ref()?;
            st.diagnostic.then_some((st.toast?, st.toast_shared))
        }) else {
            return false;
        };
        notice_target(WindowHandle(0), false);
        let expected = DESKTOP.with(|cell| cell.try_borrow().ok()?.as_ref()?.next_monitor);
        let result = check_notice(toast, expected, shared);
        hide_notice();
        result
    }

    fn check_notice(toast: HWND, expected: Option<HMONITOR>, shared: bool) -> bool {
        if !show_notice("Сохраняю клип…") || expected != Some(monitor_of(toast)) {
            return false;
        }
        let before = gdi_count();
        let styles = isize::try_from(
            (WS_EX_TOPMOST
                | WS_EX_LAYERED
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW)
                .0,
        )
        .unwrap_or_default();
        for sample in
            ["Сохраняю клип…", "Клип сохранён · 30,0 с", "Уведомления включены", "Запись включена"]
                .into_iter()
                .cycle()
                .take(16)
        {
            if !show_notice(sample) {
                return false;
            }
            // SAFETY: query the owned diagnostic window's extended styles.
            if unsafe { GetWindowLongPtrW(toast, GWL_EXSTYLE) } & styles != styles {
                return false;
            }
            let mut affinity = 0;
            let desired = if shared { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
            // SAFETY: verify the current policy on the live diagnostic toast.
            if unsafe { GetWindowDisplayAffinity(toast, &raw mut affinity) }.is_err()
                || affinity != desired.0
            {
                return false;
            }
            hide_notice();
            if visible(toast) {
                return false;
            }
        }
        let after = gdi_count();
        before != 0 && after != 0 && after <= before.saturating_add(2)
    }

    pub(super) fn bind_hotkeys(
        keys: &[HotkeyCode; 5],
        game: WindowHandle,
        global: bool,
        editing: bool,
        test: bool,
    ) -> u32 {
        DESKTOP.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(st) = guard.as_mut() else {
                return 0;
            };
            if st.frontend {
                // Focus restoration uses this fallback when egui already owns
                // the foreground by the time the overlay is positioned.
                if !test {
                    st.selected = HWND(game.0 as *mut c_void);
                }
                return 0;
            }
            if st.diagnostic {
                return 0;
            }
            let next = keys.map(HotkeyCode::raw);
            let changed = changed_keys(&st.wanted, &next);
            if test {
                return probe_keys(st, &next, changed);
            }
            st.wanted = next;
            st.blocked &= !changed;
            // Do not display a delayed conflict under the new key's name.
            st.actions.retain(|(index, _)| {
                !(10..15).contains(index) || changed & (1 << (*index - 10)) == 0
            });
            st.selected = HWND(game.0 as *mut c_void);
            st.active_global = global;
            st.editing = editing;
            sync_bindings(st);
            if changed == 0 { st.blocked } else { st.blocked & changed }
        })
    }

    #[must_use]
    pub(super) fn poll_action() -> Option<(i32, i64)> {
        DESKTOP.with(|cell| cell.try_borrow_mut().ok()?.as_mut()?.actions.pop_front())
    }

    #[must_use]
    pub(super) fn sources() -> Vec<Source> {
        let mut out = Vec::new();
        let data = (&raw mut out) as isize;
        // SAFETY: synchronous `EnumWindows` keeps `out` exclusively borrowed for the entire call.
        let _ = unsafe { EnumWindows(Some(enum_window), LPARAM(data)) };
        // SAFETY: synchronous `EnumDisplayMonitors` keeps `out` exclusively borrowed for the entire call.
        let _ = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor), LPARAM(data)) };
        out
    }

    const fn is_void_executable(exe: &str) -> bool {
        exe.eq_ignore_ascii_case("VoidReplay.exe") || exe.eq_ignore_ascii_case("void-replay.exe")
    }

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut pid = 0_u32;
        // SAFETY: reads owning process ID of enumerated window.
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
        // SAFETY: reads current process ID.
        let self_pid = unsafe { GetCurrentProcessId() };
        if pid == 0
            || pid == self_pid
            // SAFETY: checks visibility of enumerated window.
            || !unsafe { IsWindowVisible(hwnd) }.as_bool()
            // SAFETY: excludes tool windows.
            || (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & 0x0000_0080) != 0
        {
            return BOOL(1);
        }
        let mut cloaked = 0_u32;
        // SAFETY: queries DWM cloaked attribute.
        let _ = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast::<c_void>(),
                u32::try_from(size_of::<u32>()).unwrap_or(4),
            )
        };
        if cloaked != 0 {
            return BOOL(1);
        }
        let mut title_buf = [0_u16; 512];
        // SAFETY: copies window title into stack buffer.
        if unsafe { GetWindowTextW(hwnd, &mut title_buf) } == 0 {
            return BOOL(1);
        }
        let mut path_buf = [0_u16; 2048];
        let mut path_str = String::new();
        // SAFETY: opens process with limited query permission to read executable path.
        let proc_res = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        if let Ok(proc_handle) = proc_res {
            let owned = OwnedHandle(proc_handle);
            let mut len = u32::try_from(path_buf.len()).unwrap_or(0);
            // SAFETY: retrieves full image path into stack buffer.
            if unsafe {
                QueryFullProcessImageNameW(
                    owned.0,
                    PROCESS_NAME_FORMAT(0),
                    PWSTR(path_buf.as_mut_ptr()),
                    &raw mut len,
                )
            }
            .is_ok()
            {
                let end = usize::try_from(len).unwrap_or(0).min(path_buf.len());
                path_str = String::from_utf16_lossy(path_buf.get(..end).unwrap_or(&[]));
            }
        }
        let exe = PathBuf::from(&path_str)
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        // Exclude the sibling process even though its PID differs. A game or
        // editor with "VoidReplay" merely in its window title remains available.
        if is_void_executable(&exe) {
            return BOOL(1);
        }
        let hwnd_val = hwnd.0 as usize;
        // SAFETY: `lparam` points to the live `Vec<Source>` on `sources()`'s stack.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<Source>) };
        list.push(Source {
            id: format!("w:{pid}:{hwnd_val}"),
            pid,
            name: from_wide_nul(&title_buf),
            monitor: false,
            exe,
            path: path_str,
            hwnd: hwnd_val,
        });
        BOOL(1)
    }

    unsafe extern "system" fn enum_monitor(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = u32::try_from(size_of::<MONITORINFOEXW>()).unwrap_or(0);
        // SAFETY: queries display monitor geometry and device name.
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let device = from_wide_nul(&info.szDevice);
            let name = format!("Монитор {device} · {}×{}", r.right - r.left, r.bottom - r.top);
            let handle = monitor.0 as usize;
            // SAFETY: `lparam` points to the live `Vec<Source>` on `sources()`'s stack.
            let list = unsafe { &mut *(lparam.0 as *mut Vec<Source>) };
            list.push(Source {
                id: format!("m:{handle}"),
                pid: 0,
                name,
                monitor: true,
                exe: String::new(),
                path: String::new(),
                hwnd: handle,
            });
        }
        BOOL(1)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    use void_core::{HotkeyCode, ProcessId, Source, WindowHandle};

    use crate::error::PlatformError;

    #[derive(Debug)]
    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        #[must_use]
        pub fn acquire(
            _open_overlay: bool,
            _language: impl FnOnce() -> void_core::locale::Language,
        ) -> Option<Self> {
            Some(Self)
        }

        #[must_use]
        pub const fn acquire_silent() -> Option<Self> {
            Some(Self)
        }
    }

    pub const fn report_failure(_language: void_core::locale::Language, _text: &str) {}

    #[must_use]
    pub const fn allow_foreground(_pid: u32) -> bool {
        false
    }
    pub const fn block_panel_show(_block: bool) {}
    pub const fn panel_hidden() -> bool {
        true
    }
    pub const fn set_ui_overlay(_raw: WindowHandle) {}
    pub const fn dismiss_fullscreen(_pid: u32) {}
    #[must_use]
    pub const fn pump_background(_wait_ms: u32) -> bool {
        false
    }

    #[derive(Debug)]
    pub struct DesktopGuard;

    impl DesktopGuard {
        pub const fn background(_diagnostic: bool) -> Result<Self, PlatformError> {
            Err(PlatformError::UnsupportedPlatform)
        }

        pub const fn frontend(_panel: WindowHandle, _wake: fn()) -> Result<Self, PlatformError> {
            Err(PlatformError::UnsupportedPlatform)
        }

        #[must_use]
        pub const fn ensure_tray(&self) -> bool {
            false
        }

        pub const fn init(
            _panel_hwnd: WindowHandle,
            _diagnostic: bool,
            _wake: fn(),
        ) -> Result<Self, PlatformError> {
            Err(PlatformError::UnsupportedPlatform)
        }
    }

    #[must_use]
    pub(super) const fn now() -> i64 {
        0
    }

    #[must_use]
    pub(super) const fn free_space(_path: &Path) -> Option<u64> {
        None
    }

    pub(super) const fn move_file_no_replace(
        _from: &Path,
        _to: &Path,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedPlatform)
    }

    #[must_use]
    pub(super) const fn foreground() -> bool {
        false
    }

    #[must_use]
    pub(super) const fn alive(_pid: ProcessId) -> bool {
        false
    }

    pub(super) const fn activate_panel() {}

    #[must_use]
    pub(super) const fn monitor_for_target(_target: WindowHandle, _is_monitor: bool) -> isize {
        0
    }

    pub(super) const fn set_hide_from_capture(_hidden: bool) {}
    pub const fn find_overlay() -> Option<WindowHandle> {
        None
    }
    pub const fn find_overlay_hidden() -> Option<WindowHandle> {
        None
    }
    pub const fn set_root(_handle: WindowHandle) {}
    pub const fn fullscreen_origin() -> Option<super::FullscreenOrigin> {
        None
    }
    pub const fn pending_handoff(_handle: WindowHandle) -> bool {
        false
    }
    pub const fn begin_fullscreen(_handle: WindowHandle, _game: super::FullscreenOrigin) -> bool {
        false
    }
    pub const fn passive_overlay(_handle: WindowHandle) -> bool {
        false
    }
    pub const fn test_passive_overlay(_handle: WindowHandle) -> bool {
        false
    }
    #[must_use]
    pub const fn share_glass(_share: bool) -> bool {
        true
    }
    pub const fn protect_new_glass(_protect: bool) {}
    pub const fn capture_windows() -> Vec<WindowHandle> {
        Vec::new()
    }
    pub const fn share_notice(_share: bool) -> bool {
        false
    }
    pub const fn test_glass() -> (usize, bool) {
        (0, true)
    }
    pub const fn set_overlay_regions(
        _handle: WindowHandle,
        _rects: &[[i32; 5]],
        _panes: &[[i32; 5]],
    ) -> bool {
        false
    }
    pub const fn test_overlay_regions(_handle: WindowHandle, _rects: &[[i32; 5]]) -> bool {
        false
    }
    pub const fn clear_overlay_background(_handle: WindowHandle) -> bool {
        false
    }
    pub const fn refresh_overlay_display(_handle: WindowHandle) -> bool {
        false
    }
    pub const fn overlay_affinity(_handle: WindowHandle, _share: bool) -> u32 {
        1
    }
    pub const fn position_overlay(
        _handle: WindowHandle,
        _target: WindowHandle,
        _is_monitor: bool,
    ) -> bool {
        false
    }
    pub const fn restore_focus() {}
    pub const fn test_overlay_edge(_: [i32; 5], _: bool) -> Option<Vec<u32>> {
        None
    }

    pub const fn test_overlay_background() -> Option<[u32; 4]> {
        None
    }
    pub const fn test_open() {}
    pub const fn test_notice() -> bool {
        false
    }
    pub const fn notice_target(_handle: WindowHandle, _is_monitor: bool) {}
    pub const fn hide_notice() {}
    pub const fn set_indicator(_: u8, _: u8, _: u8, _: WindowHandle, _: bool) {}

    pub(super) const fn set_tray_mode(_mode: i32, _language: void_core::locale::Language) {}

    pub(super) const fn show_notice(_text: &str) -> bool {
        false
    }

    #[must_use]
    pub(super) const fn bind_hotkeys(
        _keys: &[HotkeyCode; 5],
        _game: WindowHandle,
        _global: bool,
        _editing: bool,
        _test: bool,
    ) -> u32 {
        0
    }

    #[must_use]
    pub(super) const fn poll_action() -> Option<(i32, i64)> {
        None
    }

    #[must_use]
    pub(super) const fn sources() -> Vec<Source> {
        Vec::new()
    }
}

pub use imp::{
    DesktopGuard, SingleInstanceGuard, allow_foreground, begin_fullscreen, block_panel_show,
    capture_windows, clear_overlay_background, dismiss_fullscreen, find_overlay,
    find_overlay_hidden, fullscreen_origin, hide_notice, notice_target, overlay_affinity,
    panel_hidden, passive_overlay, pending_handoff, position_overlay, protect_new_glass,
    pump_background, refresh_overlay_display, report_failure, restore_focus, set_indicator,
    set_overlay_regions, set_root, set_ui_overlay, share_glass, share_notice, test_glass,
    test_notice, test_open, test_overlay_background, test_overlay_edge, test_overlay_regions,
    test_passive_overlay,
};

#[cfg(windows)]
pub use imp::{FullscreenStartup, warm_fullscreen};

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn now() -> i64 {
    imp::now()
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn free_space(path: &Path) -> Option<u64> {
    imp::free_space(path)
}

#[allow(clippy::missing_const_for_fn)]
pub fn move_file_no_replace(from: &Path, to: &Path) -> Result<(), PlatformError> {
    imp::move_file_no_replace(from, to)
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn foreground() -> bool {
    imp::foreground()
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn alive(pid: ProcessId) -> bool {
    imp::alive(pid)
}

#[allow(clippy::missing_const_for_fn)]
pub fn activate_panel() {
    imp::activate_panel();
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn monitor_for_target(target: WindowHandle, is_monitor: bool) -> isize {
    imp::monitor_for_target(target, is_monitor)
}

#[allow(clippy::missing_const_for_fn)]
pub fn set_hide_from_capture(hidden: bool) {
    imp::set_hide_from_capture(hidden);
}

#[allow(clippy::missing_const_for_fn)]
pub fn set_tray_mode(mode: i32, language: &str) {
    imp::set_tray_mode(mode, void_core::locale::Language::from_code(language));
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn show_notice(text: &str) -> bool {
    imp::show_notice(text)
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn bind_hotkeys(
    keys: &[HotkeyCode; 5],
    game: WindowHandle,
    global: bool,
    editing: bool,
    test: bool,
) -> u32 {
    imp::bind_hotkeys(keys, game, global, editing, test)
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn poll_action() -> Option<(i32, i64)> {
    imp::poll_action()
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn sources() -> Vec<Source> {
    imp::sources()
}
