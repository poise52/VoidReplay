// Module: void-ui
// Purpose: Pure cross-platform egui 0.38.1 user interface state, command enum, sidebar/central layout, and modal dialogs.
// Key items: Tab, Playback, PlayerCommand, UiState, UiCommand, VoidUi.
// Notes: Renders either the main control panel or the transparent overlay based on UiState::overlay and returns UiCommand values for the host app to execute.

#[expect(
    clippy::redundant_pub_crate,
    reason = "internal drawing helpers must stay crate-private to also satisfy unreachable_pub"
)]
mod design;
#[expect(
    clippy::redundant_pub_crate,
    reason = "internal drawing helpers must stay crate-private to also satisfy unreachable_pub"
)]
mod icons;
pub mod locale;
pub mod theme;
pub mod views;

use crate::locale::tr;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use egui::Context;
use void_core::{CaptureCommand, ClipInfo, Encoder, MicDevice, Settings, Source};
use void_engine::Status;

use crate::views::{gallery::ClipPlayer, hotkeys::HotkeyEditor, overlay::OverlayLayout};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Gallery,
    Quality,
    Audio,
    Hotkeys,
    Style,
    Updates,
}

impl Tab {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Home => "Захват",
            Self::Gallery => "Галерея",
            Self::Quality => "Видео и повтор",
            Self::Audio => "Звук",
            Self::Hotkeys => "Клавиши",
            Self::Style => "Оформление",
            Self::Updates => "Обновления",
        }
    }
}

#[derive(Debug, Clone)]
pub enum PlayerCommand {
    Open { path: PathBuf, at_secs: f64 },
    Pause(bool),
    Seek(f64),
    Step(i32),
    Volume(f64),
    Mute(bool),
    Track(u32),
    Inspect,
    InspectFrames,
    Close,
}

#[derive(Debug, Default, Clone)]
pub enum ClipCheck {
    #[default]
    Unchecked,
    Running,
    Ready(ClipReport),
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub enum ImageCheck {
    #[default]
    Unchecked,
    Running,
    Ready {
        from: f64,
        to: f64,
        still_at: f64,
        still_secs: f64,
    },
    Failed(String),
}

/// Timing metadata and optional visual measurements. No frame data or tag strings.
#[derive(Debug, Clone)]
pub struct ClipReport {
    pub size: [u32; 2],
    pub fps: f64,
    pub span: f64,
    pub partial: bool,
    pub gaps: u32,
    pub longest_ms: f64,
    pub longest_at: f64,
    pub p99_ms: f64,
    pub audio_tracks: u32,
    pub roles: [Option<void_core::TrackId>; 4],
    pub images: ImageCheck,
}

/// Read-only snapshot. The host owns the texture and all playback resources.
#[derive(Debug, Clone)]
pub struct Playback {
    pub path: PathBuf,
    pub texture: Option<egui::TextureId>,
    pub size: [u32; 2],
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub volume: f64,
    pub muted: bool,
    pub tracks: u32,
    pub track: u32,
    pub check: ClipCheck,
    pub error: Option<String>,
    /// Recoverable command failure. Keep the current frame and controls available.
    pub warning: Option<String>,
}

#[derive(Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags in an immutable snapshot of the host"
)]
pub struct UiState {
    pub settings: Settings,
    pub live: Option<Settings>,
    pub sources: Vec<Source>,
    pub mics: Vec<MicDevice>,
    pub windows: void_core::WindowsBuild,
    pub mic_test: Option<void_core::microphone::MicTestStatus>,
    /// Candidate encoders. Successful initialization is reported separately in status.
    pub encoders: Vec<Encoder>,
    pub clips: Arc<Vec<ClipInfo>>,
    pub thumbnails: Arc<HashMap<PathBuf, egui::TextureId>>,
    pub hover_preview: Option<(PathBuf, u8, Option<egui::TextureId>)>,
    pub total_clips: usize,
    pub storage: void_core::library::LibraryView,
    pub partials_count: usize,
    pub status: Status,
    pub message: String,
    pub free_bytes: Option<u64>,
    pub overlay: bool,
    /// Fullscreen game retains keyboard focus. Mouse controls stay available.
    pub passive_overlay: bool,
    pub exporting: bool,
    pub sharing_active: bool,
    pub autostart: bool,
    pub update: void_core::updates::View,
    pub playback: Option<Playback>,
}

#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum UiCommand {
    SaveReport(String),
    Refresh,
    Library(void_core::library::LibraryAction),
    UpdateSettings(Box<Settings>),
    SetEditingHotkeys(bool),
    PickFolder,
    PickUpdate,
    Update(void_core::updates::Action),
    Thumbnail(PathBuf),
    Scrub(PathBuf, u8),
    AllowBorderless,
    SetAutostart(bool),
    Capture(CaptureCommand),
    OpenFolder,
    PlayExternal(PathBuf),
    ShowInFolder(PathBuf),
    CopyFile(PathBuf),
    TrimClip { path: PathBuf, start: f64, end: f64 },
    ShareClip { path: PathBuf, start: f64, end: f64, edit: void_core::export::Edit },
    Player(PlayerCommand),
    RecoverPartials,
    SetOverlay(bool),
    TestMicrophone(bool),
    TestNotice,
    HideToTray,
    Quit,
}

pub struct VoidUi {
    pub tab: Tab,
    pub search: String,
    pub(crate) monitor_dialog: Option<Source>,
    pub(crate) hotkey_dialog: Option<HotkeyEditor>,
    pub(crate) player_dialog: Option<ClipPlayer>,
    gallery_index: views::gallery::GalleryIndex,
    storage_panel: views::gallery::StoragePanel,
    reduced_effects: bool,
    windows: void_core::WindowsBuild,
    pub(crate) confirm_exit: bool,
    pub(crate) overlay_layout: OverlayLayout,
    overlay_drag: Option<views::overlay::Drag>,
    pub(crate) overlay_started: Option<f64>,
    pub(crate) overlay_page: bool,
    last_theme: (String, String),
    pub(crate) customizer: Option<usize>,
}

impl std::fmt::Debug for VoidUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoidUi")
            .field("tab", &self.tab)
            .field("search", &self.search)
            .field("confirm_exit", &self.confirm_exit)
            .field("has_player", &self.player_dialog.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for VoidUi {
    fn default() -> Self {
        Self::new()
    }
}

impl VoidUi {
    #[must_use]
    pub fn mic_panel_open(&self, overlay: bool) -> bool {
        self.tab == Tab::Audio && (!overlay || self.overlay_page)
    }

    #[must_use]
    pub fn new() -> Self {
        Self {
            tab: Tab::Home,
            search: String::new(),
            monitor_dialog: None,
            hotkey_dialog: None,
            player_dialog: None,
            gallery_index: views::gallery::GalleryIndex::default(),
            storage_panel: views::gallery::StoragePanel::default(),
            reduced_effects: false,
            windows: void_core::WindowsBuild::default(),
            confirm_exit: false,
            overlay_layout: OverlayLayout::default(),
            overlay_drag: None,
            overlay_started: None,
            overlay_page: false,
            last_theme: (String::new(), String::new()),
            customizer: None,
        }
    }

    pub const fn customize_toolbar(&mut self) {
        self.overlay_page = false;
        self.customizer = Some(0);
    }
    pub const fn open_overlay_page(&mut self, tab: Tab) {
        self.tab = tab;
        self.customizer = None;
        self.overlay_page = true;
    }
    pub fn reset_transient(&mut self) {
        self.overlay_drag = None;
        self.overlay_started = None;
        self.overlay_page = false;
        self.customizer = None;
        self.monitor_dialog = None;
        self.hotkey_dialog = None;
        self.player_dialog = None;
        self.gallery_index = views::gallery::GalleryIndex::default();
        self.storage_panel = views::gallery::StoragePanel::default();
        self.confirm_exit = false;
    }
    #[must_use]
    pub fn open_player(&mut self, clip: &ClipInfo) -> Vec<UiCommand> {
        let mut commands = Vec::new();
        views::gallery::open_clip(self, clip, &mut commands);
        commands
    }

    pub fn render(&mut self, root_ui: &mut egui::Ui, state: &UiState) -> Vec<UiCommand> {
        let mut commands = Vec::new();
        let ctx = root_ui.ctx().clone();
        locale::set(&ctx, &state.settings.language);
        if self.last_theme.0 != state.settings.theme || self.last_theme.1 != state.settings.accent {
            if !self.last_theme.0.is_empty() {
                self.overlay_layout.follow_defaults(
                    self.last_theme.0 != state.settings.theme,
                    self.last_theme.1 != state.settings.accent,
                );
            }
            theme::apply_theme(&ctx, &state.settings.theme, &state.settings.accent);
            self.last_theme = (state.settings.theme.clone(), state.settings.accent.clone());
        }

        self.reduced_effects = state.settings.potato;
        self.windows = state.windows;
        if self.tab != Tab::Gallery || (state.overlay && !self.overlay_page) {
            self.storage_panel.close(&mut commands);
        }
        if self.player_fullscreen() {
            views::gallery::fullscreen(self, root_ui, state, &mut commands);
            return commands;
        }
        if state.overlay {
            views::overlay::render(self, &ctx, state, &mut commands);
            render_dialogs(self, &ctx, state, &mut commands);
            return commands;
        }

        let accent = theme::accent_color(&state.settings.accent);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && self.monitor_dialog.is_none()
            && self.player_dialog.is_none()
            && self.hotkey_dialog.is_none()
            && !self.confirm_exit
            && !egui::Popup::is_any_open(&ctx)
        {
            commands.push(UiCommand::HideToTray);
        }
        render_sidebar(self, root_ui, state, accent, &mut commands);
        render_central(self, root_ui, state, accent, &mut commands);
        render_dialogs(self, &ctx, state, &mut commands);
        commands
    }
}

use design::{Action, hit, label};
use egui::{Align2, Color32 as C, Rect, Stroke, pos2, vec2};
use icons::icon;

#[expect(
    clippy::too_many_lines,
    reason = "the sidebar lays out header, tabs and footer in one coordinate system"
)]
fn render_sidebar(
    app: &mut VoidUi,
    ui: &mut egui::Ui,
    state: &UiState,
    _accent: C,
    cmds: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let palette = theme::colors(&settings.theme, &settings.accent);
    let bounds = ui.max_rect();
    ui.painter().rect_filled(bounds, 0, palette.bg);
    if settings.theme == "glass" && !settings.potato {
        // A low-frequency gradient is cheaper than a background blur pass every frame.
        let mut mesh = egui::Mesh::default();
        for j in 0_u16..=16 {
            for i in 0_u16..=24 {
                let (x, y) = (f32::from(i) / 24., f32::from(j) / 16.);
                let glow = |cx: f32, cy: f32, spread: f32| {
                    (-(x - cx).mul_add(x - cx, (y - cy).powi(2)) / spread).exp()
                };
                let violet = theme::mix(palette.bg, palette.accent, 0.14 * glow(0.9, 0.1, 0.14));
                let blue =
                    theme::mix(violet, C::from_rgb(28, 112, 179), 0.22 * glow(0.12, 1., 0.15));
                mesh.colored_vertex(
                    bounds.min + vec2(x * bounds.width(), y * bounds.height()),
                    theme::mix(blue, C::from_rgb(164, 79, 145), 0.15 * glow(0.89, 1.14, 0.14)),
                );
                let k = u32::from(i + 25 * j);
                if i > 0 && j > 0 {
                    mesh.add_triangle(k - 26, k - 25, k);
                    mesh.add_triangle(k - 26, k, k - 1);
                }
            }
        }
        ui.painter().add(egui::Shape::mesh(mesh));
    }
    let small = bounds.width() < 900. || bounds.height() < 648.;
    let width = if small {
        175.
    } else if settings.layout == "wide" {
        212.
    } else {
        195.
    };
    egui::Panel::left("void-sidebar")
        .frame(egui::Frame::NONE)
        .resizable(false)
        .exact_size(width)
        .show(ui, |ui| {
            let bounds = ui.max_rect();
            ui.painter().rect_filled(bounds, 0, palette.side);
            ui.painter().line_segment(
                [bounds.right_top(), bounds.right_bottom()],
                Stroke::new(1., palette.line),
            );
            let x = bounds.left() + if small { 18. } else { 23. };
            let y = bounds.top() + if small { 37. } else { 48. };
            design::logo(ui, Rect::from_min_size(pos2(x, y - 13.), vec2(31., 26.)), palette);
            let fs = if small { 14. } else { 15.5 };
            let mut x = x + 40.;
            let mut brand = [("VOID", palette.fg), ("//", palette.accent), ("REPLAY", palette.fg)];
            if locale::rtl(ui.ctx()) {
                brand.reverse();
            }
            for (part, col) in brand {
                x = label(ui, pos2(x, y), Align2::LEFT_CENTER, part, fs, true, col).right();
            }
            let row_height = if small { 37. } else { 43. };
            let row = |y| {
                Rect::from_min_size(
                    pos2(bounds.left() + 12., y),
                    vec2(bounds.width() - 24., row_height),
                )
            };
            let mut y = bounds.top() + if small { 73. } else { 98. };
            for (tab, glyph) in [
                (Tab::Home, "screen"),
                (Tab::Gallery, "gallery"),
                (Tab::Quality, "tune"),
                (Tab::Audio, "wave"),
                (Tab::Hotkeys, "keyboard"),
                (Tab::Style, "palette"),
                (Tab::Updates, "download"),
            ] {
                if tab == Tab::Quality {
                    let gap = if small { 22. } else { 48. };
                    label(
                        ui,
                        pos2(bounds.left() + 24., 0.48_f32.mul_add(gap, y)),
                        Align2::LEFT_CENTER,
                        "НАСТРОЙКИ",
                        11.,
                        true,
                        palette.sub.gamma_multiply(0.82),
                    );
                    y += gap;
                }
                let button = row(y);
                let resp = hit(ui, button, glyph, true);
                let active = app.tab == tab;
                if active || resp.hovered() {
                    ui.painter().rect_filled(
                        button,
                        11,
                        palette.accent.gamma_multiply(if active { 0.14 } else { 0.07 }),
                    );
                }
                let fg = if active { palette.accent } else { palette.sub };
                icon(ui.painter(), button.left_center() + vec2(21., 0.), glyph, 19., fg);
                label(
                    ui,
                    button.left_center() + vec2(42., 0.),
                    Align2::LEFT_CENTER,
                    tab.title(),
                    if small { 13. } else { 14. },
                    true,
                    fg,
                );
                if tab == Tab::Updates && state.update.badge() {
                    ui.painter().circle_filled(
                        button.right_center() - vec2(13., 0.),
                        3.5,
                        palette.accent,
                    );
                    resp.clone()
                        .on_hover_text(tr(ui, format!("Доступна версия {}", state.update.version)));
                } else if tab == Tab::Gallery && state.free_bytes.is_some_and(|b| b < 2_147_483_648)
                {
                    ui.painter().circle_filled(
                        button.right_center() - vec2(17., 0.),
                        4.,
                        theme::RED,
                    );
                    resp.clone().on_hover_text(tr(
                        ui,
                        "Мало места на диске. Откройте «Хранилище» в галерее.",
                    ));
                } else if tab == Tab::Gallery && state.total_clips > 0 {
                    label(
                        ui,
                        button.right_center() - vec2(13., 0.),
                        Align2::RIGHT_CENTER,
                        &state.total_clips.to_string(),
                        12.,
                        true,
                        fg,
                    );
                }
                if resp.clicked() {
                    app.tab = tab;
                    if matches!(tab, Tab::Gallery | Tab::Audio) {
                        cmds.push(UiCommand::Refresh);
                    }
                }
                y += row_height + 3.;
            }
            for (i, (text, glyph)) in
                [("Выйти", "exit"), ("Свернуть в трей", "tray"), ("Папка записей", "folder")]
                    .iter()
                    .enumerate()
            {
                let offset = match i {
                    0 => row_height,
                    1 => 2. * row_height,
                    _ => 3_f32.mul_add(row_height, 14.),
                };
                let button = row(bounds.bottom() - if small { 12. } else { 18. } - offset);
                let resp = hit(ui, button, glyph, true);
                if i == 2 {
                    ui.painter().hline(
                        button.x_range().shrink(10.),
                        button.bottom() + 7.,
                        Stroke::new(1., palette.line),
                    );
                }
                if resp.hovered() {
                    ui.painter().rect_filled(button, 11, palette.accent.gamma_multiply(0.08));
                }
                let fg = if resp.hovered() { palette.fg } else { palette.sub };
                icon(ui.painter(), button.left_center() + vec2(21., 0.), glyph, 19., fg);
                label(
                    ui,
                    button.left_center() + vec2(42., 0.),
                    Align2::LEFT_CENTER,
                    text,
                    if small { 13. } else { 14. },
                    true,
                    fg,
                );
                if resp.clicked() {
                    match i {
                        0 => app.confirm_exit = true,
                        1 => cmds.push(UiCommand::HideToTray),
                        _ => cmds.push(UiCommand::OpenFolder),
                    }
                }
            }
        });
}
fn render_central(
    app: &mut VoidUi,
    root: &mut egui::Ui,
    state: &UiState,
    _accent: C,
    cmds: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let c = theme::colors(&settings.theme, &settings.accent);
    let small = root.available_height() < 615. || root.available_width() < 720.;
    let pad = if small {
        22
    } else if settings.layout == "wide" {
        40
    } else {
        36
    };
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(pad, 0)))
        .show(root, |ui| {
            let offset = ((ui.available_width() - 1060.) * 0.5).max(0.);
            let bounds = ui.max_rect().shrink2(vec2(offset, 0.));
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
            let ui = &mut content;
            let heading_height = if small { 56. } else { 84. };
            let (top, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), heading_height),
                egui::Sense::hover(),
            );
            let center = top.center().y + if small { 3. } else { 5. };
            label(
                ui,
                pos2(top.left(), center),
                Align2::LEFT_CENTER,
                app.tab.title(),
                if small { 25. } else { 30. },
                true,
                c.fg,
            );
            let button = Rect::from_center_size(pos2(top.right() - 55., center), vec2(110., 36.));
            if Action::new("Оверлей", "widgets")
                .draw(ui, button, c, "show-overlay")
                .on_hover_text(&settings.keys[4])
                .clicked()
            {
                cmds.push(UiCommand::SetOverlay(true));
            }
            let status = &state.status;
            let (title, color) = if status.waiting {
                ("Ждём игру", c.accent)
            } else if status.paused {
                ("Пауза", theme::RED)
            } else if status.recording && status.replay {
                ("Идёт запись · Повтор включён", theme::RED)
            } else if status.recording {
                ("Идёт запись", theme::RED)
            } else if status.replay {
                ("Повтор включён", theme::LIVE)
            } else {
                ("Ожидание", c.sub)
            };
            let status_label = label(
                ui,
                button.left_center() - vec2(18., 0.),
                Align2::RIGHT_CENTER,
                title,
                13.,
                true,
                color,
            );
            ui.painter().circle_filled(status_label.left_center() - vec2(12., 0.), 3.5, color);
            render_page(app, ui, state, c, small, cmds);
        });
}

fn render_page(
    app: &mut VoidUi,
    ui: &mut egui::Ui,
    state: &UiState,
    c: theme::Colors,
    small: bool,
    cmds: &mut Vec<UiCommand>,
) {
    let selected = &state.settings;
    let adjusted = state.live.as_ref().map(|live| {
        let mut next = selected.effective_capture();
        if let Some(target) = state.sources.iter().find(|src| src.id == live.source) {
            next.apply_game_video(target);
        }
        next
    });
    let s = adjusted.as_ref().unwrap_or(selected);
    if state.live.as_ref().is_some_and(|prev| {
        (prev.source != s.source
            && !(s.source == Settings::AUTO_GAME && prev.source.starts_with("w:")))
            || prev.width != s.width
            || prev.fps != s.fps
            || prev.mbps != s.mbps
            || prev.fast_nvenc != s.fast_nvenc
            || prev.encoder != s.encoder
            || prev.format != s.format
            || prev.before != s.before
            || s.mic_restart_needed(prev)
            || prev.audio != s.audio
            || prev.chat != s.chat
            || prev.bitrates != s.bitrates
            || prev.volumes != s.volumes
            || prev.separate != s.separate
            || prev.dir != s.dir
    }) {
        ui.colored_label(
            c.accent,
            tr(ui, "Изменения захвата вступят в силу после остановки записи и повтора."),
        );
    }
    egui::ScrollArea::vertical()
        .id_salt((app.tab.title(), app.storage_panel.open()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = if small { 9. } else { 13. };
            match app.tab {
                Tab::Home => views::home::render(app, ui, state, c.accent, cmds),
                Tab::Gallery => views::gallery::render(app, ui, state, cmds),
                Tab::Quality => views::quality::render(ui, state, cmds),
                Tab::Audio => views::audio::render(ui, state, cmds),
                Tab::Hotkeys => views::hotkeys::render(app, ui, state, cmds),
                Tab::Style => views::style::render(ui, state, cmds),
                Tab::Updates => views::updates::render(ui, state, c, cmds),
            }
            if !state.message.is_empty() {
                ui.colored_label(c.accent, tr(ui, &state.message));
            }
            ui.add_space(16.);
        });
}
fn render_dialogs(
    ui_state: &mut VoidUi,
    ctx: &Context,
    state: &UiState,
    commands: &mut Vec<UiCommand>,
) {
    if let Some(monitor) = ui_state.monitor_dialog.clone() {
        let mut close = false;
        let dialog = egui::Modal::new(egui::Id::unique("capture-monitor"))
            .show(ctx, |ui| {
                ui.set_width(440.);
                ui.heading(tr(ui,"Как записывать монитор?"));
                ui.label(tr(ui,"Будут видны все окна на этом мониторе. Общий звук Windows включает игры, разговоры и уведомления."));
                ui.label(tr(ui,"Если оставить повтор включённым, при запуске VOID снова начнёт захват этого монитора."));
                if !state.settings.mic.is_empty() {
                    ui.label(tr(ui,"С общим звуком останется включён выбранный микрофон."));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr(ui,"Со звуком Windows")).clicked() {
                        let mut next = state.settings.clone();
                        next.source.clone_from(&monitor.id);
                        next.audio = "system".into();
                        next.chat = 0;
                        commands.push(UiCommand::UpdateSettings(Box::new(next)));
                        close = true;
                    }
                    if ui.button(tr(ui,"Без звука и микрофона")).clicked() {
                        let mut next = state.settings.clone();
                        next.source = monitor.id;
                        next.audio = "off".into();
                        next.mic.clear();
                        next.chat = 0;
                        commands.push(UiCommand::UpdateSettings(Box::new(next)));
                        close = true;
                    }
                    if ui.button(tr(ui,"Отмена")).clicked() {
                        close = true;
                    }
                });
            });
        if close || dialog.should_close() {
            ui_state.monitor_dialog = None;
        }
    }

    views::hotkeys::render_dialog(ui_state, ctx, state, commands);
    views::gallery::render_player(ui_state, ctx, state, commands);

    if ui_state.confirm_exit {
        let mut close = false;
        egui::Window::new(locale::display(ctx, "Выйти из VOID//REPLAY?"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(tr(
                    ui,
                    "Захват остановится. Чтобы продолжить в фоне, сверните приложение в трей.",
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr(ui, "Отмена")).clicked() {
                        close = true;
                    }
                    if ui.button(tr(ui, "В трей")).clicked() {
                        commands.push(UiCommand::HideToTray);
                        close = true;
                    }
                    if ui
                        .button(
                            egui::RichText::new(tr(ui, "Выйти"))
                                .color(egui::Color32::from_rgb(239, 67, 102)),
                        )
                        .clicked()
                    {
                        commands.push(UiCommand::Quit);
                        close = true;
                    }
                });
            });
        if close {
            ui_state.confirm_exit = false;
        }
    }
}

fn whole_seconds(seconds: f64) -> u64 {
    std::time::Duration::try_from_secs_f64(seconds.max(0.).floor())
        .unwrap_or(std::time::Duration::MAX)
        .as_secs()
}

#[must_use]
pub fn format_duration_mmss(seconds: f64) -> String {
    let total = whole_seconds(seconds);
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[must_use]
pub fn format_duration_hhmmss(seconds: f64) -> String {
    let total = whole_seconds(seconds);
    format!("{:02}:{:02}:{:02}", total / 3600, (total % 3600) / 60, total % 60)
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    #[expect(
        clippy::cast_precision_loss,
        reason = "only one decimal place in MiB or GiB is displayed"
    )]
    let b = bytes as f64;
    if b >= GIB { format!("{:.1} ГБ", b / GIB) } else { format!("{:.1} МБ", b / MIB) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(clippy::redundant_pub_crate, reason = "shared with sibling locale tests")]
    pub(super) fn sample_state(overlay: bool) -> UiState {
        UiState {
            settings: Settings::with_default_dir("C:\\Videos\\VoidReplay".into()),
            live: None,
            sources: vec![
                Source {
                    id: "w:10:20".into(),
                    pid: 10,
                    name: "Deadlock".into(),
                    monitor: false,
                    exe: "deadlock.exe".into(),
                    path: "C:\\Games\\deadlock.exe".into(),
                    hwnd: 20,
                },
                Source {
                    id: "m:1".into(),
                    pid: 0,
                    name: "Монитор 1 · 1920×1080".into(),
                    monitor: true,
                    exe: String::new(),
                    path: String::new(),
                    hwnd: 1,
                },
            ],
            windows: void_core::WindowsBuild::default(),
            encoders: Encoder::ALL.to_vec(),
            mics: vec![MicDevice { id: "mic-1".into(), name: "Maono".into() }],
            mic_test: None,
            clips: vec![ClipInfo {
                id: "VOID_1".into(),
                name: "VOID_1.mp4".into(),
                game: "deadlock.exe".into(),
                duration: 35.2,
                date: "2026-12-20T18:00:00+03:00".into(),
                size: 87_500_000,
                marks: vec![12.0, 29.5],
                path: PathBuf::from("VOID_1.mp4"),
            }]
            .into(),
            thumbnails: Arc::default(),
            hover_preview: None,
            partials_count: 1,
            total_clips: 1,
            storage: void_core::library::LibraryView::default(),
            status: Status {
                active: true,
                replay: true,
                recording: false,
                paused: false,
                seconds: 24.5,
                elapsed: 0.0,
                peaks: [55, 22, 0],
                drops: 0,
                memory: 32 * 1024 * 1024,
                ..Status::default()
            },
            message: "Клип сохранён".into(),
            free_bytes: Some(120 * 1024 * 1024 * 1024),
            overlay,
            passive_overlay: false,
            exporting: false,
            sharing_active: false,
            autostart: false,
            update: void_core::updates::View::default(),
            playback: None,
        }
    }

    fn ui_runner(app_ui: &mut VoidUi, egui_ui: &mut egui::Ui, state: &UiState) -> Vec<UiCommand> {
        app_ui.render(egui_ui, state)
    }

    #[test]
    fn headless_render_smoke_all_tabs_and_overlay() {
        let ctx = Context::default();
        let mut ui_state = VoidUi::new();
        for tab in [
            Tab::Home,
            Tab::Gallery,
            Tab::Quality,
            Tab::Audio,
            Tab::Hotkeys,
            Tab::Style,
            Tab::Updates,
        ] {
            ui_state.tab = tab;
            let state = sample_state(false);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = ui_runner(&mut ui_state, ui, &state);
            });
            output.textures_delta.clear();
        }
        let overlay_state = sample_state(true);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = ui_runner(&mut ui_state, ui, &overlay_state);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn duration_and_size_formatters() {
        assert_eq!(format_duration_mmss(95.8), "01:35");
        assert_eq!(format_duration_hhmmss(3665.2), "01:01:05");
        assert_eq!(format_bytes(50 * 1024 * 1024), "50.0 МБ");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 ГБ");
    }
}
