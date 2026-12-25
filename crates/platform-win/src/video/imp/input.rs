//! Exactly one active capture API. Neither the encoder nor the replay buffer
//! depends on a particular session, HMONITOR generation or source dimensions.
use super::{
    CaptureEvent, FrameClock, GraphicsCaptureItem, HMONITOR, HWND, IDXGIFactory1,
    IGraphicsCaptureItemInterop, Pipeline, PlatformError, SizeInt32, WorkerSink,
    duplication::{DesktopFrame, Duplication},
    monitor::Presentation,
    motion::MonitorWatch,
    wgc,
};
use std::{
    thread,
    time::{Duration, Instant},
};
use void_core::WindowsBuild;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

pub(super) enum Input {
    Windows(Box<wgc::Reader>),
    Exclusive(Duplication),
}

pub(super) fn monitor_item(
    interop: &IGraphicsCaptureItemInterop,
    handle: HMONITOR,
) -> Result<GraphicsCaptureItem, PlatformError> {
    // SAFETY: only the output resolved from the user's monitor selection.
    unsafe { interop.CreateForMonitor(handle) }
        .map_err(|e| PlatformError::Win32 { action: "CreateForMonitor", detail: e.to_string() })
}

/// Only used for a user-selected monitor. Reopen WGC across fullscreen
/// transitions, even if the output geometry did not change. A frozen session
/// is replaced with duplication and stays there until the next transition.
/// Builds that cannot hide the WGC border start fullscreen on duplication.
#[derive(Default)]
pub(super) struct DesktopMode {
    windows: WindowsBuild,
    retry_at: u64,
    refusals: u8,
    last_image: u64,
    next_probe: u64,
    presentation: Presentation,
    fallback: bool,
    probed: bool,
}

impl DesktopMode {
    pub(super) fn new(windows: WindowsBuild) -> Self {
        Self { windows, ..Self::default() }
    }

    const fn duplicates(&self) -> bool {
        self.windows.duplicates_monitor(!matches!(self.presentation, Presentation::Desktop))
    }

    pub(super) fn reopen(&self, next: Presentation) -> bool {
        (self.presentation == Presentation::Exclusive) != (next == Presentation::Exclusive)
    }

    pub(super) fn needs_watch(&self) -> bool {
        self.presentation == Presentation::Exclusive && !self.fallback
    }

    pub(super) fn prefer_dxgi(&mut self, presentation: Presentation, now: u64) -> bool {
        if self.presentation != presentation {
            *self = Self { presentation, last_image: now, ..Self::new(self.windows) };
            self.fallback = self.duplicates();
        }
        #[cfg(test)]
        if self.needs_watch() && super::mode_test::refuse_wgc() {
            self.starved();
        }
        self.fallback && now >= self.retry_at
    }

    /// Do not oscillate between sources. A frozen exclusive session must
    /// not be selected again just because duplication also has a slow spell.
    pub(super) const fn starved(&mut self) -> bool {
        if matches!(self.presentation, Presentation::Exclusive) || self.duplicates() {
            return !std::mem::replace(&mut self.fallback, true);
        }
        if !matches!(self.presentation, Presentation::Borderless) || self.probed {
            return false;
        }
        self.fallback = !self.fallback;
        self.probed = !self.fallback;
        true
    }

    pub(super) const fn unavailable(&mut self, now: u64) {
        // A mode change can briefly deny DuplicateOutput. Keep WGC alive
        // between attempts. Cap retries on a permanently incompatible output.
        let delay = match self.refusals {
            0 => 450,
            1 => 900,
            2 => 1_800,
            _ => 5_000,
        };
        self.refusals = self.refusals.saturating_add(1);
        self.retry_at = now.saturating_add(delay);
        // Each attempt interrupts WGC. Outside exclusive mode, settle for its
        // border on an output that never accepts duplication.
        let retry = self.duplicates() && self.refusals <= 3;
        if !matches!(self.presentation, Presentation::Exclusive) && !retry {
            self.probed |= self.fallback;
            self.fallback = false;
        }
    }

    pub(super) const fn presented(&mut self) {
        self.refusals = 0;
        self.retry_at = 0;
    }

    pub(super) const fn lost(&mut self, now: u64) {
        self.retry_at = now.saturating_add(700);
        if !matches!(self.presentation, Presentation::Exclusive) && !self.duplicates() {
            self.probed |= self.fallback;
            self.fallback = false;
        }
    }

    pub(super) const fn arm(&mut self, now: u64) {
        self.last_image = now;
    }

    /// A timeout or pointer-only notification is normal. Reopen duplication
    /// only after sustained silence with recent input, and keep a cooldown
    /// across restarts in case the game is genuinely paused on a still menu.
    pub(super) fn stalled(&mut self, now: u64, idle_ms: impl FnOnce() -> Option<u32>) -> bool {
        if now < self.next_probe
            || now.saturating_sub(self.last_image) < 2_000
            || idle_ms().is_none_or(|idle| idle >= 1_000)
        {
            return false;
        }
        self.next_probe = now.saturating_add(15_000);
        true
    }
}

/// Count real output gaps, not just failed surface allocations. No history
/// allocation or per-frame logging, and no fabricated frames in the replay.
#[derive(Default)]
pub(super) struct Cadence {
    since: Option<i64>,
    last: i64,
    submitted: i64,
    gaps: u32,
    worst: i64,
    slow_windows: u8,
}

pub(super) struct SlowWindow {
    pub(super) fps: i64,
    pub(super) gaps: u32,
    pub(super) worst_ms: i64,
    pub(super) sustained: bool,
}

impl Cadence {
    pub(super) fn observe(&mut self, pts: i64, target: i32) -> Option<SlowWindow> {
        let Some(since) = self.since else {
            self.since = Some(pts);
            self.last = pts;
            return None;
        };
        let delta = pts.saturating_sub(self.last);
        self.last = pts;
        self.submitted += 1;
        let hz = i64::from(target.clamp(1, 120));
        if delta > 3_000_000 / hz {
            self.gaps += 1;
            self.worst = self.worst.max(delta);
        }
        let elapsed = pts.saturating_sub(since);
        if elapsed < 2_000_000 {
            return None;
        }
        let fps = self.submitted * 1_000_000 / elapsed;
        // Loading a map or opening a menu can cost a single sample. Require
        // consecutive bad samples before abandoning a working capture API.
        let bad = self.gaps >= 3 && fps * 5 < hz * 4;
        let slow_windows = if bad { self.slow_windows.saturating_add(1) } else { 0 };
        let slow = bad.then_some(SlowWindow {
            fps,
            gaps: self.gaps,
            worst_ms: self.worst / 1000,
            sustained: slow_windows >= 3,
        });
        *self = Self { since: Some(pts), last: pts, slow_windows, ..Self::default() };
        slow
    }
}

// The recorder must not reuse a confirmation issued by a previous WGC session.
// Drain any outstanding opt-in to sharing before reading from another session.
fn protected(request: &super::FilterRequest) -> bool {
    request.windows.iter().zip(request.owners.iter()).all(|(&window, &owner)| {
        if super::Owner::of(window) != Some(owner) {
            return true;
        }
        let mut affinity = 0;
        // SAFETY: read back an owned UI window's display policy, never change the
        // policy of the game. If readback fails, no new source will be used.
        unsafe { GetWindowDisplayAffinity(HWND(window.0 as *mut _), &raw mut affinity) }.is_ok()
            && affinity == WDA_EXCLUDEFROMCAPTURE.0
    })
}

impl Input {
    pub(super) fn retire(self, sink: &WorkerSink) -> Result<(), PlatformError> {
        if let Self::Windows(reader) = self {
            let shared = reader.filter.confirmed.clone();
            drop(reader);
            if !shared.windows.is_empty() {
                sink.emit_event(CaptureEvent::OverlayFilter(0));
                let reply = super::super::revoke_overlay()?;
                let deadline = Instant::now() + Duration::from_secs(4);
                while !reply.load(std::sync::atomic::Ordering::Acquire) || !protected(&shared) {
                    if sink.is_stopped() {
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        return Err(PlatformError::msg(
                            "Не удалось защитить окна VOID после смены режима экрана.",
                        ));
                    }
                    thread::sleep(Duration::from_millis(12));
                }
                // SAFETY: flush already requested policy changes before acquiring a new frame.
                unsafe { super::DwmFlush() }.map_err(|e| PlatformError::Win32 {
                    action: "DwmFlush",
                    detail: e.to_string(),
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn windows(
        item: GraphicsCaptureItem,
        pipeline: &Pipeline,
        sink: &WorkerSink,
    ) -> Result<Self, PlatformError> {
        wgc::Reader::start(item, &pipeline.wgc_device, pipeline.converter.fps, sink)
            .map(Box::new)
            .map(Self::Windows)
    }

    pub(super) fn monitor(
        screen: super::monitor::Screen,
        fullscreen: bool,
        interop: &IGraphicsCaptureItemInterop,
        factory: &IDXGIFactory1,
        pipeline: &Pipeline,
        sink: &WorkerSink,
    ) -> Result<Self, PlatformError> {
        if fullscreen {
            match Duplication::open(&pipeline.gpu.device, factory, screen.handle) {
                Ok(reader) => {
                    let size = screen.size();
                    sink.emit_event(CaptureEvent::Log(format!(
                        "DXGI · полноэкранный захват · {}×{}",
                        size.Width, size.Height
                    )));
                    return Ok(Self::Exclusive(reader));
                }
                Err(error) => sink.emit_event(CaptureEvent::Log(format!(
                    "DXGI недоступен · {error} · возврат к WGC"
                ))),
            }
        }
        Self::windows(monitor_item(interop, screen.handle)?, pipeline, sink)
    }

    pub(super) fn closed(&self) -> bool {
        matches!(self, Self::Windows(reader) if reader.closed())
    }
    pub(super) const fn desktop(&self) -> bool {
        matches!(self, Self::Exclusive(_))
    }

    pub(super) fn next(
        &mut self,
        pipeline: &Pipeline,
        monitor: bool,
        sink: &WorkerSink,
    ) -> Result<Option<Frame<'_>>, PlatformError> {
        match self {
            Self::Windows(reader) => {
                let Some(frame) = reader.next(&pipeline.wgc_device, monitor, sink)? else {
                    return Ok(None);
                };
                Ok(Some(Frame::Windows(frame, reader.size)))
            }
            Self::Exclusive(reader) => reader.acquire(45).map(|opt| opt.map(Frame::Desktop)),
        }
    }
}

pub(super) enum Frame<'a> {
    Windows(wgc::Frame, SizeInt32),
    Desktop(DesktopFrame<'a>),
}
impl Frame<'_> {
    pub(super) fn timing(&self) -> (SizeInt32, i64) {
        match self {
            Self::Windows(frame, size) => (*size, frame.timestamp()),
            Self::Desktop(frame) => (frame.size, frame.pts_us),
        }
    }

    pub(super) fn convert(
        &self,
        pipeline: &mut Pipeline,
        clock: &FrameClock,
        sink: &WorkerSink,
        watch: Option<&mut MonitorWatch>,
        now: u64,
    ) -> Result<Option<(usize, i64, bool)>, PlatformError> {
        let (size, pts_us) = self.timing();
        if !clock.ready(pts_us) {
            return Ok(None);
        }
        let mut available =
            pipeline.converter.acquire_output(&pipeline.gpu, &mut pipeline.encoder, size)?;
        if available.is_none() {
            // Do not wait on the real-time thread. Poll once in case the codec
            // has released delayed frames since the previous submission.
            pipeline.encoder.receive(&mut |pkt| {
                sink.emit_packet(
                    super::TrackId::Video,
                    pkt.pts_us,
                    pkt.duration_us,
                    pkt.is_idr,
                    pkt.data,
                );
            })?;
            available =
                pipeline.converter.acquire_output(&pipeline.gpu, &mut pipeline.encoder, size)?;
        }
        let Some(slot) = available else {
            sink.emit_event(CaptureEvent::VideoDrops(1));
            return Ok(None);
        };
        let gpu = &pipeline.gpu;
        let stalled = match self {
            Self::Windows(frame, _) => {
                let texture = frame.texture()?;
                pipeline.converter.convert(gpu, &texture, slot)?;
                watch.is_some_and(|guard| guard.stalled(gpu, &texture, size, now))
            }
            Self::Desktop(frame) => {
                pipeline.converter.convert(gpu, &frame.texture, slot)?;
                false
            }
        };
        Ok(Some((slot, pts_us, stalled)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_repeated_gameplay_gaps_but_not_steady_lower_fps_or_one_pause() {
        let mut cadence = Cadence::default();
        for i in 0..=60 {
            assert!(cadence.observe(i * 1_000_000 / 30, 60).is_none());
        }
        assert!(cadence.observe(8_000_000, 60).is_none());
        let mut time = 8_000_000;
        let report = (1..=68).find_map(|i| {
            time += if i % 16 == 0 { 250_000 } else { 16_667 };
            cadence.observe(time, 60)
        });
        assert!(report.is_some_and(|bad| bad.fps < 40 && bad.worst_ms == 250 && bad.gaps >= 3));
    }
    #[test]
    fn a_map_load_does_not_change_capture_for_the_rest_of_the_match() {
        let mut cadence = Cadence::default();
        let mut time = 0;
        assert!(cadence.observe(time, 60).is_none());
        let mut sample = |step: i64| {
            let mut observed = None;
            for _ in 0..2_000_000 / step {
                time += step;
                observed = cadence.observe(time, 60);
            }
            observed.map(|bad| bad.sustained)
        };
        assert_eq!(sample(80_000), Some(false));
        assert_eq!(sample(20_000), None);
        assert_eq!(sample(80_000), Some(false));
        assert_eq!(sample(80_000), Some(false));
        assert_eq!(sample(80_000), Some(true));
        assert_eq!(sample(20_000), None);
        assert_eq!(sample(80_000), Some(false));
    }

    #[test]
    fn fullscreen_reopens_and_keeps_dxgi_after_a_stale_image_until_alt_tab() {
        use Presentation::{Desktop, Exclusive};
        let mut mode = DesktopMode::default();
        assert!(!mode.prefer_dxgi(Desktop, 0));
        assert!(mode.reopen(Exclusive));
        assert!(!mode.prefer_dxgi(Exclusive, 180));
        assert!(!mode.reopen(Exclusive));
        assert!(mode.needs_watch());
        assert!(mode.starved());
        assert!(!mode.needs_watch());
        assert!(mode.prefer_dxgi(Exclusive, 190));
        assert!(!mode.starved());
        mode.lost(200);
        assert!(!mode.prefer_dxgi(Exclusive, 899));
        assert!(mode.prefer_dxgi(Exclusive, 900));
        mode.unavailable(950);
        assert!(!mode.prefer_dxgi(Exclusive, 1_399));
        assert!(mode.prefer_dxgi(Exclusive, 1_400));
        mode.unavailable(6_000);
        assert!(mode.reopen(Desktop));
        assert!(!mode.prefer_dxgi(Desktop, 6_050));
        assert!(!mode.needs_watch());
        assert!(!mode.prefer_dxgi(Exclusive, 6_100));
        assert!(mode.needs_watch());
    }

    #[test]
    fn repeated_denials_back_off_until_a_real_dxgi_frame_arrives() {
        use Presentation::Exclusive;
        let mut mode = DesktopMode::default();
        let mut time = 0;
        assert!(!mode.prefer_dxgi(Exclusive, time));
        assert!(mode.starved());
        assert!(mode.prefer_dxgi(Exclusive, time));
        for delay in [450, 900, 1_800, 5_000, 5_000] {
            mode.unavailable(time);
            time += delay;
            assert!(!mode.prefer_dxgi(Exclusive, time - 1));
            assert!(mode.prefer_dxgi(Exclusive, time));
        }
        mode.presented();
        mode.unavailable(time);
        assert!(mode.prefer_dxgi(Exclusive, time + 450));
    }

    #[test]
    fn borderless_uses_wgc_and_can_fall_back_without_oscillating() {
        use Presentation::{Borderless, Desktop, Exclusive};
        let mut mode = DesktopMode::default();
        assert!(!mode.prefer_dxgi(Borderless, 0));
        assert!(mode.starved());
        assert!(mode.prefer_dxgi(Borderless, 3_000));
        assert!(mode.starved());
        assert!(!mode.prefer_dxgi(Borderless, 6_000));
        assert!(!mode.starved());
        assert!(!mode.prefer_dxgi(Borderless, 9_000));
        assert!(!mode.prefer_dxgi(Exclusive, 10_000));
        assert!(mode.starved());
        assert!(!mode.starved());
        assert!(!mode.prefer_dxgi(Desktop, 11_000));
        assert!(!mode.starved());
    }

    #[test]
    fn windows_10_records_fullscreen_through_dxgi_and_the_desktop_through_wgc() {
        use Presentation::{Borderless, Desktop, Exclusive};
        for fullscreen in [Borderless, Exclusive] {
            let mut mode = DesktopMode::new(WindowsBuild(19_045));
            assert!(!mode.prefer_dxgi(Desktop, 0));
            assert!(mode.prefer_dxgi(fullscreen, 180));
            assert!(!mode.needs_watch());
            // A still menu reopens the same source instead of bringing the border back.
            assert!(!mode.starved());
            assert!(mode.prefer_dxgi(fullscreen, 3_000));
            mode.lost(4_000);
            assert!(!mode.prefer_dxgi(fullscreen, 4_699));
            assert!(mode.prefer_dxgi(fullscreen, 4_700));
            assert!(!mode.prefer_dxgi(Desktop, 5_000));
        }
    }

    #[test]
    fn windows_10_borderless_settles_for_wgc_after_repeated_dxgi_refusals() {
        use Presentation::{Borderless, Desktop};
        let mut mode = DesktopMode::new(WindowsBuild(19_045));
        let mut time = 0;
        assert!(mode.prefer_dxgi(Borderless, time));
        for delay in [450, 900, 1_800] {
            mode.unavailable(time);
            time += delay;
            assert!(mode.prefer_dxgi(Borderless, time));
        }
        mode.unavailable(time);
        assert!(!mode.prefer_dxgi(Borderless, time + 60_000));
        assert!(!mode.prefer_dxgi(Desktop, time + 61_000));
        assert!(mode.prefer_dxgi(Borderless, time + 62_000));
    }

    #[test]
    fn pointer_only_stall_requires_activity_and_cannot_loop_over_a_static_menu() {
        let mut mode = DesktopMode::default();
        mode.arm(100);
        assert!(!mode.stalled(2_099, || Some(0)));
        assert!(!mode.stalled(2_100, || None));
        assert!(!mode.stalled(3_000, || Some(2_500)));
        assert!(mode.stalled(3_100, || Some(50)));
        mode.arm(3_200);
        assert!(!mode.stalled(6_000, || Some(0)));
        mode.arm(18_000);
        assert!(!mode.stalled(18_100, || Some(0)));
        assert!(mode.stalled(20_000, || Some(0)));
    }
}
