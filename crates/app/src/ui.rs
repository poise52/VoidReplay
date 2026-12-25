//! Disposable eframe renderer. Normal captures, hotkeys, notifications and
//! exports live in host. Local capture is only used by the standalone diagnostics.
use std::{
    cell::RefCell,
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use egui::{ViewportCommand, WindowLevel};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use void_core::{
    Budget, CaptureCommand, ClipInfo, MicDevice, Settings, Source, WindowHandle, validate_keys,
};
use void_engine::{Session, Status, Update};
use void_platform_win::{self as win, DesktopGuard};
use void_storage::{self as files, StorageError};
use void_ui::{UiCommand, UiState, VoidUi};

use crate::{TEST_DATA, data_dir, default_output_dir, log, report_failure};
mod diagnostic;
mod host;
mod remote;
mod report;
mod transport;
use host::Request;
use remote::Client;
mod management;
mod player;
mod player_check;
mod thumbnails;
fn overlay_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("void-floating-tools")
}
#[derive(Default)]
struct OverlayView {
    ui: VoidUi,
    snapshot: UiState,
    active: bool,
    window: WindowHandle,
    regions: Vec<[i32; 5]>,
    panes: Vec<[i32; 5]>,
    reflow: bool,
    changes: u32,
    mask_failures: u8,
    commands: OverlayCommands,
}

// Local to the renderer. Closing must survive a saturated command queue,
// including after eframe has acknowledged Alt+F4 with CancelClose.
#[derive(Default)]
struct OverlayCommands {
    items: VecDeque<(UiCommand, void_ui::Tab)>,
    hide: bool,
    overflow: bool,
}

impl OverlayCommands {
    fn push(&mut self, command: UiCommand, tab: void_ui::Tab) {
        if matches!(command, UiCommand::HideToTray) {
            self.hide = true;
        } else if !self.hide {
            if matches!(command, UiCommand::UpdateSettings(_))
                && matches!(self.items.back(), Some((UiCommand::UpdateSettings(_), _)))
            {
                self.items.pop_back();
            }
            if self.items.len() < 64 {
                self.items.push_back((command, tab));
            } else {
                self.overflow = true;
            }
        }
    }
}

fn update_mask(
    ctx: &egui::Context,
    shared: &Mutex<OverlayView>,
    hwnd: WindowHandle,
    regions: Vec<[i32; 5]>,
    panes: Vec<[i32; 5]>,
) {
    // SetWindowRgn can synchronously send messages. Do not hold the
    // renderer or egui memory locks while USER32 is running.
    let ok = win::desktop::set_overlay_regions(hwnd, &regions, &panes);
    let Ok(mut view) = shared.lock() else { return };
    if !view.active || view.window != hwnd {
        return;
    }
    if ok {
        view.regions = regions;
        view.panes = panes;
        view.mask_failures = 0;
        view.changes = view.changes.saturating_add(1);
    } else {
        view.mask_failures = view.mask_failures.saturating_add(1);
        if view.mask_failures < 3 {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            log("Не удалось установить границы виджетов оверлея после трёх попыток");
            view.commands.hide = true;
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

const TRAY_COMMANDS: [Option<UiCommand>; 10] = [
    Some(UiCommand::Capture(CaptureCommand::Clip)),
    Some(UiCommand::Capture(CaptureCommand::Record)),
    Some(UiCommand::Capture(CaptureCommand::Pause)),
    Some(UiCommand::Capture(CaptureCommand::Mark)),
    None,
    None,
    None,
    Some(UiCommand::Quit),
    Some(UiCommand::Capture(CaptureCommand::Replay)),
    None,
];

static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();

fn wake() {
    if let Some(ctx) = EGUI_CTX.get() {
        ctx.request_repaint();
    }
}

fn past_instant(secs: u64) -> Instant {
    let now = Instant::now();
    now.checked_sub(Duration::from_secs(secs)).unwrap_or(now)
}

fn config_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn save_settings(settings: &Settings) -> Result<()> {
    fs::create_dir_all(data_dir())?;
    let tmp = config_path().with_extension("new");
    fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    if let Err(err) = fs::rename(&tmp, config_path()) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn capture_globally(settings: &Settings) -> bool {
    settings.source.starts_with("m:") || (settings.global && !settings.source.is_empty())
}

fn bind(settings: &Settings, game: WindowHandle, editing: bool, test: bool) -> Result<()> {
    let keys = validate_keys(&settings.keys)?;
    let fail_mask = win::bind_hotkeys(&keys, game, capture_globally(settings), editing, test);
    if fail_mask != 0 {
        let idx = usize::try_from(fail_mask.trailing_zeros().min(4)).unwrap_or(0);
        let label = settings.keys.get(idx).map_or("", String::as_str);
        anyhow::bail!("Не получается зарегистрировать {label}. Выберите другую клавишу");
    }
    Ok(())
}

struct Scan<I, O> {
    input: Sender<I>,
    output: Receiver<O>,
    busy: bool,
    next: Option<I>,
}

impl<I: Send + 'static, O: Send + 'static> Scan<I, O> {
    fn new(read: impl Fn(I) -> O + Send + 'static) -> Self {
        let (input, rx) = bounded(1);
        let (tx, output) = bounded(1);
        std::thread::spawn(move || {
            for arg in rx {
                if tx.send(read(arg)).is_err() {
                    break;
                }
            }
        });
        Self { input, output, busy: false, next: None }
    }

    fn request(&mut self, arg: I) {
        if self.busy {
            self.next = Some(arg);
        } else {
            self.busy = self.input.try_send(arg).is_ok();
        }
    }

    fn result(&mut self) -> Option<O> {
        let out = self.output.try_recv().ok()?;
        self.busy = false;
        if let Some(arg) = self.next.take() {
            self.request(arg);
        }
        Some(out)
    }
}

struct Catalog {
    dir: String,
    clips: Vec<ClipInfo>,
    partials: Vec<PathBuf>,
}

#[allow(clippy::struct_excessive_bools)]
struct VoidApp {
    ui: VoidUi,
    encoders: Vec<void_core::Encoder>,
    settings: Settings,
    live: Option<Settings>,
    sources: Vec<Source>,
    mics: Vec<MicDevice>,
    mic_check: Option<win::audio::MicCheck>,
    clips: Arc<Vec<ClipInfo>>,
    thumbs: Arc<Mutex<thumbnails::Thumbnails>>,
    filter_windows: Vec<WindowHandle>,
    border_permission: Option<Receiver<bool>>,
    autostart: bool,
    update: void_core::updates::View,
    partials: Vec<PathBuf>,
    session: Option<Session>,
    status: Status,
    message: String,
    editing: bool,
    tx: Option<Sender<Result<String, StorageError>>>,
    results: Receiver<Result<String, StorageError>>,
    budget: Budget,
    exporting: bool,
    panel: WindowHandle,
    overlay_window: WindowHandle,
    overlay_view: Arc<Mutex<OverlayView>>,
    monitor_session: bool,
    filter_request: i32,
    sharing_active: bool,
    pending_activation: bool,
    pending_open: Option<Instant>,
    #[cfg(windows)]
    warmup: Option<win::desktop::FullscreenStartup>,
    pending_hide: bool,
    notification_target: (WindowHandle, bool),
    diagnostic: Option<diagnostic::Check>,
    player_check: Option<player_check::Check>,
    overlay: bool,
    visible: bool,
    quitting: bool,
    windows: Scan<(), Vec<Source>>,
    inputs: Scan<(), Vec<MicDevice>>,
    library: Scan<String, Catalog>,
    shelf: management::Shelf,
    disk: Scan<String, (String, Option<u64>)>,
    player: Arc<Mutex<player::Hub>>,
    render_state: Option<Arc<eframe::egui_wgpu::RenderState>>,
    free: Option<u64>,
    last_free: Instant,
    remote: Option<Client>,
    desktop_guard: Option<DesktopGuard>,
}

impl VoidApp {
    fn new(
        bootstrap: Option<Bootstrap>,
        desktop_guard: Option<DesktopGuard>,
        panel: WindowHandle,
        start: Option<bool>,
    ) -> Self {
        let diagnostic =
            (bootstrap.is_none() && TEST_DATA.get().is_some()).then(diagnostic::Check::new);
        let (remote, state) =
            bootstrap.map_or((None, None), |(client, state, _)| (Some(client), Some(state)));
        let settings = state.as_ref().map_or_else(
            || {
                let mut cfg = Settings::with_default_dir(
                    data_dir().join("clips").to_string_lossy().into_owned(),
                );
                if diagnostic.is_some()
                    && let Ok(code) = std::env::var("VOID_TEST_LANGUAGE")
                    && void_core::locale::Language::OPTIONS.iter().any(|&(id, _)| id == code)
                {
                    cfg.language = code;
                }
                cfg
            },
            |snap| snap.settings.clone(),
        );
        let (tx, results) = bounded(128);
        let mut app = Self {
            ui: VoidUi::new(),
            encoders: win::video::available_encoders(),
            settings,
            live: None,
            sources: Vec::new(),
            mics: Vec::new(),
            mic_check: None,
            clips: Arc::default(),
            thumbs: Arc::default(),
            filter_windows: Vec::new(),
            border_permission: None,
            autostart: TEST_DATA.get().is_none() && win::autostart::get().unwrap_or(false),
            update: void_core::updates::View::default(),
            partials: Vec::new(),
            session: None,
            status: Status::default(),
            message: String::new(),
            editing: false,
            tx: Some(tx),
            results,
            budget: Budget::default(),
            exporting: false,
            panel,
            overlay_window: WindowHandle(0),
            overlay_view: Arc::default(),
            monitor_session: false,
            filter_request: 0,
            sharing_active: false,
            pending_activation: false,
            pending_open: start.map(|_| Instant::now()),
            #[cfg(windows)]
            warmup: None,
            pending_hide: false,
            notification_target: (WindowHandle(0), false),
            diagnostic,
            player_check: None,
            overlay: false,
            visible: start.is_none(),
            quitting: false,
            windows: Scan::new(|()| win::sources()),
            inputs: Scan::new(|()| win::audio::mics()),
            library: Scan::new(|dir: String| {
                let (clips, partials) = files::gallery(Path::new(&dir));
                Catalog { dir, clips, partials }
            }),
            shelf: management::Shelf::load(),
            disk: Scan::new(|dir: String| {
                let free = win::free_space(Path::new(&dir));
                (dir, free)
            }),
            player: Arc::default(),
            render_state: None,
            free: None,
            last_free: Instant::now(),
            remote,
            desktop_guard,
        };
        if let Some(state) = state {
            win::desktop::protect_new_glass(true);
            app.load_snapshot(*state);
            // A fullscreen hotkey already carries the exact game HWND. Never
            // block its first paint on enumerating unrelated desktop windows.
            // Other launches still need the saved target to pick a monitor.
            if app.remote.as_ref().is_none_or(|c| c.origin.is_none())
                && (!app.settings.source.is_empty() || app.live.is_some())
            {
                app.sources = win::sources();
            }
            app.refresh();
        }
        win::set_hide_from_capture(true);
        if let Err(e) = app.sync_sharing() {
            log(&e.to_string());
        }
        if let Err(err) = app.shortcuts(false) {
            app.say(err.to_string());
        }
        app
    }

    fn control(&self, ctx: &egui::Context, cmd: void_ui::PlayerCommand) {
        if let Ok(mut hub) = self.player.lock() {
            hub.command(ctx, cmd, self.overlay);
        }
    }
    fn playback(&self) -> Option<void_ui::Playback> {
        self.player.lock().ok()?.playback.clone()
    }
    fn say(&mut self, text: impl Into<String>) {
        let line = text.into();
        if let Some(client) = &self.remote {
            if client.send(Request::Message(line.clone())).is_err() {
                self.message = line;
            }
            return;
        }
        win::notice_target(self.notification_target.0, self.notification_target.1);
        if self.settings.notifications && win::show_notice(&line) {
            self.message.clear();
        } else {
            self.message = line;
        }
    }

    fn refresh(&mut self) {
        if TEST_DATA.get().is_some() {
            return;
        }
        self.windows.request(());
        self.inputs.request(());
        self.gallery();
    }

    fn gallery(&mut self) {
        self.library.request(self.settings.dir.clone());
        self.last_free = Instant::now();
        self.disk.request(self.settings.dir.clone());
    }

    fn game_handle(&self) -> WindowHandle {
        let id = &self.live.as_ref().unwrap_or(&self.settings).source;
        self.sources
            .iter()
            .find(|s| !s.monitor && s.id == *id)
            .map_or(WindowHandle(0), Source::window_handle)
    }

    fn shortcuts(&self, test: bool) -> Result<()> {
        let mut config = self.settings.clone();
        if let Some(live) = &self.live {
            config.source.clone_from(&live.source);
        }
        bind(&config, self.game_handle(), self.editing, test)
    }

    fn export_tx(&self) -> Result<Sender<Result<String, StorageError>>> {
        self.tx.clone().context("Канал экспорта закрыт")
    }

    fn start_capture(&mut self, cmd: CaptureCommand, timestamp_us: i64) -> Result<()> {
        self.cancel_mic_check();
        if let Some(client) = &self.remote {
            return client.send(Request::Capture(cmd, timestamp_us));
        }
        ensure!(TEST_DATA.get().is_some(), "Нет связи с фоновым процессом");
        if let Some(session) = self.session.as_ref() {
            ensure!(session.send(cmd, timestamp_us), "Не удалось отправить команду захвата");
            return Ok(());
        }
        ensure!(
            matches!(cmd, CaptureCommand::Record | CaptureCommand::Replay),
            "Сначала включите запись или повтор"
        );
        let target = win::sources()
            .into_iter()
            .find(|x| x.id == self.settings.source)
            .context("Выберите доступное окно игры")?;
        let capture = self.settings.effective_capture();
        capture.validate(&target, |pid| win::sources().iter().any(|x| x.pid == pid))?;
        fs::create_dir_all(&self.settings.dir).context("Не удалось открыть папку записей")?;
        let out_tx = self.export_tx()?;
        if target.monitor {
            self.apply_sharing(false)?;
            win::desktop::protect_new_glass(true);
        }
        self.monitor_session = target.monitor;
        self.reset_filter();
        self.notification_target = (target.window_handle(), target.monitor);
        self.live = Some(capture.clone());
        // Refresh the selected HWND even if the source scan finished on a different tick.
        if !self.sources.iter().any(|s| s.id == target.id) {
            self.sources.push(target.clone());
        }
        if let Err(err) = self.shortcuts(false) {
            self.say(err.to_string());
        }
        self.status.active = true;
        self.status.replay = matches!(cmd, CaptureCommand::Replay);
        self.status.recording = matches!(cmd, CaptureCommand::Record);
        self.session = Some(Session::start(
            win::WindowsCapture,
            capture,
            target,
            cmd,
            out_tx,
            self.budget.clone(),
        ));
        Ok(())
    }

    fn change_settings(&mut self, cfg: Settings) -> Result<()> {
        if self.mic_check.as_ref().is_some_and(|check| !check.matches(&cfg)) {
            self.cancel_mic_check();
        }
        if self.remote.is_some() {
            return self.update_remote(cfg, false);
        }
        self.settings = cfg;
        self.sync_sharing()
    }
    fn reset_filter(&mut self) {
        self.status.overlay_filter = 0;
        self.filter_windows.clear();
        if self.remote.is_none() {
            self.filter_request = win::request_overlay_filter(&[]);
        }
    }
    fn apply_sharing(&mut self, allow: bool) -> Result<()> {
        self.sharing_active = false;
        let protected = allow || win::desktop::share_glass(false);
        let panel = win::overlay_affinity(self.panel, allow);
        let overlay = if self.overlay && self.overlay_window.0 != 0 {
            win::overlay_affinity(self.overlay_window, allow)
        } else {
            0
        };
        let toast = win::desktop::share_notice(allow);
        let base_ok = panel == 0 && overlay == 0 && toast && protected;
        if !base_ok || (allow && !win::desktop::share_glass(true)) {
            if allow {
                let _ = self.apply_sharing(false);
            }
            anyhow::bail!(
                "Не удалось настроить показ окон VOID · панель {panel}, оверлей {overlay}, уведомления {toast}, проверьте защиту подложек"
            );
        }
        self.sharing_active = allow;
        Ok(())
    }
    fn sync_sharing(&mut self) -> Result<()> {
        let mut group = win::desktop::capture_windows();
        group.push(self.panel);
        if self.overlay && self.overlay_window.0 != 0 {
            group.push(self.overlay_window);
        }
        if self.remote.is_some() {
            return self.sync_remote(group);
        }
        let changed = self.filter_windows != group;
        if self.monitor_session
            && self.settings.share_overlay
            && (changed || self.filter_request == 0)
        {
            // Exclusions replace the entire list. Protect all windows while WGC
            // switches the session, including toasts and newly added backdrops.
            self.apply_sharing(false)?;
            self.status.overlay_filter = 0;
            self.filter_request = win::request_overlay_filter(&group);
        }
        self.filter_windows = group;
        let allow = self.settings.share_overlay
            && (!self.monitor_session
                || (self.filter_request > 0 && self.status.overlay_filter == self.filter_request));
        if changed || allow != self.sharing_active {
            self.apply_sharing(allow)?;
        }
        Ok(())
    }
    fn sync_overlay(&mut self, ctx: &egui::Context) {
        if !self.overlay {
            return;
        }
        let Some(hwnd) = win::find_overlay() else {
            return;
        };
        if hwnd != self.overlay_window {
            self.set_visible(ctx, false, false);
            self.say("Окно оверлея изменилось. Откройте его ещё раз.");
            return;
        }
        let activated = self.pending_activation;
        if activated {
            self.pending_activation = false;
            if !win::desktop::clear_overlay_background(hwnd) {
                self.set_visible(ctx, false, false);
                self.say("Не удалось подготовить прозрачный фон оверлея.");
                return;
            }
            if !win::desktop::passive_overlay(hwnd) {
                win::activate_panel();
            }
        }
        let reflow = win::desktop::refresh_overlay_display(hwnd);
        if reflow && TEST_DATA.get().is_none() {
            // Monitor titles include the dimensions at the time of enumeration.
            self.windows.request(());
        }
        let snap = self.snapshot(true);
        if let Ok(mut view) = self.overlay_view.lock() {
            // A first paint may have run with the native viewport still hidden.
            if activated || reflow {
                view.regions.clear();
                view.panes.clear();
                view.mask_failures = 0;
            }
            view.reflow |= reflow;
            view.active = true;
            view.snapshot = snap;
        }
        ctx.request_repaint_of(overlay_id());
    }
    fn prepare_overlay(&mut self, ctx: &egui::Context) -> bool {
        let origin = self.remote.as_ref().and_then(|c| c.origin);
        if self.remote.is_some()
            && TEST_DATA.get().is_none()
            && origin != win::desktop::fullscreen_origin()
        {
            log("Оверлей · во время запуска сменилось активное окно или режим экрана");
        } else if let Some(hwnd) = win::find_overlay_hidden() {
            let ready = self.remote.as_mut().map_or(Some(true), |c| c.prepare_fullscreen(hwnd));
            if ready.is_none()
                && self.pending_open.get_or_insert_with(Instant::now).elapsed()
                    < Duration::from_secs(3)
            {
                ctx.request_repaint_after(Duration::from_millis(20));
                return false;
            }
            if ready != Some(true) {
                log("Оверлей · не удалось подготовить переход в полноэкранной игре");
            } else if win::overlay_affinity(hwnd, false) != 0 {
                self.say("Windows не смогла защитить оверлей от записи.");
            } else {
                win::set_root(hwnd);
                let target = self.live.as_ref().unwrap_or(&self.settings);
                let (id, monitor) = self
                    .sources
                    .iter()
                    .find(|s| s.id == target.source)
                    .map_or((WindowHandle(0), false), |s| (s.window_handle(), s.monitor));
                // The overlay follows the invoking game. The recording source
                // remains the one explicitly chosen by the user.
                let (id, monitor) =
                    origin.map_or((id, monitor), |(game, _, _)| (WindowHandle(game), false));
                if win::position_overlay(hwnd, id, monitor)
                    && win::desktop::set_overlay_regions(hwnd, &[], &[])
                    && origin.is_none_or(|game| win::desktop::begin_fullscreen(hwnd, game))
                {
                    if origin.is_some() {
                        log("Оверлей · полноэкранная игра, запущена системная композиция");
                    }
                    self.overlay_window = hwnd;
                    return true;
                }
                win::set_root(self.panel);
                self.say("Не удалось подготовить окно оверлея на выбранном мониторе.");
            }
        } else {
            if self.pending_open.is_none() {
                self.filter_windows.clear();
            }
            let since = self.pending_open.get_or_insert_with(Instant::now);
            if since.elapsed() < Duration::from_secs(5) {
                // A cold start may otherwise get only App::logic callbacks.
                ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
                ctx.request_repaint_after(Duration::from_millis(45));
                return false;
            }
            self.say("Windows не создала окно оверлея. Попробуйте снова.");
        }
        self.finish_open();
        if !self.visible && self.remote.is_some() {
            self.end_renderer(ctx);
        }
        false
    }

    fn finish_open(&mut self) {
        self.pending_open = None;
        self.filter_windows.clear();
        // The renderer can stay alive if a tray request for the main panel
        // overtakes its first paint. Do not leave a topmost game view behind.
        #[cfg(windows)]
        drop(self.warmup.take());
    }

    fn close_overlay(&mut self, ctx: &egui::Context, return_to_app: bool) {
        if let Some(client) = self.remote.as_mut() {
            client.origin = None;
        }
        let _ = win::overlay_affinity(self.overlay_window, false);
        // Withdraw hit regions before any other app receives focus.
        let _ = win::desktop::set_overlay_regions(self.overlay_window, &[], &[]);
        ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::CursorVisible(true));
        ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Visible(false));
        if let Ok(mut view) = self.overlay_view.lock() {
            view.active = false;
            view.snapshot = UiState::default();
            view.ui.reset_transient();
        }
        if return_to_app {
            win::restore_focus();
        }
        win::set_root(self.panel);
        self.overlay = false;
        self.reset_filter();
    }

    fn set_visible(&mut self, ctx: &egui::Context, visible: bool, overlay: bool) {
        self.pending_hide =
            !visible && self.overlay && win::desktop::pending_handoff(self.overlay_window);
        if self.pending_hide {
            ctx.request_repaint_after(Duration::from_millis(20));
            return;
        }
        self.cancel_mic_check();
        if visible && overlay {
            if self.overlay {
                if !win::desktop::passive_overlay(self.overlay_window) {
                    ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Focus);
                }
                return;
            }
            if !self.prepare_overlay(ctx) {
                return;
            }
        }
        let initial_overlay = !self.visible && self.pending_open.is_some() && self.remote.is_some();
        if self.pending_open.is_some() {
            self.finish_open();
        }
        if self.editing {
            if let Some(client) = &self.remote {
                let _ = client.send(Request::Editing(false));
            }
            self.editing = false;
            let _ = self.shortcuts(false);
        }
        if let Ok(mut hub) = self.player.lock() {
            hub.close();
        }
        self.ui.set_player_fullscreen(ctx, false, false);
        self.shelf.close();
        self.ui.reset_transient();
        if self.overlay {
            self.close_overlay(ctx, !visible);
        }
        self.pending_activation = false;
        if visible && overlay {
            let hwnd = self.overlay_window;
            if self.remote.is_some() {
                win::desktop::block_panel_show(true);
            }
            self.overlay = true;
            self.visible = true;
            self.pending_activation = true;
            self.message.clear();
            if let Ok(mut view) = self.overlay_view.lock() {
                view.active = true;
                view.snapshot = self.snapshot(true);
                view.ui = VoidUi::new();
                view.window = hwnd;
                view.regions.clear();
                view.panes.clear();
                view.reflow = false;
                view.commands = OverlayCommands::default();
                view.mask_failures = 0;
                view.changes = 0;
            }
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            // with_active(false) keeps winit's ShowWindow on SW_SHOWNOACTIVATE.
            ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Visible(true));
            if !win::desktop::passive_overlay(hwnd) {
                ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Focus);
            }
            ctx.request_repaint_of(overlay_id());
            ctx.request_repaint();
            // new() already started these workers for a cold overlay. An
            // actual display change separately refreshes the monitor names.
            if !initial_overlay {
                self.refresh();
            }
        } else if visible {
            if self.remote.is_some() {
                win::desktop::block_panel_show(false);
            }
            self.visible = true;
            self.message.clear();
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint();
            self.pending_activation = true;
            self.refresh();
        } else {
            if let Ok(mut thumbs) = self.thumbs.lock() {
                thumbs.clear();
            }
            if self.remote.is_some() {
                self.end_renderer(ctx);
                return;
            }
            let fallback = TEST_DATA.get().is_none()
                && !self.desktop_guard.as_ref().is_some_and(DesktopGuard::ensure_tray);
            self.visible = fallback;
            ctx.send_viewport_cmd(ViewportCommand::Visible(fallback));
            if fallback {
                self.message =
                    "Не удалось показать значок в трее. VOID свёрнут на панель задач.".into();
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        }
    }

    fn choose_root(&mut self, dir: &Path) -> Result<()> {
        ensure!(dir.is_absolute() && dir.is_dir(), "Папка недоступна");
        let text = dir.to_str().context("Windows не смогла прочитать путь")?;
        if self.settings.dir == text {
            return Ok(());
        }
        let mut cfg = self.settings.clone();
        text.clone_into(&mut cfg.dir);
        if self.remote.is_some() {
            self.update_remote(cfg, true)?;
        } else {
            self.settings = cfg;
        }
        self.clips = Arc::default();
        self.partials.clear();
        self.free = None;
        self.ui.search.clear();
        if let Ok(mut view) = self.overlay_view.lock() {
            view.ui.search.clear();
        }
        if let Ok(mut thumbs) = self.thumbs.lock() {
            thumbs.clear();
        }
        self.gallery();
        if self.status.active {
            self.say("Новая папка применяется со следующего сеанса");
        }
        Ok(())
    }
    fn open_in_shell(&mut self, ctx: &egui::Context, clip: Option<(&Path, bool)>) -> Result<()> {
        let root = Path::new(&self.settings.dir);
        let mut command = Command::new("explorer.exe");
        if let Some((path, select)) = clip {
            files::check_clip_path(root, path)?;
            if select {
                command.arg("/select,");
            }
            command.arg(path);
        } else {
            fs::create_dir_all(root)?;
            command.arg(root);
        }
        let _ = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        if self.overlay {
            self.set_visible(ctx, false, false);
        }
        Ok(())
    }

    fn recover_local(&mut self) -> Result<()> {
        ensure!(!self.status.active, "Для восстановления остановите захват");
        ensure!(!self.exporting, "Восстановление уже запущено");
        let list = self.partials.clone();
        let root = PathBuf::from(&self.settings.dir);
        let tx = self.export_tx()?;
        self.exporting = true;
        std::thread::spawn(move || {
            for path in list {
                let _ = tx.send(files::remux_in_library(&root, &path, None));
            }
            let _ = tx.send(Ok("Восстановление завершено".to_owned()));
        });
        Ok(())
    }

    // True when the host handles the whole command. Editing and quitting affect both processes.
    fn handled_by_host(&self, cmd: &UiCommand) -> Result<bool> {
        let Some(client) = &self.remote else { return Ok(false) };
        let request = match cmd {
            UiCommand::TestNotice => Request::Message("Уведомления включены".into()),
            UiCommand::Update(action) => Request::Update(action.clone()),
            UiCommand::ShareClip { path, start, end, edit } => {
                Request::Share(path.clone(), *start, *end, *edit)
            }
            UiCommand::TrimClip { path, start, end } => Request::Trim(path.clone(), *start, *end),
            UiCommand::RecoverPartials => Request::Recover,
            UiCommand::SetEditingHotkeys(editing) => Request::Editing(*editing),
            UiCommand::Quit => Request::Quit,
            _ => return Ok(false),
        };
        client.send(request)?;
        Ok(!matches!(cmd, UiCommand::SetEditingHotkeys(_) | UiCommand::Quit))
    }

    fn copy_file(&mut self, path: &Path) -> Result<()> {
        files::check_clip_path(Path::new(&self.settings.dir), path)?;
        let owner = if self.overlay { self.overlay_window } else { self.panel };
        win::clipboard::copy_file(owner, path)?;
        self.say("Файл скопирован · вставьте его клавишами Ctrl+V");
        Ok(())
    }

    fn share_clip(&mut self, path: PathBuf, options: files::Share) -> Result<()> {
        options.spawn(PathBuf::from(&self.settings.dir), path, self.export_tx()?)?;
        self.say("Сохраняю фрагмент в MP4");
        Ok(())
    }

    fn trim_clip(&mut self, path: PathBuf, start: f64, end: f64) -> Result<()> {
        let tx = self.export_tx()?;
        let root = PathBuf::from(&self.settings.dir);
        files::check_clip_path(&root, &path)?;
        std::thread::spawn(move || {
            let _ = tx.send(files::remux_in_library(&root, &path, Some((start, end))));
        });
        self.say("Сохраняю копию");
        Ok(())
    }

    fn test_microphone(&mut self, start: bool) -> Result<()> {
        self.cancel_mic_check();
        if start {
            ensure!(self.mic_check.is_none(), "Предыдущая проверка ещё завершается");
            ensure!(
                !self.status.active && !self.status.replay && TEST_DATA.get().is_none(),
                "Для проверки микрофона выключите запись и повтор"
            );
            self.mic_check = Some(win::audio::MicCheck::start(&self.settings)?);
        }
        Ok(())
    }

    fn handle_command(&mut self, ctx: &egui::Context, cmd: UiCommand, ts: i64) -> Result<()> {
        if self.handled_by_host(&cmd)? {
            return Ok(());
        }
        match cmd {
            UiCommand::SaveReport(content) => {
                let path = report::save(&data_dir().join("Reports"), &content)?;
                Command::new("explorer.exe").arg("/select,").arg(path).spawn()?;
                if self.overlay {
                    self.set_visible(ctx, false, false);
                }
            }
            UiCommand::TestMicrophone(start) => self.test_microphone(start)?,
            UiCommand::TestNotice => {
                ensure!(self.settings.notifications, "Сначала включите уведомления");
                win::notice_target(WindowHandle(0), false);
                ensure!(
                    win::show_notice("Уведомления включены"),
                    "Не удалось показать уведомление"
                );
            }
            UiCommand::Refresh => self.refresh(),
            UiCommand::Library(action) => self.manage(ctx, action)?,
            UiCommand::UpdateSettings(cfg) => self.change_settings(*cfg)?,
            UiCommand::SetEditingHotkeys(editing) => {
                self.editing = editing;
                self.shortcuts(false)?;
            }
            UiCommand::PickFolder => {
                let owner = if self.overlay { self.overlay_window } else { self.panel };
                if let Some(dir) =
                    win::folder::pick(owner, Path::new(&self.settings.dir), &self.settings.language)
                {
                    self.choose_root(&dir)?;
                }
            }
            UiCommand::PickUpdate => {
                let client =
                    self.remote.as_ref().context("Обновление недоступно в режиме проверки")?;
                let owner = if self.overlay { self.overlay_window } else { self.panel };
                if let Some(path) = win::folder::pick_update(owner, &self.settings.language) {
                    client.send(Request::Update(void_core::updates::Action::Local(path)))?;
                }
            }
            UiCommand::Thumbnail(path) => {
                if let Ok(mut thumbs) = self.thumbs.lock() {
                    thumbs.request(ctx, &self.clips, path);
                }
            }
            UiCommand::Scrub(path, slot) => {
                if self.visible
                    && !self.settings.potato
                    && let Ok(mut thumbs) = self.thumbs.lock()
                {
                    thumbs.seek_preview(ctx, &self.clips, path, slot);
                }
            }
            UiCommand::SetAutostart(on) => {
                ensure!(TEST_DATA.get().is_none(), "Изменение автозапуска недоступно в тесте");
                win::autostart::set(on)?;
                self.autostart = win::autostart::get()?;
                ensure!(self.autostart == on, "Проверьте папку автозагрузки Windows");
                self.say(if on {
                    "VOID будет запускаться в трее при входе в Windows"
                } else {
                    "Автозапуск VOID выключен"
                });
            }
            UiCommand::AllowBorderless => {
                if self.border_permission.is_none() {
                    let request = win::video::request_borderless()?;
                    let (tx, rx) = bounded(1);
                    std::thread::Builder::new().name("void-border-permission".to_string()).spawn(
                        move || {
                            let _ = tx.try_send(request());
                            wake();
                        },
                    )?;
                    self.border_permission = Some(rx);
                }
            }
            UiCommand::Capture(cap) => self.start_capture(cap, ts)?,
            UiCommand::OpenFolder => self.open_in_shell(ctx, None)?,
            UiCommand::PlayExternal(path) => self.open_in_shell(ctx, Some((&path, false)))?,
            UiCommand::ShowInFolder(path) => self.open_in_shell(ctx, Some((&path, true)))?,
            UiCommand::CopyFile(path) => self.copy_file(&path)?,
            UiCommand::ShareClip { path, start, end, edit } => {
                self.share_clip(path, files::Share { start, end, edit })?;
            }
            UiCommand::TrimClip { path, start, end } => self.trim_clip(path, start, end)?,
            UiCommand::Player(control) => self.control(ctx, control),
            UiCommand::RecoverPartials => self.recover_local()?,
            UiCommand::SetOverlay(enabled) => self.set_visible(ctx, true, enabled),
            UiCommand::HideToTray => self.set_visible(ctx, false, false),
            UiCommand::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        Ok(())
    }

    fn drain_overlay(&mut self, ctx: &egui::Context) {
        let Ok(mut view) = self.overlay_view.lock() else { return };
        let commands = std::mem::take(&mut view.commands);
        drop(view);
        if commands.overflow {
            self.say("Очередь оверлея заполнена. Повторите действие.");
        }
        for (cmd, tab) in commands.items {
            if !self.overlay {
                continue;
            }
            if matches!(cmd, UiCommand::SetOverlay(false)) {
                self.ui.tab = tab;
            }
            if let Err(err) = self.handle_command(ctx, cmd, win::now()) {
                self.say(err.to_string());
            }
        }
        if commands.hide && !self.quitting {
            self.set_visible(ctx, false, false);
        }
    }

    fn cancel_mic_check(&mut self) {
        if self.mic_check.as_ref().is_some_and(win::audio::MicCheck::cancel) {
            self.mic_check = None;
        }
    }

    fn poll_mic_check(&mut self, ctx: &egui::Context) {
        let Some(test) = &self.mic_check else { return };
        let open = if self.overlay {
            self.overlay_view.lock().is_ok_and(|view| view.active && view.ui.mic_panel_open(true))
        } else {
            self.visible && self.ui.mic_panel_open(false)
        };
        if !open || self.status.active || self.status.replay || !test.matches(&self.settings) {
            self.cancel_mic_check();
        } else if test.status().busy() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if let Err(e) = self.poll_remote(ctx) {
            log(&format!("UI · {e}"));
            self.end_renderer(ctx);
        }
        if self.quitting {
            return;
        }
        if let Ok(mut thumbs) = self.thumbs.lock() {
            thumbs.poll(ctx, &mut self.clips);
        }
        if let Some(rx) = &self.border_permission
            && let Ok(allowed) = rx.try_recv()
        {
            self.border_permission = None;
            self.say(if allowed {
                "Windows разрешила захват без рамки. Перезапустите захват."
            } else {
                "Windows не разрешила отключить рамку. Захват продолжит работать."
            });
        }
        self.poll_workers();
        if self.remote.is_none() {
            self.poll_diagnostic_session();
        }
        if let Some(list) = self.windows.result() {
            self.sources = list;
            let _ = self.shortcuts(false);
        }
        let mode = i32::from(self.status.replay)
            + 2 * i32::from(self.status.recording)
            + 4 * i32::from(self.status.paused);
        win::set_tray_mode(mode, &self.settings.language);
        self.poll_tray_actions(ctx);
        if let Err(err) = self.sync_sharing() {
            self.message = err.to_string();
        }
        self.sync_overlay(ctx);
    }

    fn poll_workers(&mut self) {
        if self.shelf.poll(Path::new(&self.settings.dir)) {
            self.gallery();
        }
        if let Some(mics) = self.inputs.result() {
            self.mics = mics;
        }
        if let Some(catalog) = self.library.result()
            && catalog.dir == self.settings.dir
        {
            self.clips = Arc::new(catalog.clips);
            self.partials = catalog.partials;
        }
        if let Some((dir, free)) = self.disk.result()
            && dir == self.settings.dir
        {
            self.free = free;
        }
        if self.visible && self.last_free.elapsed() >= Duration::from_secs(8) {
            self.last_free = Instant::now();
            self.disk.request(self.settings.dir.clone());
        }
        while let Ok(res) = self.results.try_recv() {
            match res {
                Ok(text) => {
                    if text == "Восстановление завершено" {
                        self.exporting = false;
                    }
                    log(&text);
                    self.say(text);
                }
                Err(err) => {
                    log(&format!("Ошибка сохранения {err:#}"));
                    self.say(format!("Ошибка сохранения · {err}"));
                }
            }
            self.gallery();
        }
    }

    fn poll_diagnostic_session(&mut self) {
        let updates: Vec<Update> =
            self.session.as_ref().map_or_else(Vec::new, |s| s.rx.try_iter().collect());
        for update in updates {
            match update {
                Update::State(st) => self.status = st,
                Update::Info(msg) => self.say(msg),
                Update::Log(msg) => log(&msg),
                Update::Done => {
                    self.session = None;
                    self.live = None;
                    self.monitor_session = false;
                    win::desktop::protect_new_glass(false);
                    self.reset_filter();
                    self.status = Status::default();
                    self.gallery();
                    let _ = self.shortcuts(false);
                }
            }
        }
    }

    fn poll_tray_actions(&mut self, ctx: &egui::Context) {
        while let Some((index, timestamp_us)) = win::poll_action() {
            if index == 16 {
                self.set_visible(ctx, true, true);
                continue;
            }
            if (10..15).contains(&index) {
                let key_idx = usize::try_from(index - 10).unwrap_or(0);
                let key_name = self.settings.keys.get(key_idx).map_or("", String::as_str);
                self.say(format!("Сочетание {key_name} занято. Измените его в разделе «Клавиши»"));
                continue;
            }
            if index == 4 {
                if self.overlay && self.visible {
                    self.set_visible(ctx, false, false);
                } else {
                    self.set_visible(ctx, true, true);
                }
                continue;
            }
            if index == 6 || index == 9 {
                if index == 9 {
                    self.ui = VoidUi::new();
                    if self.editing {
                        self.editing = false;
                        if let Err(err) = self.shortcuts(false) {
                            self.say(err.to_string());
                        }
                    }
                }
                self.set_visible(ctx, true, false);
                continue;
            }
            if let Ok(idx) = usize::try_from(index)
                && let Some(Some(cmd)) = TRAY_COMMANDS.get(idx).cloned()
                && let Err(err) = self.handle_command(ctx, cmd, timestamp_us)
            {
                self.say(err.to_string());
            }
        }
    }

    fn snapshot(&self, overlay: bool) -> UiState {
        let (thumbnails, hover_preview) = self
            .thumbs
            .lock()
            .map_or_else(|_| <_>::default(), |t| (Arc::clone(&t.ids), t.preview()));
        UiState {
            encoders: self.encoders.clone(),
            settings: self.settings.clone(),
            live: self.live.clone(),
            sources: self.sources.clone(),
            mics: self.mics.clone(),
            windows: win::system::windows_build(),
            mic_test: self.mic_check.as_ref().map(win::audio::MicCheck::status),
            clips: Arc::clone(&self.clips),
            thumbnails,
            hover_preview,
            total_clips: self.clips.len(),
            storage: self.shelf.view.clone(),
            partials_count: if self.status.active { 0 } else { self.partials.len() },
            status: self.status.clone(),
            message: self.message.clone(),
            free_bytes: self.free,
            overlay,
            passive_overlay: overlay
                && win::desktop::passive_overlay(self.overlay_window)
                && !win::foreground(),
            exporting: self.exporting,
            sharing_active: self.sharing_active,
            autostart: self.autostart,
            update: self.update.clone(),
            playback: self.playback(),
        }
    }
    fn shutdown(&mut self) {
        if self.overlay {
            win::restore_focus();
            win::set_root(self.panel);
            self.overlay = false;
        }
        self.mic_check = None;
        self.player = Arc::default();
        if let Some(client) = self.remote.take() {
            client.finish();
        }
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.tx = None;
        while let Ok(res) = self.results.recv_timeout(Duration::from_secs(60)) {
            match res {
                Ok(msg) => log(&msg),
                Err(err) => log(&format!("Ошибка завершения: {err:#}")),
            }
        }
    }
}

impl eframe::App for VoidApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.; 4]
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.pending_hide && !self.quitting {
            self.set_visible(ctx, false, false);
        }
        if self.quitting {
            return;
        }
        if self.remote.is_some()
            && (self.overlay || (self.pending_open.is_some() && !self.visible))
            && !win::desktop::panel_hidden()
        {
            log("UI · unexpected visible panel during overlay");
            win::desktop::block_panel_show(true);
        }
        self.drain_overlay(ctx);
        if self.quitting {
            return;
        }
        if ctx.input(|i| {
            i.viewport().close_requested()
                || (self.remote.is_some()
                    && self.visible
                    && !self.overlay
                    && self.pending_open.is_none()
                    && i.viewport().minimized == Some(true))
        }) {
            if self.remote.is_none() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            self.set_visible(ctx, false, false);
            if self.quitting {
                return;
            }
        }
        if self.pending_activation && !self.overlay && self.visible {
            self.pending_activation = false;
            win::activate_panel();
        }
        if self.pending_open.is_some() {
            self.set_visible(ctx, true, true);
            if self.quitting {
                return;
            }
        }
        if !self.overlay
            && let Ok(mut hub) = self.player.lock()
        {
            hub.poll(frame.wgpu_render_state(), self.ui.player_fullscreen());
        }
        self.poll_background(ctx);
        self.poll_mic_check(ctx);
        if let Some(mut check) = self.player_check.take() {
            check.tick(self, ctx);
            self.player_check = Some(check);
        } else if let Some(mut check) = self.diagnostic.take() {
            check.tick(self, ctx);
            self.diagnostic = Some(check);
        }
        let interval = if TEST_DATA.get().is_some()
            || self.pending_open.is_some()
            || self.pending_activation
        {
            45
        } else if self.status.active && self.visible {
            125
        } else if self.status.active {
            220
        } else if self.visible {
            500
        } else {
            1000
        };
        ctx.request_repaint_after(Duration::from_millis(interval));
    }
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        // Keep the child HWND available for hotkeys when the root has no paint pass.
        let shared = Arc::clone(&self.overlay_view);
        // The root viewport can be hidden and throttled by eframe. Paint and
        // control the current clip directly from the visible child instead.
        let player = Arc::downgrade(&self.player);
        let thumbs = Arc::downgrade(&self.thumbs);
        let render_state = self.render_state.clone();
        let builder = egui::ViewportBuilder::default()
            .with_title(
                void_core::locale::Language::from_code(&self.settings.language).overlay_title(),
            )
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_taskbar(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_visible(self.overlay);
        ctx.show_viewport_deferred(overlay_id(), builder, move |child, _| {
            let ctx = child.ctx().clone();
            if let Ok(mut view) = shared.lock()
                && view.active
            {
                if std::mem::take(&mut view.reflow) {
                    // Rebuild egui hit testing with the new native size and DPI.
                    // Keep the live player, settings page and unsaved controls.
                    ctx.stop_dragging();
                    ctx.request_discard("overlay display changed");
                }
                let OverlayView { ui, snapshot, commands, .. } = &mut *view;
                let player = player.upgrade();
                if let Some(p) = &player
                    && let Ok(mut hub) = p.lock()
                {
                    hub.poll(render_state.as_deref(), ui.player_fullscreen());
                    snapshot.playback.clone_from(&hub.playback);
                }
                let actions = if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    vec![UiCommand::HideToTray]
                } else {
                    ui.render(child, snapshot)
                };
                if !actions.is_empty() {
                    let mut forward = false;
                    for cmd in actions {
                        if let UiCommand::Thumbnail(path) = cmd {
                            if let Some(thumbs) = thumbs.upgrade()
                                && let Ok(mut thumbs) = thumbs.lock()
                            {
                                thumbs.request(&ctx, &snapshot.clips, path);
                            }
                            continue;
                        }
                        forward = true;
                        if let UiCommand::Player(control) = cmd {
                            if let Some(p) = &player
                                && let Ok(mut hub) = p.lock()
                            {
                                hub.command(&ctx, control, true);
                            }
                        } else {
                            commands.push(cmd, ui.tab);
                        }
                    }
                    if forward {
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
                let (regions, panes) = ui.overlay_surfaces(&ctx);
                if (view.mask_failures != 0 || regions != view.regions || view.panes != panes)
                    && !ctx.will_discard()
                {
                    let hwnd = view.window;
                    drop(view);
                    update_mask(&ctx, &shared, hwnd, regions, panes);
                }
            }
        });
        if !self.visible || self.overlay {
            return;
        }
        let snapshot = self.snapshot(false);
        let cmds = self.ui.render(root, &snapshot);
        for cmd in cmds {
            if let Err(err) = self.handle_command(&ctx, cmd, win::now()) {
                self.say(err.to_string());
            }
        }
    }
    fn on_exit(&mut self) {
        self.shutdown();
    }
}

fn extract_window_handle(cc: &eframe::CreationContext<'_>) -> WindowHandle {
    if let Ok(handle) = cc.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        return WindowHandle(usize::try_from(win32.hwnd.get()).unwrap_or(0));
    }
    WindowHandle(0)
}

type Bootstrap = (Client, Box<host::Snapshot>, bool);

#[allow(clippy::redundant_pub_crate)]
pub(crate) fn launch() -> Result<()> {
    let args = std::env::args().collect::<Vec<_>>();
    let diagnostic = matches!(
        args.get(1).map(String::as_str),
        Some("--check-ui" | "--check-player" | "--bench-player")
    );
    let bootstrap = if args.get(1).is_some_and(|s| s == "--frontend") {
        Some(Client::connect()?)
    } else if diagnostic {
        None
    } else {
        return host::run(&args);
    };
    // The app takes the connection only once every fallible step is behind it.
    let session = RefCell::new(bootstrap);
    let result = open_panel(&args, diagnostic, &session);
    if let Err(error) = &result
        && let Some((client, ..)) = session.take()
    {
        client.fail(error);
    }
    result
}

/// Silent for the panel and diagnostics. The host reports the former, and
/// nobody is there to close a dialog of the latter.
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn report_start(args: &[String], error: &anyhow::Error) {
    if matches!(args.get(1).map(String::as_str), None | Some("--tray" | "--overlay")) {
        report_failure(host::profile_language(), "VOID не запустился.", &format!("{error:#}"));
    }
}

/// WARP ships with every Windows 10 and still composes the transparent overlay.
#[cfg(windows)]
fn software_adapter(
    adapters: &[eframe::wgpu::Adapter],
    surface: Option<&eframe::wgpu::Surface<'_>>,
) -> std::result::Result<eframe::wgpu::Adapter, String> {
    adapters
        .iter()
        .filter(|card| card.get_info().device_type == eframe::wgpu::DeviceType::Cpu)
        .find(|card| surface.is_none_or(|target| card.is_surface_supported(target)))
        .cloned()
        .ok_or_else(|| "Программная отрисовка недоступна".to_owned())
}

fn log_renderer(cc: &eframe::CreationContext<'_>) {
    if let Some(state) = &cc.wgpu_render_state {
        let card = state.adapter.get_info();
        log(&format!(
            "Панель · {} · {:?} · {:?} · {}",
            card.name, card.backend, card.device_type, card.driver_info
        ));
    }
}

fn open_panel(
    args: &[String],
    diagnostic: bool,
    session: &RefCell<Option<Bootstrap>>,
) -> Result<()> {
    if diagnostic {
        let dir = PathBuf::from(args.get(2).context("Нужна папка проверки")?)
            .canonicalize()?
            .join(".void-ui-test");
        fs::create_dir_all(&dir)?;
        let _ = TEST_DATA.set(dir);
    }
    player::clean_temp();
    let player_check = player_check::Check::from_args(args)?;
    #[cfg(windows)]
    let _media_runtime = win::playback::Player::ui_runtime()?;
    // Only the cold, exclusive hotkey path is pre-armed by the recorder.
    // The guard belongs to the creation closure until the first paint, so
    // even failed device initialization unwinds on the native UI thread.
    #[cfg(windows)]
    let warmup = session
        .borrow()
        .as_ref()
        .filter(|(client, _, overlay)| *overlay && client.reserved)
        .and_then(|(client, _, _)| client.origin)
        .and_then(win::desktop::warm_fullscreen);
    let start = session.borrow().as_ref().filter(|(_, _, overlay)| *overlay).map(|_| true);
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if diagnostic {
                "VOID · Проверка интерфейса"
            } else {
                concat!("VOID//REPLAY · ", env!("CARGO_PKG_VERSION"))
            })
            .with_active(!diagnostic && start.is_none())
            .with_inner_size([960.0, 690.0])
            .with_min_inner_size([800.0, 520.0])
            .with_transparent(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        setup.instance_descriptor.backend_options.dx12.presentation_system =
            eframe::wgpu::Dx12SwapchainKind::DxgiFromVisual;
        if args.iter().any(|arg| arg == "--software") {
            setup.native_adapter_selector = Some(Arc::new(software_adapter));
        }
    }
    if diagnostic {
        log("UI start");
    }
    eframe::run_native(
        "VOID//REPLAY",
        options,
        Box::new(move |cc| {
            if diagnostic {
                log("UI init");
            }
            let _ = EGUI_CTX.set(cc.egui_ctx.clone());
            void_ui::theme::windows_fonts(&cc.egui_ctx);
            let hwnd = extract_window_handle(cc);
            log_renderer(cc);
            let desktop_guard = if session.borrow().is_some() {
                let guard = DesktopGuard::frontend(hwnd, wake)?;
                if start.is_some() {
                    win::desktop::block_panel_show(true);
                }
                Some(guard)
            } else if cfg!(windows) && hwnd.0 != 0 {
                match DesktopGuard::init(hwnd, diagnostic, wake) {
                    Ok(guard) => Some(guard),
                    Err(err) => {
                        log(&format!("DesktopGuard init failed: {err}"));
                        None
                    }
                }
            } else {
                None
            };
            let mut app = VoidApp::new(session.take(), desktop_guard, hwnd, start);
            #[cfg(windows)]
            {
                app.warmup = warmup;
            }
            app.render_state = cc.wgpu_render_state.clone().map(Arc::new);
            app.player_check = player_check;
            void_ui::theme::apply_theme(&cc.egui_ctx, &app.settings.theme, &app.settings.accent);
            if diagnostic {
                log("UI ready");
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow::anyhow!("Ошибка графического интерфейса: {err}"))?;
    ensure!(
        !diagnostic || diagnostic::PASSED.load(std::sync::atomic::Ordering::Acquire),
        "Проверка интерфейса не завершилась"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlay_close_survives_queue_pressure_and_settings_coalesce() {
        let mut commands = OverlayCommands::default();
        for _ in 0..128 {
            commands.push(UiCommand::UpdateSettings(Box::default()), void_ui::Tab::Home);
        }
        assert_eq!(commands.items.len(), 1);
        for _ in 0..64 {
            commands.push(UiCommand::Refresh, void_ui::Tab::Home);
        }
        assert!(commands.overflow);
        commands.push(UiCommand::HideToTray, void_ui::Tab::Home);
        assert!(commands.hide);
        assert_eq!(commands.items.len(), 64);
    }

    #[test]
    fn monitor_commands_do_not_require_a_foreground_game_window() {
        let mut cfg = Settings { source: "m:65537".into(), global: false, ..Settings::default() };
        assert!(capture_globally(&cfg));
        cfg.source = "w:123".into();
        assert!(!capture_globally(&cfg));
        cfg.global = true;
        assert!(capture_globally(&cfg));
        cfg.source.clear();
        assert!(!capture_globally(&cfg));
    }
}
