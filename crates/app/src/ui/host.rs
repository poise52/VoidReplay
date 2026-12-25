//! Resident recorder. This process never constructs an egui context, player or GPU
//! renderer. Only the tray, hotkeys and native notification use the Win32 pump.
use super::{
    Scan, TEST_DATA, bind, config_path, data_dir, default_output_dir, files, fs, log, past_instant,
    report_failure, save_settings, transport::Link, win,
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Child, Command},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use void_core::{
    Budget, CaptureCommand, ProcessId, Settings, Source, WindowHandle, locale::Language,
};
use void_engine::{Session, Status, Update};
use void_platform_win::desktop::FullscreenOrigin;
use void_platform_win::{DesktopGuard, SingleInstanceGuard};
use void_storage::StorageError;

const EXPOSED: &str = "Windows не скрывает окна VOID от записи экрана. Остановите запись монитора, чтобы открыть панель.";

mod check;
mod resume;
mod updates;

#[cfg(test)]
mod tests {
    use super::{Mode, Renderer};

    #[test]
    fn software_renderer_is_tried_once_per_failed_start() {
        let mut renderer = Renderer::default();
        assert!(renderer.retry());
        assert_eq!(renderer, Renderer::Software);
        assert!(!renderer.retry());
        assert_eq!(renderer, Renderer::Hardware);
        assert!(renderer.retry());
    }

    #[test]
    fn toggle_uses_confirmed_mode_unless_an_open_is_pending() {
        let mut mode = Mode { requested: Some(true), ..Mode::default() };
        mode.report(0, true, false);
        assert!(mode.overlay());
        mode.report(0, false, true);
        assert!(mode.overlay());
        mode.report(0, false, false);
        assert!(!mode.overlay());
        mode.report(0, false, true);
        assert!(mode.overlay());
        mode.show_id = 1;
        mode.requested = Some(false);
        mode.report(0, false, true);
        assert!(!mode.overlay());
        mode.report(1, false, false);
        assert!(!mode.overlay());
    }

    #[test]
    fn repeated_fullscreen_hotkeys_coalesce_until_the_viewport_can_return_focus() {
        let mut mode = Mode { requested: Some(true), ..Mode::default() };
        assert!(!mode.defer_toggle(false));
        assert!(mode.defer_toggle(true));
        assert!(mode.dismiss_on_show);
        // A report from the still hidden root is not a ready overlay.
        mode.report(0, true, false);
        assert!(!mode.take_dismissal(0));
        assert!(mode.defer_toggle(true));
        assert!(!mode.dismiss_on_show);
        assert!(mode.defer_toggle(true));
        mode.report(0, false, true);
        assert!(!mode.take_dismissal(1));
        assert!(mode.take_dismissal(0));
        assert!(!mode.take_dismissal(0));
        assert!(!mode.defer_toggle(true));
    }

    #[test]
    fn hidden_root_is_not_the_final_monitor_exclusion_list() {
        let mut mode = Mode { requested: Some(true), ..Mode::default() };
        assert!(!mode.windows_ready());
        mode.report(0, true, false);
        assert!(!mode.windows_ready());
        mode.report(0, false, true);
        assert!(mode.windows_ready());
        mode.report(0, false, false);
        assert!(mode.windows_ready());
        mode.show_id = 1;
        mode.requested = Some(true);
        mode.report(0, false, true);
        assert!(!mode.windows_ready());
        mode.report(1, false, true);
        assert!(mode.windows_ready());
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Request {
    PrepareFullscreen {
        show_id: u64,
        viewport: usize,
    },
    Settings(u64, Box<Settings>, bool),
    Editing(bool),
    Capture(CaptureCommand, i64),
    Update(void_core::updates::Action),
    Windows {
        generation: u64,
        handles: Vec<usize>,
        overlay: usize,
        show_id: u64,
        opening: bool,
        protected: bool,
    },
    Protected(u64),
    Message(String),
    Trim(PathBuf, f64, f64),
    Share(PathBuf, f64, f64, void_core::export::Edit),
    Recover,
    Checked(bool, bool, String),
    Failed(String),
    Closing,
    Quit,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub settings: Settings,
    pub update: void_core::updates::View,
    pub live: Option<Settings>,
    pub status: Status,
    pub exporting: bool,
    pub rev: u64,
    pub generation: u64,
    pub epoch: u64,
    pub share: bool,
    pub library: u64,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Event {
    FullscreenPrepared {
        show_id: u64,
        viewport: usize,
        ready: bool,
    },
    Hello {
        overlay: bool,
        origin: Option<FullscreenOrigin>,
        reserved: bool,
        state: Box<Snapshot>,
        test: Option<PathBuf>,
    },
    State(Box<Snapshot>),
    Show(bool, u64, Option<FullscreenOrigin>),
    CheckSwitch(bool),
    Protect(u64),
    Hide,
    CheckClip,
    CheckMode,
    CheckLastEdit,
}

/// During start-up, the hidden root reports its capture-exclusion handle
/// before the overlay exists. A stale report cannot complete a newer Show.
#[derive(Default)]
struct Mode {
    actual: bool,
    requested: Option<bool>,
    show_id: u64,
    dismiss_on_show: bool,
}

impl Mode {
    // A second keypress may arrive before wgpu is ready and before DXGI
    // yields the foreground. Keep the activation grant until we can actually
    // return the game. A third keypress cancels the deferred close.
    fn defer_toggle(&mut self, reserved: bool) -> bool {
        if reserved && self.requested == Some(true) && !self.actual {
            self.dismiss_on_show = !self.dismiss_on_show;
            return true;
        }
        false
    }

    fn take_dismissal(&mut self, show_id: u64) -> bool {
        self.show_id == show_id && self.actual && std::mem::take(&mut self.dismiss_on_show)
    }

    fn report(&mut self, show_id: u64, opening: bool, overlay: bool) {
        self.actual = overlay;
        if self.show_id == show_id {
            self.requested = opening.then_some(true);
        }
    }

    fn overlay(&self) -> bool {
        self.requested.unwrap_or(self.actual)
    }

    const fn windows_ready(&self) -> bool {
        !matches!(self.requested, Some(true))
    }
}

struct Frontend {
    process: Child,
    origin: Option<FullscreenOrigin>,
    reserved: bool,
    pipe: Link<Event, Request>,
    windows: Vec<WindowHandle>,
    generation: u64,
    rev: u64,
    mode: Mode,
    closing: Option<Instant>,
    sent: Instant,
    ready: bool,
    started: Instant,
    failure: Option<String>,
}
impl Frontend {
    fn send(&self, event: Event) -> Result<()> {
        let control = matches!(event, Event::Hide | Event::Protect(_));
        self.pipe.tx.post(event, control, |prev, next| {
            matches!((prev, next), (Event::State(_), Event::State(_)))
        })
    }
    fn close(&mut self) {
        if self.closing.is_none() {
            self.closing = Some(Instant::now());
            if let Err(e) = self.send(Event::Hide) {
                log(&format!("Не удалось закрыть панель штатно · {e}"));
            } else if self.origin.is_some() && self.mode.actual {
                win::desktop::dismiss_fullscreen(self.process.id());
            }
        }
    }
    /// The first reason wins. A panel that has already worked did not fail to start.
    fn fail(&mut self, reason: &str) {
        if !self.ready && self.failure.is_none() {
            self.failure = Some(reason.to_owned());
        }
    }
}
impl Drop for Frontend {
    fn drop(&mut self) {
        if !matches!(self.process.try_wait(), Ok(Some(_))) {
            // Only our disposable renderer can be forced closed. It owns no
            // capture/export work and never writes the user's profile.
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

/// A broken driver can stop the panel from opening. Try the software renderer
/// once, then tell the user and start over from the graphics card.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Renderer {
    #[default]
    Hardware,
    Software,
}

impl Renderer {
    const fn retry(&mut self) -> bool {
        *self = match self {
            Self::Hardware => Self::Software,
            Self::Software => Self::Hardware,
        };
        matches!(self, Self::Software)
    }
}

struct Pending {
    cmd: CaptureCommand,
    at: i64,
    since: Instant,
}

// Editing, capture protection, export, diagnostics and shutdown are
// independent concurrent states, not alternatives in one state machine.
#[expect(clippy::struct_excessive_bools)]
struct Host {
    settings: Settings,
    updates: updates::Manager,
    record_change: Option<Instant>,
    skip_running_game: bool,
    live: Option<Settings>,
    selected: WindowHandle,
    session: Option<Session>,
    status: Status,
    budget: Budget,
    tx: Option<Sender<Result<String, StorageError>>>,
    results: Receiver<Result<String, StorageError>>,
    ui: Option<Frontend>,
    reopen: Option<bool>,
    editing: bool,
    quitting: bool,
    pending: Option<Pending>,
    replay: resume::Replay,
    revoking: Option<win::video::OverlayRevocation>,
    epoch: u64,
    filter: i32,
    sharing: bool,
    exporting: bool,
    message: String,
    library: u64,
    dirty: bool,
    save_at: Option<Instant>,
    scan: Instant,
    windows: Option<Scan<(), Vec<Source>>>,
    auto_seen: u32,
    auto_path: String,
    checked: Option<(bool, bool)>,
    report: Option<JoinHandle<()>>,
    renderer: Renderer,
    /// Windows refused to hide the last panel from capture.
    exposed: bool,
    diagnostic: bool,
    desktop: DesktopGuard,
}

impl Host {
    fn new(desktop: DesktopGuard, diagnostic: bool) -> Self {
        let mut settings = if diagnostic {
            Settings::with_default_dir(data_dir().join("media").to_string_lossy().into_owned())
        } else {
            fs::read(config_path())
                .ok()
                .and_then(|s| {
                    Settings::from_profile(&s)
                        .map(|(prefs, _)| prefs)
                        .map_err(|err| log(&format!("Профиль не прочитан · {err}")))
                        .ok()
                })
                .unwrap_or_else(|| Settings::with_default_dir(default_output_dir()))
        };
        if settings.dir.is_empty() {
            settings.dir = default_output_dir();
        }
        if settings.source != Settings::AUTO_GAME {
            settings.source.clear();
        }
        settings.chat = 0;
        let replay = resume::Replay::load(&mut settings);
        if settings.source == Settings::AUTO_GAME {
            settings.auto = false;
            settings.auto_exe.clear();
        }
        let auto_path = settings
            .other
            .remove("approvedAppPath")
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let (tx, results) = bounded(128);
        Self {
            settings,
            updates: updates::Manager::new(diagnostic),
            record_change: None,
            skip_running_game: false,
            live: None,
            selected: WindowHandle(0),
            session: None,
            status: Status::default(),
            budget: Budget::default(),
            tx: Some(tx),
            results,
            ui: None,
            reopen: None,
            editing: false,
            quitting: false,
            pending: None,
            replay,
            revoking: None,
            epoch: 0,
            filter: 0,
            sharing: false,
            exporting: false,
            message: String::new(),
            library: 0,
            dirty: true,
            save_at: None,
            scan: past_instant(3),
            windows: None,
            auto_seen: 0,
            auto_path,
            checked: None,
            report: None,
            renderer: Renderer::default(),
            exposed: false,
            diagnostic,
            desktop,
        }
    }
    fn snapshot(&self) -> Box<Snapshot> {
        let mut status = self.status.clone();
        if self.replay.waiting && !status.active {
            status.replay = true;
            status.waiting = true;
        }
        Box::new(Snapshot {
            settings: self.settings.clone(),
            update: self.updates.view.clone(),
            live: self.live.clone(),
            status,
            exporting: self.exporting,
            rev: self.ui.as_ref().map_or(0, |v| v.rev),
            generation: self.ui.as_ref().map_or(0, |v| v.generation),
            epoch: self.epoch,
            share: self.sharing,
            library: self.library,
            message: self.message.clone(),
        })
    }
    fn say(&mut self, text: impl Into<String>) {
        let text = text.into();
        let target = self
            .live
            .as_ref()
            .map_or((WindowHandle(0), false), |s| (self.selected, s.source.starts_with("m:")));
        win::notice_target(target.0, target.1);
        if self.settings.notifications && win::show_notice(&text) {
            self.message.clear();
        } else {
            self.message = text;
        }
        self.dirty = true;
    }
    /// The dialog runs on its own thread, so capture and the tray keep working.
    fn report(&mut self, reason: String) {
        if self.diagnostic || self.report.as_ref().is_some_and(|open| !open.is_finished()) {
            return;
        }
        let language = Language::from_code(&self.settings.language);
        self.report = std::thread::Builder::new()
            .name("void-report".into())
            .spawn(move || report_failure(language, "Панель VOID не открылась.", &reason))
            .ok();
    }
    fn persist(&mut self) -> Result<()> {
        if !self.diagnostic {
            let mut cfg = self.settings.clone();
            self.replay.store(&mut cfg);
            cfg.other.insert("approvedAppPath".into(), serde_json::json!(&self.auto_path));
            if let Err(e) = save_settings(&cfg) {
                self.save_at = Some(Instant::now() + Duration::from_secs(3));
                return Err(e);
            }
        }
        self.save_at = None;
        Ok(())
    }
    fn keys(&self, settings: &Settings, test: bool) -> Result<()> {
        if self.diagnostic {
            return Ok(());
        }
        let mut cfg = settings.clone();
        if let Some(live) = &self.live {
            cfg.source.clone_from(&live.source);
        }
        bind(&cfg, self.selected, self.editing, test)
    }
    fn refresh_target(&mut self) {
        if self.live.is_none() {
            self.selected = win::sources()
                .iter()
                .find(|x| x.id == self.settings.source)
                .map_or(WindowHandle(0), Source::window_handle);
        }
        let _ = self.keys(&self.settings, false);
    }
    fn change(&mut self, mut cfg: Settings, folder: bool) -> Result<()> {
        if folder {
            ensure!(
                std::path::Path::new(&cfg.dir).is_absolute()
                    && std::path::Path::new(&cfg.dir).is_dir(),
                "Папка недоступна"
            );
        } else {
            cfg.dir.clone_from(&self.settings.dir);
        }
        cfg.other.remove("approvedAppPath");
        let source_changed = cfg.source != self.settings.source;
        ensure!(
            !source_changed || self.live.is_none(),
            "Чтобы сменить источник, сначала выключите повтор и запись."
        );
        ensure!(
            !source_changed || self.pending.is_none(),
            "Дождитесь начала захвата перед сменой источника"
        );
        let keys_changed = cfg.keys != self.settings.keys;
        let mut path = self.auto_path.clone();
        let mut seen = self.auto_seen;
        if source_changed || cfg.source == Settings::AUTO_GAME {
            cfg.auto = false;
            if self.settings.source.starts_with("m:")
                && cfg.source.starts_with("w:")
                && cfg.audio == "system"
            {
                cfg.audio = "game".into();
            }
        }
        if keys_changed {
            self.editing = false;
            self.keys(&cfg, true)?;
        }
        if cfg.auto && !self.settings.auto {
            let src = win::sources()
                .into_iter()
                .find(|s| s.id == cfg.source && !s.monitor && !s.path.is_empty())
                .context("Для автозаписи нужно выбрать окно игры с доступным путём")?;
            path = src.path;
            seen = src.pid;
            cfg.auto_exe = src.exe;
        } else if !cfg.auto {
            path.clear();
            seen = 0;
            cfg.auto_exe.clear();
        }
        let rebind = source_changed || cfg.global != self.settings.global || keys_changed;
        let share_changed = cfg.share_overlay != self.settings.share_overlay;
        let notice_changed = cfg.notifications != self.settings.notifications;
        let prev = std::mem::replace(&mut self.settings, cfg);
        let old_path = std::mem::replace(&mut self.auto_path, path);
        let previous_replay =
            if source_changed { Some(std::mem::take(&mut self.replay)) } else { None };
        if source_changed {
            self.selected = win::sources()
                .iter()
                .find(|s| s.id == self.settings.source)
                .map_or(WindowHandle(0), Source::window_handle);
        }
        let result = (|| -> Result<()> {
            if rebind {
                self.keys(&self.settings, false)?;
            }
            if folder
                || rebind
                || self.settings.auto != prev.auto
                || self.settings.language != prev.language
            {
                self.persist()?;
            } else {
                self.save_at = Some(Instant::now() + Duration::from_millis(220));
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.settings = prev;
            self.auto_path = old_path;
            if let Some(previous) = previous_replay {
                self.replay = previous;
            }
            self.refresh_target();
            return Err(e);
        }
        self.auto_seen = seen;
        if let (Some(session), Some(live)) = (&self.session, &self.live) {
            session.set_mic_muted(!self.settings.live_mic_enabled(live));
        }
        if notice_changed {
            if self.settings.notifications {
                self.say("Уведомления включены");
            } else {
                win::hide_notice();
            }
        }
        if share_changed {
            self.invalidate_filter();
        }
        Ok(())
    }
    fn invalidate_filter(&mut self) {
        self.status.overlay_filter = 0;
        self.filter = 0;
        let _ = win::request_overlay_filter(&[]);
        self.sharing = false;
        let _ = win::desktop::share_notice(false);
        self.dirty = true;
    }
    fn finish_revocation(&mut self) {
        if let Some(request) = self.revoking.take() {
            if win::desktop::share_notice(false) {
                request.confirm();
            } else {
                // Fail closed. The reader times out unless all windows are protected.
                self.revoking = Some(request);
                log("Не удалось подтвердить защиту уведомлений при смене захвата");
            }
        }
    }

    fn poll_revocation(&mut self) {
        if self.revoking.as_ref().is_some_and(|request| !request.pending()) {
            self.revoking = None;
        }
        if self.session.is_none() || self.revoking.is_some() {
            return;
        }
        let Some(request) = win::video::take_overlay_revocation() else { return };
        // Invalidate both the WGC generation and the UI epoch. A delayed
        // positive snapshot from either queue must not re-enable sharing.
        self.epoch = self.epoch.wrapping_add(1);
        self.invalidate_filter();
        self.revoking = Some(request);
        if let Some(ui) = &self.ui {
            // A closing renderer is acknowledged by released() after it exits.
            if ui.closing.is_none()
                && let Err(error) = ui.send(Event::Protect(self.epoch))
            {
                log(&format!("Не удалось запросить защиту окон VOID · {error}"));
            }
        } else {
            self.finish_revocation();
        }
    }
    fn sync_filter(&mut self) {
        let monitor = self.live.as_ref().is_some_and(|s| s.source.starts_with("m:"));
        let wanted =
            self.settings.share_overlay && self.pending.is_none() && self.revoking.is_none();
        // A new group requires DwmFlush and confirmation on a later WGC
        // frame. Do not synchronously flush the toast alone, then the hidden
        // root, while the same hotkey is still opening the real viewport.
        // During this interval all new handles keep their capture exclusion.
        if monitor
            && wanted
            && self.filter == 0
            && self
                .ui
                .as_ref()
                .is_none_or(|ui| ui.ready && ui.closing.is_none() && ui.mode.windows_ready())
        {
            let mut group = win::desktop::capture_windows();
            if let Some(ui) = &self.ui {
                group.extend_from_slice(&ui.windows);
            }
            self.filter = win::request_overlay_filter(&group);
            if self.filter == 0 {
                self.filter = -1;
            }
        }
        let allow =
            wanted && (!monitor || (self.filter > 0 && self.status.overlay_filter == self.filter));
        if allow != self.sharing {
            self.sharing = allow && win::desktop::share_notice(true);
            if !self.sharing {
                let _ = win::desktop::share_notice(false);
            }
            self.dirty = true;
        }
    }
    fn records_monitor(&self) -> bool {
        let source = match &self.live {
            Some(live) => &live.source,
            None if self.pending.is_some() => &self.settings.source,
            None => return false,
        };
        source.starts_with("m:")
    }
    fn open(&mut self, overlay: bool) -> Result<()> {
        if self.quitting {
            return Ok(());
        }
        ensure!(!self.exposed || !self.records_monitor(), "{EXPOSED}");
        // A renderer can take a few frames to start. Keep the identity of the
        // game at the hotkey, so an intervening Alt+Tab cancels this request.
        let origin =
            if overlay && !self.diagnostic { win::desktop::fullscreen_origin() } else { None };
        if let Some(ui) = &mut self.ui {
            if ui.closing.is_some() {
                self.reopen = Some(overlay);
                return Ok(());
            }
            if !self.diagnostic
                && (!overlay || origin.is_some())
                && !win::desktop::allow_foreground(ui.process.id())
                && origin.is_some()
            {
                log("Оверлей · Windows не разрешила передачу фокуса");
                return Ok(());
            }
            let id = ui.mode.show_id.wrapping_add(1);
            ui.send(Event::Show(overlay, id, origin))?;
            ui.origin = origin;
            ui.reserved = false;
            ui.mode.show_id = id;
            ui.mode.requested = Some(overlay);
            ui.mode.dismiss_on_show = false;
            return Ok(());
        }
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg("--frontend").stderr(std::process::Stdio::null());
        if self.renderer == Renderer::Software {
            cmd.arg("--software");
        }
        let (process, pipe) = Link::spawn(&mut cmd)?;
        let pid = process.id();
        win::video::set_ui_process(pid);
        self.invalidate_filter();
        // A background request without a user gesture may have no activation
        // grant. Do not start a fullscreen handoff that we cannot unwind.
        let permitted =
            self.diagnostic || (overlay && origin.is_none()) || win::desktop::allow_foreground(pid);
        if !permitted && origin.is_some() {
            log("Оверлей · Windows не разрешила передачу фокуса");
        }
        let reserved =
            permitted && origin.is_some_and(|game| win::video::reserve_fullscreen(pid, game));
        self.ui = Some(Frontend {
            process,
            origin: origin.filter(|_| permitted),
            reserved,
            pipe,
            windows: Vec::new(),
            generation: 0,
            rev: 0,
            mode: Mode { requested: Some(overlay), ..Mode::default() },
            closing: None,
            sent: Instant::now(),
            ready: false,
            started: Instant::now(),
            failure: None,
        });
        log(&format!("UI start pid={pid} overlay={overlay}"));
        let state = self.snapshot();
        if let Some(ui) = &self.ui {
            ui.send(Event::Hello {
                overlay,
                origin,
                reserved,
                state,
                test: self.diagnostic.then(data_dir),
            })?;
        }
        Ok(())
    }
    fn hide(&mut self) {
        if let Some(ui) = self.ui.as_mut() {
            ui.close();
        }
    }
    fn released(&mut self) {
        let Some(mut old) = self.ui.take() else {
            return;
        };
        let pid = old.process.id();
        let exit = old.process.try_wait().ok().flatten();
        let graceful = old.closing.is_some() && exit.is_some_and(|code| code.success());
        let failure = old.failure.take();
        let overlay = old.mode.overlay();
        drop(old);
        win::video::finish_fullscreen();
        win::video::set_ui_process(0);
        win::desktop::set_ui_overlay(WindowHandle(0));
        self.invalidate_filter();
        if exit.is_some() || !win::alive(ProcessId(pid)) {
            self.finish_revocation();
        }
        self.editing = false;
        let _ = self.keys(&self.settings, false);
        if self.save_at.is_some()
            && let Err(e) = self.persist()
        {
            self.say(e.to_string());
        }
        log(&format!(
            "UI exit pid={pid} closed={graceful} code={exit:?} capture={}",
            self.status.active
        ));
        if !self.quitting {
            if let Some(reason) = failure {
                log(&format!("Панель не открылась · {:?} · {reason}", self.renderer));
                if self.renderer.retry() {
                    self.reopen.get_or_insert(overlay);
                } else {
                    self.report(reason);
                }
            } else if !graceful {
                self.say("Интерфейс закрылся. Откройте его снова через трей.");
            }
        }
        if self.pending.is_some()
            && !self.quitting
            && let Err(e) = self.start_pending()
        {
            self.say(e.to_string());
        }
        if let Some(overlay) = self.reopen.take()
            && let Err(e) = self.open(overlay)
        {
            self.say(e.to_string());
        }
    }
    fn action(&mut self, index: i32, ts: i64) -> Result<()> {
        match index {
            4 if self.reopen == Some(true) => self.reopen = None,
            4 if self.ui.as_ref().is_some_and(|ui| ui.mode.overlay() && ui.closing.is_none()) => {
                if let Some(ui) = self.ui.as_mut() {
                    if ui.origin.is_some() {
                        let _ = win::desktop::allow_foreground(ui.process.id());
                    }
                    if !ui.mode.defer_toggle(ui.reserved) {
                        ui.close();
                    }
                }
            }
            4 | 16 => self.open(true)?,
            6 => self.open(false)?,
            9 => {
                if self.ui.is_some() {
                    self.reopen = Some(false);
                    self.hide();
                } else {
                    self.open(false)?;
                }
            }
            7 => self.quitting = true,
            10..=14 => {
                let key = usize::try_from(index - 10)
                    .ok()
                    .and_then(|i| self.settings.keys.get(i))
                    .map_or("", String::as_str);
                self.say(format!("Сочетание {key} занято. Измените его в разделе «Клавиши»"));
            }
            _ => {
                if let Ok(i) = usize::try_from(index)
                    && let Some(Some(void_ui::UiCommand::Capture(cap))) =
                        super::TRAY_COMMANDS.get(i)
                {
                    self.capture(*cap, ts)?;
                }
            }
        }
        Ok(())
    }
    fn allow_capture(&self, cmd: CaptureCommand) -> Result<()> {
        let config = self.live.as_ref().unwrap_or(&self.settings);
        ensure!(
            cmd != CaptureCommand::Record || self.status.recording || !config.potato,
            "В режиме «Только клипы» запись видео отключена"
        );
        Ok(())
    }

    fn save_replay(&mut self) {
        self.dirty = true;
        if let Err(error) = self.persist() {
            self.say(format!("Настройка повтора не сохранена · {error}"));
        } else if self.replay.missing_key() {
            self.say("Источник не удалось запомнить. При следующем запуске выберите его вручную.");
        }
    }

    fn cancel_wait(&mut self) {
        if self.replay.waiting {
            self.replay = resume::Replay::default();
            self.save_replay();
        }
    }

    fn capture(&mut self, cmd: CaptureCommand, at: i64) -> Result<()> {
        ensure!(!self.quitting, "VOID завершает работу");
        if cmd == CaptureCommand::Record {
            ensure!(!self.updates.installing(), "Дождитесь завершения установки обновления");
            self.record_change = Some(Instant::now());
        }
        self.allow_capture(cmd)?;
        if cmd == CaptureCommand::Clip && self.session.is_none() {
            if self.replay.waiting || self.pending.is_some() {
                anyhow::bail!("Клип не сохранён · ожидание кадров от источника");
            }
            anyhow::bail!("Клип не сохранён · повтор выключен");
        }
        if self.replay.waiting && matches!(cmd, CaptureCommand::Replay | CaptureCommand::Stop) {
            self.pending = None;
            self.cancel_wait();
            self.say("Ожидание источника повтора отменено");
            return Ok(());
        }
        // A second hotkey while the renderer is still securing its windows
        // cancels the pending start. Late protection acks cannot resurrect it.
        if self.pending.as_ref().is_some_and(|p| cmd == p.cmd || cmd == CaptureCommand::Stop) {
            self.pending = None;
            self.say("Запуск захвата отменён");
            return Ok(());
        }
        if let Some(session) = &self.session {
            ensure!(session.send(cmd, at), "Не удалось отправить команду захвата");
            if cmd == CaptureCommand::Replay {
                self.replay.toggle();
                self.save_replay();
            } else if cmd == CaptureCommand::Stop {
                self.replay = resume::Replay::default();
                self.save_replay();
            }
            return Ok(());
        }
        ensure!(
            matches!(cmd, CaptureCommand::Replay | CaptureCommand::Record),
            "Сначала включите запись или повтор"
        );
        self.start_capture(cmd, at)
    }

    fn start_capture(&mut self, cmd: CaptureCommand, at: i64) -> Result<()> {
        ensure!(self.pending.is_none(), "Захват уже запускается");
        if self.settings.source.starts_with("m:") && self.ui.is_some() {
            // The producer must see the renderer's explicit exclusion acknowledgement
            // before a monitor frame can enter the encoder, even on tray hotkeys.
            self.epoch = self.epoch.wrapping_add(1);
            self.invalidate_filter();
            ensure!(win::desktop::share_notice(false), "Не удалось исключить уведомления");
            if let Some(ui) = &self.ui {
                ui.send(Event::Protect(self.epoch))?;
            }
            self.pending = Some(Pending { cmd, at, since: Instant::now() });
            return Ok(());
        }
        self.begin(cmd, at)
    }
    fn start_pending(&mut self) -> Result<()> {
        if let Some(pending) = self.pending.take()
            && let Err(error) = self.begin(pending.cmd, pending.at)
        {
            self.cancel_wait();
            return Err(error);
        }
        Ok(())
    }
    fn begin(&mut self, cmd: CaptureCommand, _at: i64) -> Result<()> {
        self.allow_capture(cmd)?;
        ensure!(
            !self.replay.waiting || cmd == CaptureCommand::Replay,
            "Для записи видео дождитесь запуска повтора или отмените ожидание."
        );
        let mut profile = self.settings.effective_capture();
        let sources = win::sources();
        let automatic = self.settings.source == Settings::AUTO_GAME;
        if automatic {
            let found = if self.replay.waiting {
                self.replay.find_profiled(&sources, &self.settings.game_profiles)
            } else {
                win::game::detect_with_profiles(&sources, &self.settings.game_profiles)
            };
            let Some(game) = found else {
                ensure!(
                    cmd == CaptureCommand::Replay,
                    "Не найдена игра для записи. Выберите окно вручную."
                );
                if !self.replay.waiting {
                    self.replay.arm_game();
                    self.save_replay();
                    self.say("Повтор включится, когда появится окно игры");
                }
                return Ok(());
            };
            ensure!(!game.monitor, "Автоопределение доступно только для игр");
            profile.source.clone_from(&game.id);
            if profile.chat == game.pid {
                profile.chat = 0;
            }
        } else if self.replay.waiting {
            // Repeat the identity check after any asynchronous UI protection
            // handshake. The OS may already have reused the transient handle.
            ensure!(
                cmd == CaptureCommand::Replay
                    && self
                        .replay
                        .find_profiled(&sources, &self.settings.game_profiles)
                        .is_some_and(|s| s.id == self.settings.source),
                "Источник повтора изменился. Выберите его заново."
            );
        }
        let target = sources
            .iter()
            .find(|x| x.id == profile.source)
            .context("Выберите доступное окно игры")?
            .clone();
        profile.apply_game_video(&target);
        profile.validate(&target, |pid| sources.iter().any(|x| x.pid == pid))?;
        fs::create_dir_all(&self.settings.dir).context("Не удалось открыть папку записей")?;
        if target.monitor {
            self.invalidate_filter();
            ensure!(win::desktop::share_notice(false), "Не удалось защитить уведомления");
        }
        self.selected = target.window_handle();
        self.live = Some(profile.clone());
        let _ = self.keys(&self.settings, false);
        self.status = Status {
            active: true,
            replay: cmd == CaptureCommand::Replay,
            recording: cmd == CaptureCommand::Record,
            ..Status::default()
        };
        self.replay.begin(&target, cmd, automatic);
        self.session = Some(Session::start(
            win::WindowsCapture,
            profile,
            target,
            cmd,
            self.tx.clone().context("Канал экспорта закрыт")?,
            self.budget.clone(),
        ));
        if cmd == CaptureCommand::Replay {
            self.save_replay();
        }
        self.dirty = true;
        Ok(())
    }
    fn poll_engine(&mut self) {
        while let Some(session) = &self.session {
            let item = match session.rx.try_recv() {
                Ok(item) => item,
                Err(TryRecvError::Disconnected) => Update::Done,
                Err(TryRecvError::Empty) => break,
            };
            match item {
                Update::State(status) => {
                    if status.video_frames >= 600 {
                        self.replay.confirmed_stream();
                    }
                    self.status = status;
                }
                Update::Info(line) => self.say(line),
                Update::Log(line) => log(&line),
                Update::Done => {
                    self.session = None;
                    self.revoking = None;
                    self.replay.session_ended(self.live.as_ref());
                    self.live = None;
                    self.status = Status::default();
                    self.invalidate_filter();
                    self.refresh_target();
                    self.dirty = true;
                    self.library = self.library.wrapping_add(1);
                }
            }
        }
        while let Ok(result) = self.results.try_recv() {
            let line = match result {
                Ok(line) => {
                    if line == "Восстановление завершено" {
                        self.exporting = false;
                    }
                    line
                }
                Err(e) => format!("Ошибка сохранения · {e}"),
            };
            log(&line);
            self.say(line);
            self.library = self.library.wrapping_add(1);
        }
        let mode = i32::from(self.status.replay || self.replay.waiting)
            + 2 * i32::from(self.status.recording)
            + 4 * i32::from(self.status.paused);
        win::set_tray_mode(mode, &self.settings.language);
        let current = self.live.as_ref().unwrap_or(&self.settings);
        let dot = if !self.settings.indicator || self.diagnostic || mode == 0 {
            0
        } else {
            let state = if self.status.paused {
                4
            } else if self.replay.waiting || self.status.waiting || self.status.encoder.is_none() {
                3
            } else if self.status.recording {
                2
            } else {
                1
            };
            state
                | (u8::from(self.status.mic_lost || !self.settings.live_mic_enabled(current)) << 3)
        };
        win::desktop::set_indicator(
            dot,
            self.settings.indicator_corner,
            self.settings.indicator_opacity,
            if self.live.is_some() { self.selected } else { WindowHandle(0) },
            current.source.starts_with("m:"),
        );
        if self.save_at.is_some_and(|at| Instant::now() >= at)
            && let Err(e) = self.persist()
        {
            self.say(format!("Настройки не сохранены · {e}"));
        }
        if self.pending.as_ref().is_some_and(|p| p.since.elapsed() > Duration::from_secs(5)) {
            self.pending = None;
            self.cancel_wait();
            self.say("Не удалось подтвердить защиту окон VOID. Захват не начат.");
        }
    }
    fn restore_replay(&mut self, sources: &[Source], auto_video: bool) {
        let Some(found) = self.replay.find_profiled(sources, &self.settings.game_profiles) else {
            return;
        };
        if self.settings.source != Settings::AUTO_GAME {
            self.settings.source.clone_from(&found.id);
        }
        self.selected = found.window_handle();
        self.dirty = true;
        if let Err(error) = self.start_capture(CaptureCommand::Replay, win::now()) {
            self.cancel_wait();
            self.say(format!("Не удалось возобновить повтор · {error}"));
        } else if auto_video
            && !found.monitor
            && found.path.eq_ignore_ascii_case(&self.auto_path)
            && self.session.is_some()
        {
            // This separate opt-in applies only to the same approved game.
            self.auto_seen = found.pid;
            if let Err(error) = self.capture(CaptureCommand::Record, win::now()) {
                self.say(error.to_string());
            }
        }
    }

    fn auto_record(&mut self) {
        let auto_video = !self.settings.potato && self.settings.auto && !self.auto_path.is_empty();
        if (!self.replay.waiting && !auto_video)
            || self.session.is_some()
            || self.pending.is_some()
            || self.quitting
            || self.updates.installing()
            || self.diagnostic
        {
            self.windows = None;
            return;
        }
        let input = self.windows.get_or_insert_with(|| Scan::new(|()| win::sources()));
        if self.scan.elapsed() > Duration::from_secs(2) {
            self.scan = Instant::now();
            input.request(());
        }
        if let Some(list) = input.result() {
            // An update restores the replay only. Preserve the separate opt-in
            // for a future launch of the game without starting a video now.
            let skip = std::mem::take(&mut self.skip_running_game);
            if skip && auto_video {
                self.auto_seen = list
                    .iter()
                    .find(|s| !s.monitor && s.path.eq_ignore_ascii_case(&self.auto_path))
                    .map_or(0, |s| s.pid);
            }
            if self.replay.waiting {
                self.restore_replay(&list, auto_video && !skip);
                return;
            }
            let mut matching =
                list.iter().filter(|s| !s.monitor && s.path.eq_ignore_ascii_case(&self.auto_path));
            if let Some(found) = matching.next() {
                if found.pid != self.auto_seen {
                    self.auto_seen = found.pid;
                    if matching.next().is_some() {
                        self.say("У игры несколько окон. Выберите нужное и начните запись вручную");
                    } else {
                        self.settings.source.clone_from(&found.id);
                        self.selected = found.window_handle();
                        self.dirty = true;
                        if let Err(e) = self.capture(CaptureCommand::Record, win::now()) {
                            self.say(e.to_string());
                        }
                    }
                }
            } else if self.auto_seen != 0 && !win::alive(ProcessId(self.auto_seen)) {
                self.auto_seen = 0;
            }
        }
    }
    fn prepare_fullscreen(&self, show_id: u64, viewport: usize) -> Result<()> {
        if let Some(ui) = &self.ui
            && ui.mode.show_id == show_id
            && ui.closing.is_none()
        {
            let ready = ui.origin.is_some_and(|game| {
                win::video::guard_fullscreen(
                    WindowHandle(viewport),
                    ui.process.id(),
                    game,
                    ui.reserved,
                )
            });
            ui.send(Event::FullscreenPrepared { show_id, viewport, ready })?;
        }
        Ok(())
    }
    fn update_command(&mut self, action: void_core::updates::Action) -> Result<()> {
        ensure!(!self.diagnostic && !self.quitting, "Обновления недоступны в этом режиме");
        if matches!(action, void_core::updates::Action::Install) {
            self.check_restart()?;
            self.persist()?;
        }
        self.updates.command(action)
    }
    fn windows_changed(
        &mut self,
        generation: u64,
        handles: Vec<usize>,
        overlay: usize,
        show_id: u64,
        opening: bool,
    ) {
        if self.exposed && self.records_monitor() {
            self.say(EXPOSED);
            self.hide();
        }
        if let Some(ui) = &mut self.ui {
            ui.generation = generation;
            ui.windows = handles.into_iter().map(WindowHandle).collect();
            ui.ready = true;
            ui.mode.report(show_id, opening, overlay != 0);
            if show_id == ui.mode.show_id && !opening && overlay == 0 {
                win::video::finish_fullscreen();
            }
            win::desktop::set_ui_overlay(WindowHandle(overlay));
            if ui.mode.take_dismissal(show_id) {
                ui.close();
            }
        }
        self.invalidate_filter();
    }
    fn request(&mut self, msg: Request) -> Result<()> {
        self.dirty = true;
        match msg {
            Request::Update(action) => self.update_command(action)?,
            Request::PrepareFullscreen { show_id, viewport } => {
                self.prepare_fullscreen(show_id, viewport)?;
            }
            Request::Settings(rev, settings, folder) => {
                if let Some(ui) = &mut self.ui {
                    ui.rev = rev;
                }
                self.change(*settings, folder)?;
            }
            Request::Editing(editing) => {
                self.editing = editing;
                self.keys(&self.settings, false)?;
            }
            Request::Capture(cmd, ts) => self.capture(cmd, ts)?,
            Request::Protected(epoch) if epoch == self.epoch => {
                if self.revoking.is_some() {
                    self.finish_revocation();
                } else {
                    self.start_pending()?;
                }
            }
            Request::Protected(_) => {}
            Request::Windows { generation, handles, overlay, show_id, opening, protected } => {
                ensure!(
                    handles.len() <= 20
                        && !handles.contains(&0)
                        && (overlay == 0 || handles.contains(&overlay)),
                    "Неверный список окон VOID"
                );
                self.exposed = !protected;
                self.windows_changed(generation, handles, overlay, show_id, opening);
            }
            Request::Message(text) => self.say(text),
            Request::Share(path, start, end, edit) => {
                let tx = self.tx.clone().context("Канал экспорта закрыт")?;
                files::Share { start, end, edit }.spawn(
                    PathBuf::from(&self.settings.dir),
                    path,
                    tx,
                )?;
                self.say("Сохраняю фрагмент в MP4");
            }
            Request::Trim(path, start, end) => {
                let root = PathBuf::from(&self.settings.dir);
                files::check_clip_path(&root, &path)?;
                let tx = self.tx.clone().context("Канал экспорта закрыт")?;
                std::thread::Builder::new().name("void-export".into()).spawn(move || {
                    let _ = tx.send(files::remux_in_library(&root, &path, Some((start, end))));
                })?;
                self.say("Сохраняю копию");
            }
            Request::Recover => {
                ensure!(
                    self.session.is_none() && !self.exporting,
                    "Остановите запись и дождитесь завершения экспорта"
                );
                let dir = self.settings.dir.clone();
                let tx = self.tx.clone().context("Канал экспорта закрыт")?;
                std::thread::Builder::new().name("void-recover".into()).spawn(move || {
                    let root = std::path::Path::new(&dir);
                    for path in files::gallery(root).1 {
                        let _ = tx.send(files::remux_in_library(root, &path, None));
                    }
                    let _ = tx.send(Ok("Восстановление завершено".to_owned()));
                })?;
                self.exporting = true;
            }
            Request::Checked(overlay, hidden, language) => {
                if self.diagnostic {
                    ensure!(language == self.settings.language, "UI language differs from host");
                    self.checked = Some((overlay, hidden));
                }
            }
            Request::Failed(reason) => {
                if let Some(ui) = &mut self.ui {
                    ui.fail(&reason);
                }
            }
            Request::Closing => {
                if let Some(ui) = &mut self.ui {
                    ui.closing.get_or_insert_with(Instant::now);
                    // Windows have already been withdrawn. Do not wait for
                    // DX12 teardown and child process exit to drain the queue.
                    win::video::finish_fullscreen();
                }
            }
            Request::Quit => {
                self.quitting = true;
            }
        }
        Ok(())
    }
    fn poll_ui(&mut self) {
        let mut eof = false;
        for _ in 0..128 {
            let Some(ui) = self.ui.as_ref() else {
                return;
            };
            match ui.pipe.rx.try_recv() {
                Ok(request) => {
                    if let Err(err) = self.request(request) {
                        log(&format!("VOID · {err}"));
                        self.say(err.to_string());
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    eof = true;
                    break;
                }
            }
        }
        let Some(ui) = &mut self.ui else {
            return;
        };
        let exited = matches!(ui.process.try_wait(), Ok(Some(_)));
        if !ui.ready && ui.started.elapsed() > Duration::from_secs(12) && ui.closing.is_none() {
            ui.fail("Панель не ответила за 12 секунд.");
            ui.close();
        }
        if eof && ui.closing.is_none() {
            ui.fail("Процесс панели завершился раньше времени.");
        }
        if (exited && eof) || ui.closing.is_some_and(|at| at.elapsed() > Duration::from_secs(3)) {
            self.released();
        } else if eof && ui.closing.is_none() {
            ui.close();
        }
    }
    fn publish(&mut self) {
        let Some(ui) = &self.ui else {
            return;
        };
        if ui.closing.is_some() || !ui.ready || ui.pipe.tx.len() > 2 {
            return;
        }
        if (self.dirty || (self.status.active && ui.sent.elapsed() >= Duration::from_millis(115)))
            && ui.send(Event::State(self.snapshot())).is_ok()
        {
            self.dirty = false;
            if let Some(ui) = &mut self.ui {
                ui.sent = Instant::now();
            }
        }
    }
    fn check_restart(&self) -> Result<()> {
        ensure!(
            !self.status.recording
                && !self.status.paused
                && self.pending.is_none()
                && !self.exporting
                && self.record_change.is_none_or(|at| at.elapsed() > Duration::from_secs(2)),
            "Завершите запись и дождитесь сохранения файлов перед обновлением."
        );
        Ok(())
    }
    fn poll_updates(&mut self) {
        if self.diagnostic || self.quitting {
            return;
        }
        let had_badge = self.updates.view.badge();
        self.dirty |=
            self.updates.poll(self.settings.check_updates, self.status.recording || self.exporting);
        if !had_badge && self.updates.view.badge() && self.ui.is_none() {
            self.say(format!(
                "Доступна версия VOID {} · Откройте «Обновления»",
                self.updates.view.version
            ));
        }
        if self.updates.ready.is_some() {
            if let Err(err) = self.check_restart().and_then(|()| self.persist()) {
                self.updates.fail(&err);
            } else {
                self.quitting = true;
            }
        }
    }
    fn tick(&mut self) {
        self.poll_ui();
        self.poll_engine();
        self.poll_updates();
        if self.quitting {
            return;
        }
        self.auto_record();
        while let Some((index, at)) = win::poll_action() {
            if let Err(e) = self.action(index, at) {
                log(&e.to_string());
                self.say(e.to_string());
            }
        }
        self.poll_revocation();
        self.sync_filter();
        self.publish();
    }
    fn shutdown(&mut self) {
        self.quitting = true;
        self.reopen = None;
        self.pending = None;
        self.hide();
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.ui.is_some() && Instant::now() < deadline {
            let _ = win::desktop::pump_background(20);
            self.poll_ui();
        }
        self.released();
        if self.save_at.is_some()
            && let Err(err) = self.persist()
        {
            log(&err.to_string());
        }
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.tx = None;
        while let Some(res) = if self.updates.ready.is_some() {
            // Wait for the last export sender to drop before replacing the FFmpeg files.
            self.results.recv().ok()
        } else {
            self.results.recv_timeout(Duration::from_secs(60)).ok()
        } {
            match res {
                Ok(text) => log(&text),
                Err(e) => log(&format!("Ошибка экспорта · {e}")),
            }
        }
    }
}

pub(super) fn profile_language() -> Language {
    fs::read(config_path())
        .ok()
        .and_then(|bytes| Settings::from_profile(&bytes).ok())
        .map_or_else(Language::default, |(cfg, _)| Language::from_code(&cfg.language))
}

fn log_system() {
    log(&format!(
        "VOID {} · фоновый процесс pid={}",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    ));
    let build = win::system::windows_build();
    log(&format!(
        "Windows, сборка {build} · рамка захвата отключается: {} · стекло: {}",
        build.borderless_capture(),
        build.system_backdrop()
    ));
    let cards = win::system::graphics_cards();
    if cards.is_empty() {
        log("Видеокарта не найдена, доступна только программная отрисовка");
    }
    for card in cards {
        log(&format!("Видеокарта · {card}"));
    }
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let kind = args.get(1).map(String::as_str);
    let diagnostic = kind == Some("--check-host");
    let tray = kind == Some("--tray");
    let overlay = kind == Some("--overlay");
    let instance = if diagnostic {
        let path = PathBuf::from(args.get(2).context("Укажите папку теста")?)
            .canonicalize()?
            .join(".void-host-test");
        fs::create_dir(&path)?;
        let _ = TEST_DATA.set(path);
        None
    } else {
        let guard = if tray {
            SingleInstanceGuard::acquire_silent()
        } else {
            SingleInstanceGuard::acquire(overlay, profile_language)
        };
        if guard.is_none() {
            return Ok(());
        }
        guard
    };
    log_system();
    let build = win::system::windows_build();
    ensure!(
        build.supported(),
        "Нужна Windows 10 версии 2004 или новее. Обновите систему. Сейчас установлена сборка {build}"
    );
    #[cfg(windows)]
    let _runtime = win::video::recorder_runtime()?;
    let desktop = DesktopGuard::background(diagnostic)?;
    let mut host = Host::new(desktop, diagnostic);
    win::set_tray_mode(0, &host.settings.language);
    host.skip_running_game = tray && args.get(2).is_some_and(|s| s == "--after-update");
    if let Err(err) = host.keys(&host.settings, false) {
        host.say(err.to_string());
    }
    let result = (|| -> Result<()> {
        if diagnostic {
            return check::run(&mut host, args);
        }
        #[cfg(windows)]
        if matches!(kind, None | Some("--tray" | "--overlay")) {
            match win::autostart::upgrade_portable() {
                Ok(true) => log("Автозапуск VOID перенесён на новую портативную версию"),
                Ok(false) => {}
                Err(err) => log(&format!("Не удалось обновить ярлык автозапуска · {err}")),
            }
        }
        if !tray || !host.desktop.ensure_tray() {
            host.open(overlay)?;
        }
        if host.skip_running_game {
            let message = updates::startup_message();
            log(&message);
            host.say(message);
        }
        while !host.quitting {
            host.tick();
            let timeout = if host.ui.is_some() {
                20
            } else if host.session.is_some() {
                65
            } else {
                500
            };
            if !host.quitting && !win::desktop::pump_background(timeout) {
                break;
            }
        }
        Ok(())
    })();
    host.shutdown();
    log("VOID · фоновый процесс завершён");
    if let Some(restart) = host.updates.ready.take() {
        drop(host);
        drop(instance);
        restart.finish()?;
    }
    result
}
