//! Local system backdrops. A full-screen DWM material ignores even a complex
//! window region. Each non-activating popup therefore covers just one panel.
//! The egui viewport above it handles all input and draws the entire UI.
//! If acrylic is unavailable, the viewport's own translucent paint remains.
//! Builds without the attribute never get a popup, so nothing retries them.
use super::{
    BOOL, ClientToScreen, CreateWindowExW, DWMWA_SYSTEMBACKDROP_TYPE, DestroyWindow,
    DwmSetWindowAttribute, GetModuleHandleW, GetWindowDisplayAffinity, HDC, HOST_CLASS, HRGN,
    HTTRANSPARENT, HWND, LPARAM, LRESULT, MA_NOACTIVATE, POINT, RefCell, SWP_NOACTIVATE,
    SWP_NOCOPYBITS, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos,
    SetWindowRgn, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WPARAM, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, c_void,
    empty_region, erase_underlay, visible, w, widget_region,
};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dwm::{
    DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMSBT_TRANSIENTWINDOW,
    DwmEnableBlurBehindWindow,
};
use windows::Win32::UI::{
    Shell::SetWindowSubclass,
    WindowsAndMessaging::{GW_HWNDPREV, GetWindow, WM_NCDESTROY},
};

const RECHECK: Duration = Duration::from_millis(300);
const MAX_PANES: usize = 16;
thread_local! {
    static PROTECT_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SHARED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAYOUT: RefCell<Option<Layout>> = const { RefCell::new(None) };
}

// Keep geometry independent of HWND lifetime. A failed popup must not
// invalidate the healthy panes or require a widget drag to restore it.
struct Layout {
    overlay: HWND,
    rects: Vec<[i32; 5]>,
    panes: Vec<Option<Pane>>,
    checked: Instant,
}

struct Pane {
    hwnd: HWND,
    shared: bool,
    bounds: Option<[i32; 5]>,
}
impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: each pane owns one popup created on this thread.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
unsafe extern "system" fn pane_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or_default());
    }
    if msg == WM_ERASEBKGND && erase_underlay(hwnd, HDC(wp.0 as *mut c_void)) {
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        // SAFETY: release the per-window callback at final destruction.
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(pane_proc), id) };
    }
    // SAFETY: pass unhandled messages to the original procedure.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}
impl Pane {
    fn new() -> Option<Self> {
        // SAFETY: borrowed process module that registered HOST_CLASS.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        // SAFETY: hidden non-interactive popup on our current UI thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                HOST_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
        }
        .ok()?;
        let shared = SHARED.with(std::cell::Cell::get) && !PROTECT_NEW.with(std::cell::Cell::get);
        let mut pane = Self { hwnd, bounds: None, shared };
        // SAFETY: independent procedure with static lifetime, no callback state.
        if !unsafe { SetWindowSubclass(hwnd, Some(pane_proc), 1, 0) }.as_bool() {
            return None;
        }
        if !pane.set_share(shared) {
            return None;
        }
        let mask = empty_region()?;
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: BOOL(1),
            hRgnBlur: *mask,
            fTransitionOnMaximized: BOOL(0),
        };
        // SAFETY: DWM synchronously copies the mask before the owned region drops.
        unsafe { DwmEnableBlurBehindWindow(hwnd, &raw const bb) }.ok()?;
        let dark = BOOL(1);
        // SAFETY: DWM reads one 32-bit flag for this popup.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                4,
            )
        };
        let effect = DWMSBT_TRANSIENTWINDOW;
        // SAFETY: attribute is a 32-bit enum, copied during the call.
        unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const effect).cast(), 4)
        }
        .ok()?;
        Some(pane)
    }

    fn matches_share(&self, share: bool) -> bool {
        let desired = if share { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        let mut actual = 0;
        // SAFETY: this live popup belongs to us and we provide a writable output.
        unsafe { GetWindowDisplayAffinity(self.hwnd, &raw mut actual) }.is_ok()
            && actual == desired.0
    }

    fn set_share(&mut self, share: bool) -> bool {
        if !self.matches_share(share) {
            let desired = if share { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
            // SAFETY: owned, top-level popup on our UI thread.
            if unsafe { SetWindowDisplayAffinity(self.hwnd, desired) }.is_err()
                || !self.matches_share(share)
            {
                return false;
            }
        }
        self.shared = share;
        true
    }

    fn position(&mut self, above: HWND, origin: POINT, rect: [i32; 5]) -> bool {
        let [left, top, right, bottom, rad] = rect;
        // DWM samples the full rectangle even on windows with an HRGN.
        // Keep all four corners inside the rounded egui surface.
        let rad = rad.min((right - left) / 2).min((bottom - top) / 2);
        let inset = (rad.saturating_mul(3).saturating_add(9)) / 10;
        let (width, height) = (right - left - 2 * inset, bottom - top - 2 * inset);
        if width <= 0 || height <= 0 {
            return false;
        }
        let (left, top) = (left + inset, top + inset);
        let x = origin.x.saturating_add(left);
        let y = origin.y.saturating_add(top);
        let bounds = [x, y, width, height, rad];
        if self.bounds == Some(bounds) && visible(self.hwnd)
            // SAFETY: check current z-order rather than assuming it survived Alt+Tab.
            && unsafe { GetWindow(self.hwnd, GW_HWNDPREV) }.ok() == Some(above)
        {
            return true;
        }
        if self.bounds.is_none_or(|[_, _, old_w, old_h, old_rad]| {
            (old_w, old_h, old_rad) != (width, height, rad)
        }) {
            let Some(mut mask) =
                widget_region(&[[0, 0, width, height, rad - inset]], POINT::default())
            else {
                return false;
            };
            // SAFETY: this pane owns its window, USER32 takes the region on success.
            if unsafe { SetWindowRgn(self.hwnd, Some(*mask), false) } == 0 {
                return false;
            }
            *mask = HRGN::default();
        }
        // SAFETY: always behind the input viewport, no mouse or keyboard activation.
        if unsafe {
            SetWindowPos(
                self.hwnd,
                Some(above),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS | SWP_SHOWWINDOW,
            )
        }
        .is_err()
        {
            return false;
        }
        self.bounds = Some(bounds);
        true
    }
}
impl Layout {
    fn refresh(&mut self) {
        self.checked = Instant::now();
        let mut origin = POINT::default();
        if !visible(self.overlay)
            // SAFETY: this is the current viewport, and origin is writable.
            || !unsafe { ClientToScreen(self.overlay, &raw mut origin) }.as_bool()
        {
            // Keep the requested geometry for a later retry. Never leave a
            // floating backdrop on the desktop without a visible overlay.
            self.panes.clear();
            return;
        }
        self.panes.resize_with(self.rects.len(), || None);
        let mut above = self.overlay;
        for (slot, &rect) in self.panes.iter_mut().zip(&self.rects) {
            if slot.is_none() {
                *slot = Pane::new();
            }
            if let Some(pane) = slot {
                if pane.position(above, origin, rect) {
                    above = pane.hwnd;
                } else {
                    *slot = None;
                }
            }
        }
    }
}

pub(super) fn update(overlay: HWND, rects: &[[i32; 5]]) {
    if !crate::system::windows_build().system_backdrop() {
        return;
    }
    LAYOUT.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else { return };
        if rects.is_empty() || state.as_ref().is_some_and(|s| s.overlay != overlay) {
            *state = None;
        }
        if rects.is_empty() {
            return;
        }
        let layout = state.get_or_insert_with(|| Layout {
            overlay,
            rects: Vec::new(),
            panes: Vec::new(),
            checked: Instant::now(),
        });
        layout.rects.clear();
        layout.rects.extend(rects.iter().take(MAX_PANES).copied());
        layout.refresh();
    });
}

// New popups start excluded until the matching monitor filter is confirmed.
pub(super) fn protect_new(protect: bool) {
    PROTECT_NEW.with(|f| f.set(protect));
}

pub(super) fn windows() -> Vec<HWND> {
    LAYOUT.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else { return Vec::new() };
        let Some(layout) = state.as_mut() else { return Vec::new() };
        // The UI synchronizes capture handles even when the mask is unchanged.
        // Retry only at this low rate, without an extra timer or redraw loop.
        if layout.checked.elapsed() >= RECHECK {
            layout.refresh();
        }
        layout.panes.iter().flatten().map(|p| p.hwnd).collect()
    })
}

fn apply_share<T>(
    panes: &mut [Option<T>],
    share: bool,
    mut set: impl FnMut(&mut T, bool) -> bool,
) -> bool {
    if panes.iter_mut().flatten().all(|p| set(p, share)) {
        return true;
    }
    // A partly applied switch is never acknowledged. Recheck even the
    // failing HWND: its setter may have succeeded but readback failed.
    for slot in panes {
        if slot.as_mut().is_some_and(|p| !set(p, false)) {
            // Only retire a popup if we cannot confirm protection.
            *slot = None;
        }
    }
    false
}

pub(super) fn share(share: bool) -> bool {
    SHARED.with(|flag| flag.set(false));
    let ok = LAYOUT.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else { return false };
        state.as_mut().is_none_or(|layout| apply_share(&mut layout.panes, share, Pane::set_share))
    });
    if ok && share {
        SHARED.with(|flag| flag.set(true));
    }
    ok
}

pub(super) fn status() -> (usize, bool) {
    LAYOUT.with(|cell| {
        let state = cell.borrow();
        let Some(layout) = state.as_ref() else { return (0, true) };
        let count = layout.panes.iter().flatten().count();
        let valid = count == layout.rects.len()
            && layout.panes.iter().flatten().all(|p| visible(p.hwnd) && p.matches_share(p.shared));
        (count, valid)
    })
}

pub(super) fn hide() {
    let _ = SHARED.try_with(|flag| flag.set(false));
    let _ = LAYOUT.try_with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            *state = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::apply_share;

    #[test]
    fn failed_share_rolls_back_even_after_partial_success() {
        let mut panes = [Some((1, false)), Some((2, false)), Some((3, false))];
        let ok = apply_share(&mut panes, true, |(id, shared), desired| {
            *shared = desired;
            !desired || *id != 2
        });
        assert!(!ok);
        assert_eq!(panes, [Some((1, false)), Some((2, false)), Some((3, false))]);
    }

    #[test]
    fn failed_protection_only_retires_unverifiable_hwnd() {
        let mut panes = [Some((1, true)), Some((2, true)), Some((3, true))];
        let ok = apply_share(&mut panes, false, |(id, shared), desired| {
            *shared = desired;
            *id != 2
        });
        assert!(!ok);
        assert_eq!(panes, [Some((1, false)), None, Some((3, false))]);
    }
}
