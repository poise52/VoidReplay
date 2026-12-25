//! Independent, DPI-aware native overlay. Positions are fractions of the usable screen.
#[cfg(test)]
mod drag_tests;
mod grid;

use super::{gallery, home};
use crate::locale::tr;
use crate::{
    Tab, UiCommand, UiState, VoidUi,
    design::{self, Action, Kind, hit, label},
    format_bytes, format_duration_hhmmss, format_duration_mmss,
    icons::icon,
    theme::{self, Colors, LIVE, RED, accent_color, colors},
};
use egui::{
    Align2, Area, Color32 as C, Context, Id, LayerId, Order, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2, pos2, vec2,
};
pub(crate) use grid::Drag;
use serde::{Deserialize, Serialize};
use void_core::{CaptureCommand, Settings};

const NAMES: [&str; 5] = ["Панель оверлея", "Захват", "Звук", "Клипы", "Параметры"];
const GLYPHS: [&str; 5] = ["widgets", "camera", "wave", "film", "activity"];
const HEIGHTS: [f32; 5] = [56., 317., 234., 274., 275.];
const ALL: usize = NAMES.len();
const WIDGET_KEYS: [&str; ALL] = ["toolbar", "capture", "audio", "clips", "quality"];
const PAGE: &str = "void-overlay-page";
const PAGES: [(Tab, &str, &str); 7] = [
    (Tab::Home, "screen", "Захват"),
    (Tab::Gallery, "gallery", "Галерея"),
    (Tab::Quality, "tune", "Видео"),
    (Tab::Audio, "wave", "Звук"),
    (Tab::Hotkeys, "keyboard", "Клавиши"),
    (Tab::Style, "palette", "Оформление"),
    (Tab::Updates, "download", "Обновления"),
];
const BAR_OPACITY: f32 = 85.;
const CARD_OPACITY: f32 = 79.;
const ENTER_SECONDS: f32 = 0.18;
const ROW_DELAY: f32 = 0.024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Widget {
    x: Option<f32>,
    y: Option<f32>,
    hidden: bool,
    locked: bool,
    material: String,
    theme: String,
    tone: String,
    scale: f32,
    opacity: f32,
    // Legacy dim was implicit whenever local blur was disabled. Require an explicit opt-in.
    #[serde(rename = "gameDim")]
    dim: f32,
    position: String,
}
impl Default for Widget {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            hidden: false,
            locked: false,
            material: "glass".into(),
            theme: "global".into(),
            tone: "global".into(),
            scale: 100.,
            opacity: CARD_OPACITY,
            dim: 0.,
            position: "top".into(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent preferences plus a transient load flag"
)]
pub(crate) struct OverlayLayout {
    #[serde(rename = "widgetsOnly")]
    widgets_only: bool,
    animate: bool,
    compact: bool,
    slot: u8,
    toolbar: Widget,
    capture: Widget,
    audio: Widget,
    clips: Widget,
    quality: Widget,
    page_position: [f32; 2],
    #[serde(skip)]
    loaded: bool,
}
impl Default for OverlayLayout {
    fn default() -> Self {
        Self {
            widgets_only: true,
            animate: true,
            compact: false,
            slot: 0,
            toolbar: Widget { opacity: BAR_OPACITY, ..Widget::default() },
            capture: Widget::default(),
            audio: Widget::default(),
            clips: Widget::default(),
            quality: Widget::default(),
            page_position: [0.5; 2],
            loaded: false,
        }
    }
}
impl OverlayLayout {
    const fn get(&self, i: usize) -> &Widget {
        match i {
            1 => &self.capture,
            2 => &self.audio,
            3 => &self.clips,
            4 => &self.quality,
            _ => &self.toolbar,
        }
    }
    const fn edit(&mut self, i: usize) -> &mut Widget {
        match i {
            1 => &mut self.capture,
            2 => &mut self.audio,
            3 => &mut self.clips,
            4 => &mut self.quality,
            _ => &mut self.toolbar,
        }
    }
    fn from_settings(s: &Settings) -> Self {
        let mut l = Self::default();
        if let Some(layout) = s.other.get("overlayLayout") {
            l.widgets_only =
                layout.get("widgetsOnly").and_then(serde_json::Value::as_bool).unwrap_or(true);
            l.animate = layout.get("animate").and_then(serde_json::Value::as_bool).unwrap_or(true);
            l.compact = layout.get("compact").and_then(serde_json::Value::as_bool).unwrap_or(false);
            l.slot = layout
                .get("slot")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or_default()
                .min(2);
            if let Some(position) = layout.get("page_position")
                && let Ok(pos) = serde_json::from_value::<[f32; 2]>(position.clone())
            {
                l.page_position = pos.map(|v| v.clamp(0., 1.));
            }
            for (i, id) in WIDGET_KEYS.into_iter().enumerate() {
                if let Some(value) = layout.get(id)
                    && let Ok(mut item) = serde_json::from_value::<Widget>(value.clone())
                {
                    item.scale = item.scale.clamp(70., 140.);
                    item.opacity = item.opacity.clamp(35., 100.);
                    item.dim = item.dim.clamp(0., 75.);
                    *l.edit(i) = item;
                }
            }
        }
        l.loaded = true;
        l
    }
    pub(crate) fn follow_defaults(&mut self, theme: bool, accent: bool) {
        for index in 0..ALL {
            let item = self.edit(index);
            if theme {
                "global".clone_into(&mut item.theme);
            }
            if accent {
                "global".clone_into(&mut item.tone);
            }
        }
    }

    fn persist(&self, s: &mut Settings) {
        if let Ok(value) = serde_json::to_value(self) {
            s.other.insert("overlayLayout".into(), value);
        }
    }

    fn switch_slot(&mut self, cfg: &mut Settings, to: u8) {
        if self.slot == to || to > 2 {
            return;
        }
        let current = format!("overlaySaved{}", self.slot);
        if let Ok(v) = serde_json::to_value(&*self) {
            cfg.other.insert(current, v);
        }
        let target = format!("overlaySaved{to}");
        let next = cfg.other.remove(&target).unwrap_or_default();
        cfg.other.insert("overlayLayout".into(), next);
        *self = Self::from_settings(cfg);
        self.slot = to;
        self.persist(cfg);
    }
}

// General settings store the base palette. An explicit global change resets
// only the matching override and preserves layout, opacity and material.
pub(super) fn synchronize_palette(cfg: &mut Settings, theme: bool, accent: bool) {
    for key in ["overlayLayout", "overlaySaved0", "overlaySaved1", "overlaySaved2"] {
        let Some(layout) = cfg.other.get_mut(key) else { continue };
        for key in WIDGET_KEYS {
            let Some(widget) = layout.get_mut(key) else { continue };
            for (field, reset) in [("theme", theme), ("tone", accent)] {
                if reset && let Some(value) = widget.get_mut(field) {
                    *value = "global".into();
                }
            }
        }
    }
}

fn overlay_colors(w: &Widget, s: &Settings) -> Colors {
    let name = if w.theme == "global" { &s.theme } else { &w.theme };
    let accent = if w.tone == "global" { &s.accent } else { &w.tone };
    let mut c = colors(name, accent);
    if c.fg != theme::INK {
        c.sub = C::from_rgb(189, 190, 208);
    }
    c
}

fn draw_panel(ui: &Ui, r: Rect, w: &Widget, c: Colors, reduced: bool, blur: bool, scale: f32) {
    let opacity = w.opacity * 0.01;
    let matte = w.material == "matte" || reduced;
    let base = if matte { theme::mix(c.bg, c.fg, 0.006) } else { c.bg };
    let from = if matte { base } else { theme::mix(base, c.accent, 0.06) };
    if blur {
        design::backed_glass(ui, r, from, base, opacity, scale);
    } else if matte {
        ui.painter().rect_filled(r, 22, base.gamma_multiply(opacity));
    } else {
        design::glass(ui, r, from.gamma_multiply(opacity), base.gamma_multiply(opacity), 22);
    }
}

fn quick_actions(
    ui: &Ui,
    app: &mut VoidUi,
    r: Rect,
    c: Colors,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let st = &state.status;
    let record_allowed = st.recording || !state.live.as_ref().unwrap_or(&state.settings).potato;
    let clip = st.replay && st.seconds > 0. && st.clip_cooldown_ms == 0;
    for (x, glyph, tip, active, enabled, action) in [
        (
            149.,
            "replay",
            if st.replay {
                "Выключить повтор"
            } else {
                "Включить повтор"
            },
            st.replay,
            true,
            Some(CaptureCommand::Replay),
        ),
        (
            193.,
            if st.recording { "stop" } else { "record" },
            if st.recording {
                "Остановить запись"
            } else {
                "Записать видео"
            },
            st.recording,
            record_allowed,
            Some(CaptureCommand::Record),
        ),
        (237., "film", "Сохранить клип", false, clip, Some(CaptureCommand::Clip)),
        (281., "play", "Галерея", false, true, None),
    ] {
        let b = Rect::from_center_size(r.left_center() + vec2(x, 0.), vec2(38., 38.));
        let kind = if !enabled {
            Kind::Disabled
        } else if active {
            Kind::Tinted
        } else {
            Kind::Ghost
        };
        if Action::new("", glyph)
            .kind(kind)
            .draw(ui, b, c, ("quick", glyph))
            .on_hover_text(tr(ui, tip))
            .clicked()
            && enabled
        {
            if let Some(cmd) = action {
                out.push(UiCommand::Capture(cmd));
            } else {
                app.open_overlay_page(Tab::Gallery);
            }
        }
    }
}

fn toolbar(
    ui: &Ui,
    app: &mut VoidUi,
    r: Rect,
    c: Colors,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    design::logo(ui, Rect::from_min_size(r.min + vec2(20., 16.), vec2(26., 23.)), c);
    label(ui, r.left_center() + vec2(54., 0.), Align2::LEFT_CENTER, "VOID", 17., true, c.fg);
    for x in [116., 309., 387.] {
        ui.painter().vline(r.left() + x, r.y_range().shrink(16.), Stroke::new(1., c.line));
    }
    if app.overlay_layout.compact {
        quick_actions(ui, app, r, c, state, out);
    } else {
        for ((i, (glyph, name)), x) in
            GLYPHS.into_iter().zip(NAMES).enumerate().skip(1).zip([149., 193., 237., 281.])
        {
            let b = Rect::from_center_size(r.left_center() + vec2(x, 0.), vec2(38., 38.));
            let show = !app.overlay_layout.get(i).hidden;
            if Action::new("", glyph)
                .kind(if show { Kind::Tinted } else { Kind::Ghost })
                .draw(ui, b, c, ("widget", i))
                .on_hover_text(tr(ui, name))
                .clicked()
            {
                app.overlay_layout.edit(i).hidden = show;
            }
            if show {
                ui.painter().rect_filled(
                    Rect::from_center_size(b.center_bottom() - vec2(0., 3.), vec2(13., 2.)),
                    1,
                    c.accent,
                );
            }
        }
    }
    label(
        ui,
        r.left_center() + vec2(348., 0.),
        Align2::CENTER_CENTER,
        &chrono::Local::now().format("%H:%M").to_string(),
        16.,
        true,
        c.fg,
    );
    for ((i, (g, title)), x) in [
        ("palette", "Оформление всех виджетов"),
        ("settings", "Настройки, горячие клавиши и галерея"),
        ("close", "Закрыть оверлей · Esc"),
    ]
    .iter()
    .enumerate()
    .zip([419., 463., 507.])
    {
        let b = Rect::from_center_size(r.left_center() + vec2(x, 0.), vec2(38., 38.));
        if Action::new("", g)
            .kind(Kind::Ghost)
            .draw(ui, b, c, ("tool", i))
            .on_hover_text(tr(ui, *title))
            .clicked()
        {
            match i {
                0 => app.customizer = Some(ALL),
                1 => app.open_overlay_page(Tab::Home),
                _ => out.push(UiCommand::HideToTray),
            }
        }
    }
}
fn position(w: &Widget, i: usize, frame: Rect, size: Vec2, upper: f32) -> Pos2 {
    let room = (frame.size() - size).max(Vec2::ZERO);
    let default_x = if i >= 3 { room.x } else { 0. };
    let default_y = if i == 2 || i == 4 { upper + 14. } else { 0. };
    // Telegram profiles used points, 0.1.7 used fractional coordinates.
    let coord = |f: Option<f32>, span: f32, d: f32| {
        f.map_or(d, |x| if x > 1. { x } else { x * span }).clamp(0., span)
    };
    frame.min + vec2(coord(w.x, room.x, default_x), coord(w.y, room.y, default_y))
}
fn nav(
    ui: &Ui,
    r: Rect,
    c: Colors,
    (title, g, tab): (&str, &str, Tab),
    app: &mut VoidUi,
    out: &mut Vec<UiCommand>,
) {
    let b = Rect::from_min_size(r.left_bottom() + vec2(18., -54.), vec2(r.width() - 36., 36.));
    let resp = hit(ui, b, ("go", title), true);
    ui.painter().rect_filled(
        b,
        10,
        c.accent.gamma_multiply(if resp.hovered() { 0.19 } else { 0.11 }),
    );
    icon(ui.painter(), b.left_center() + vec2(19., 0.), g, 17., c.accent);
    label(ui, b.left_center() + vec2(35., 0.), Align2::LEFT_CENTER, title, 13.5, true, c.accent);
    icon(ui.painter(), b.right_center() - vec2(18., 0.), "right", 16., c.accent);
    if resp.clicked() {
        app.open_overlay_page(tab);
        out.push(UiCommand::Refresh);
    }
}
fn recent_clips(
    ui: &mut Ui,
    viewport: Rect,
    c: Colors,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    // The widget is a transformed Area. Keep the scroller and every row in
    // local points, so hit testing also works when the widget is resized.
    let mut list = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("recent-clips")
            .max_rect(viewport)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    list.set_clip_rect(viewport.intersect(ui.clip_rect()));
    list.spacing_mut().item_spacing.y = 8.;
    let clips = &state.clips;
    egui::ScrollArea::vertical()
        .id_salt(("recent-scroll", &state.settings.dir))
        .content_margin(0)
        .max_height(viewport.height())
        .auto_shrink([false, false])
        .show_rows(&mut list, 42., clips.len(), |ui, range| {
            for n in range.clone() {
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover());
                let Some(clip) = clips.get(n) else { continue };
                if !ui.is_rect_visible(row) {
                    continue;
                }
                let mut item = row;
                item.max.x -= if clips.len() > 3 { 11. } else { 0. };
                let resp = hit(ui, item, ("recent", &clip.path), true).on_hover_text(&clip.name);
                let active = resp.hovered() || resp.has_focus();
                if active {
                    design::glass(
                        ui,
                        item,
                        c.accent.gamma_multiply(0.17),
                        c.accent.gamma_multiply(0.04),
                        9,
                    );
                }
                let thumb =
                    Rect::from_center_size(item.left_center() + vec2(36., 0.), vec2(72., 40.5));
                gallery::thumbnail(ui, thumb, state.thumbnails.get(&clip.path).copied(), c, active);
                let title = Rect::from_min_max(item.min + vec2(83., 0.), item.max - vec2(60., 0.));
                design::clipped_raw(
                    ui,
                    title.translate(vec2(0., -10.)),
                    &gallery::clip_title(clip, crate::locale::language(ui.ctx())),
                    14.,
                    true,
                    if active { c.accent } else { c.fg },
                );
                design::clipped(
                    ui,
                    title.translate(vec2(0., 10.)),
                    &gallery::compact_date(clip),
                    12.,
                    false,
                    c.sub,
                );
                let duration = gallery::duration_or_format(clip);
                label(
                    ui,
                    item.right_center() - vec2(9., 0.),
                    Align2::RIGHT_CENTER,
                    &duration,
                    12.,
                    true,
                    c.sub,
                );
                if resp.clicked() {
                    gallery::open_clip(app, clip, out);
                }
            }
            if app.player_dialog.is_none() && ui.is_visible() {
                // show_rows includes the first row below the visible range.
                // Queue visible items first, then the nearest neighbours.
                let before = range.start.saturating_sub(2)..range.start;
                let after = range.end..range.end.saturating_add(1).min(clips.len());
                for idx in range.chain(before.rev()).chain(after) {
                    if let Some(clip) = clips.get(idx)
                        && !state.thumbnails.contains_key(&clip.path)
                    {
                        out.push(UiCommand::Thumbnail(clip.path.clone()));
                    }
                }
            }
        });
}

fn audio_rows(ui: &Ui, bounds: Rect, palette: Colors, state: &UiState) {
    let st = &state.status;
    let settings = state.live.as_ref().unwrap_or(&state.settings);
    let at = |x, y| bounds.min + vec2(x, y);
    for ((((glyph, name, on), y), peak), volume) in [
        (
            "wave",
            if settings.audio == "system" { "Звук Windows" } else { "Звук игры" },
            settings.audio != "off" && !st.game_lost,
        ),
        ("mic", "Микрофон", !st.mic_lost && state.settings.live_mic_enabled(settings)),
        ("chat", "Чат", settings.audio == "game" && settings.chat != 0),
    ]
    .iter()
    .zip([78., 115., 152.])
    .zip(st.peaks)
    .zip(settings.volumes)
    {
        icon(ui.painter(), at(27., y), glyph, 18., if *on { palette.accent } else { palette.sub });
        label(
            ui,
            at(44., y),
            Align2::LEFT_CENTER,
            name,
            13.,
            true,
            if *on { palette.fg } else { palette.sub },
        );
        let level = f32::from(u8::try_from(peak.clamp(0, 100)).unwrap_or_default()) / 100.;
        design::meter(
            ui,
            Rect::from_min_size(at(151., y - 3.), vec2(149., 6.)),
            if *on { level } else { 0. },
            26,
            if level > 0.9 { RED } else { LIVE },
            palette.line,
        );
        label(
            ui,
            at(354., y),
            Align2::RIGHT_CENTER,
            &if *on { format!("{volume}%") } else { "Выкл.".to_owned() },
            12.,
            true,
            palette.sub,
        );
    }
}

fn quality_rows(ui: &Ui, bounds: Rect, palette: Colors, state: &UiState) {
    let st = &state.status;
    let settings = state.live.as_ref().unwrap_or(&state.settings).effective_capture();
    let at = |x, y| bounds.min + vec2(x, y);
    for (j, ((title, value), x)) in [
        ("Профиль", format!("{}p{}", settings.height, settings.fps)),
        ("Мбит/с", settings.mbps.to_string()),
        (
            "Режим",
            String::from(if settings.potato {
                "Potato"
            } else if settings.fast_nvenc {
                "Лёгкий"
            } else if settings.mbps >= 35 {
                "Качество"
            } else {
                "Обычный"
            }),
        ),
    ]
    .iter()
    .zip([18., 138., 220.])
    .enumerate()
    {
        if j > 0 {
            ui.painter().vline(
                at(x - 14., 0.).x,
                at(0., 66.).y..=at(0., 111.).y,
                Stroke::new(1., palette.line),
            );
        }
        label(ui, at(x, 75.), Align2::LEFT_CENTER, title, 12., false, palette.sub);
        label(
            ui,
            at(x, 98.),
            Align2::LEFT_CENTER,
            value,
            if j == 2 { 14. } else { 18. },
            true,
            if j == 0 { palette.accent } else { palette.fg },
        );
    }
    ui.painter().hline(
        bounds.x_range().shrink(18.),
        bounds.top() + 124.,
        Stroke::new(1., palette.line),
    );
    for ((glyph, key, value), y) in [
        ("memory", "Буфер повтора", format_bytes(st.memory as u64)),
        (
            "activity",
            "Захват",
            String::from(if st.waiting {
                "Ожидание"
            } else if st.paused {
                "Пауза"
            } else if !st.active {
                "Выключен"
            } else if st.drops > st.resize_drops {
                "Были пропуски"
            } else {
                "Работает"
            }),
        ),
        ("disk", "Свободно на диске", state.free_bytes.map_or_else(|| "—".into(), format_bytes)),
    ]
    .iter()
    .zip([145., 172., 199.])
    {
        icon(ui.painter(), at(26., y), glyph, 16., palette.sub);
        label(ui, at(42., y), Align2::LEFT_CENTER, key, 13., false, palette.sub);
        label(ui, at(354., y), Align2::RIGHT_CENTER, value, 13., true, palette.fg);
    }
}

fn capture_rows(
    ui: &Ui,
    bounds: Rect,
    palette: Colors,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let st = &state.status;
    let settings = state.live.as_ref().unwrap_or(&state.settings);
    let at = |x, y| bounds.min + vec2(x, y);
    let span = |y, h| Rect::from_min_size(at(18., y), vec2(336., h));
    let divider = |y: f32| {
        ui.painter().hline(span(y, 1.).x_range(), bounds.top() + y, Stroke::new(1., palette.line))
    };
    home::source(ui, span(64., 36.), palette, app, state, out, true);
    ui.painter().circle_filled(at(22., 123.), 3.6, if st.recording { RED } else { palette.sub });
    label(
        ui,
        at(32., 123.),
        Align2::LEFT_CENTER,
        if st.waiting && !st.active && state.settings.source != Settings::AUTO_GAME {
            "Ожидание источника"
        } else if st.waiting {
            "Ожидание игры"
        } else if st.paused {
            "Пауза"
        } else {
            "Запись видео"
        },
        13.,
        true,
        palette.sub,
    );
    label(
        ui,
        at(354., 123.),
        Align2::RIGHT_CENTER,
        &format_duration_hhmmss(st.elapsed),
        18.,
        true,
        palette.fg,
    );
    home::record_actions(ui, span(145., 38.), palette, state, out);
    divider(196.);
    let resp = hit(ui, Rect::from_min_size(at(18., 200.), vec2(124., 36.)), "toggle-replay", true)
        .on_hover_text(tr(
            ui,
            "VOID запомнит переключатель и возобновит повтор при следующем запуске.",
        ));
    let color = if st.replay || resp.hovered() { palette.accent } else { palette.fg };
    icon(ui.painter(), at(27., 220.), "replay", 18., color);
    label(ui, at(45., 220.), Align2::LEFT_CENTER, "Повтор", 14., true, color);
    ui.painter().rect_filled(
        Rect::from_center_size(at(116., 220.), vec2(28., 16.)),
        8,
        if st.replay { palette.accent } else { C::from_gray(84) },
    );
    ui.painter().circle_filled(
        at(if st.replay { 122. } else { 110. }, 220.),
        5.,
        if st.replay { theme::INK } else { C::WHITE },
    );
    if resp.clicked() {
        out.push(UiCommand::Capture(CaptureCommand::Replay));
    }
    let (filled, limit) = design::replay_progress(st.seconds, settings.before);
    label(
        ui,
        at(354., 220.),
        Align2::RIGHT_CENTER,
        &format!("{} / {}", format_duration_mmss(filled), format_duration_mmss(limit)),
        13.,
        true,
        palette.sub,
    );
    let track = span(243., 4.);
    ui.painter().rect_filled(track, 2, palette.line);
    let ratio = design::fraction(filled / limit);
    if ratio > 0. {
        ui.painter().rect_filled(
            Rect::from_min_size(track.min, vec2(track.width() * ratio, 4.)),
            2,
            palette.accent,
        );
    }
    home::clip_action(ui, span(260., 38.), palette, state, out);
}

fn content(
    ui: &mut Ui,
    bounds: Rect,
    palette: Colors,
    index: usize,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let settings = state.live.as_ref().unwrap_or(&state.settings);
    let at = |x, y| bounds.min + vec2(x, y);
    let span = |y, h| Rect::from_min_size(at(18., y), vec2(336., h));
    match index {
        1 => capture_rows(ui, bounds, palette, app, state, out),
        2 => {
            audio_rows(ui, bounds, palette, state);
            nav(ui, bounds, palette, ("Микшер и устройства", "mix", Tab::Audio), app, out);
        }
        3 => {
            if state.clips.is_empty() {
                icon(ui.painter(), at(186., 105.), "gallery", 30., palette.accent);
                label(
                    ui,
                    at(186., 142.),
                    Align2::CENTER_CENTER,
                    "Сохранённых клипов пока нет",
                    14.,
                    true,
                    palette.sub,
                );
                label(
                    ui,
                    at(186., 168.),
                    Align2::CENTER_CENTER,
                    &tr(ui, "Включите повтор и нажмите %key%").replace("%key%", &settings.keys[0]),
                    13.,
                    false,
                    palette.sub,
                );
            } else {
                recent_clips(ui, span(63., 142.), palette, app, state, out);
            }
            nav(ui, bounds, palette, ("Вся галерея", "gallery", Tab::Gallery), app, out);
        }
        _ => {
            quality_rows(ui, bounds, palette, state);
            nav(ui, bounds, palette, ("Видео и повтор", "tune", Tab::Quality), app, out);
        }
    }
}

fn entrance(elapsed: f32, i: usize) -> f32 {
    let delay = match i {
        0 => 0.,
        1 | 3 => ROW_DELAY,
        _ => 2. * ROW_DELAY,
    };
    let t = ((elapsed - delay) / ENTER_SECONDS).clamp(0., 1.);
    1. - (1. - t).powi(3)
}

impl VoidUi {
    fn pane_for(&self, widget: Option<usize>) -> bool {
        self.widget_blur()
            && self.windows.system_backdrop()
            && !self.reduced_effects
            && widget.is_none_or(|i| {
                let limit = if i == 0 { BAR_OPACITY } else { CARD_OPACITY };
                !self.overlay_drag.as_ref().is_some_and(|d| d.moving(i))
                    && self.overlay_layout.get(i).opacity >= limit
            })
    }

    #[must_use]
    pub const fn widget_blur(&self) -> bool {
        self.overlay_layout.widgets_only
    }

    #[doc(hidden)]
    pub const fn test_toolbar_scale(&mut self, scale: f32, opacity: f32) {
        self.overlay_layout.toolbar.scale = scale.clamp(70., 140.);
        self.overlay_layout.toolbar.opacity = opacity.clamp(35., 100.);
    }

    pub const fn set_widget_blur(&mut self, enabled: bool) {
        self.overlay_layout.widgets_only = enabled;
    }

    /// Bounds of the current viewport in physical client pixels. Include egui's
    /// menus, tooltips, player and editor, but never their modal backdrops.
    #[must_use]
    pub fn overlay_regions(&self, ctx: &Context) -> Vec<[i32; 5]> {
        self.overlay_surfaces(ctx).0
    }

    /// The native hit mask and DWM backdrops have different lifetimes.
    /// System acrylic has a fixed tint that cannot follow the opacity slider.
    /// Below each panel's default, draw just the transparent egui material.
    #[must_use]
    pub fn overlay_surfaces(&self, ctx: &Context) -> (Vec<[i32; 5]>, Vec<[i32; 5]>) {
        let screen = ctx.content_rect();
        let ppp = ctx.pixels_per_point();
        let rtl = crate::locale::rtl(ctx);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "Win32 regions use integer pixels, rounded outward before the saturating cast"
        )]
        let physical = |r: Rect, radius: f32| {
            let r = if rtl { crate::locale::flip(r, screen.center().x * 2.) } else { r };
            [
                (r.left() * ppp).floor() as i32,
                (r.top() * ppp).floor() as i32,
                (r.right() * ppp).ceil() as i32,
                (r.bottom() * ppp).ceil() as i32,
                (radius * ppp).round() as i32,
            ]
        };
        if self.player_fullscreen() {
            return (vec![physical(screen, 0.)], Vec::new());
        }
        let widgets = std::array::from_fn::<_, 5, _>(|i| Id::unique(("void-widget", i)));
        let layers = ctx.memory(|mem| {
            mem.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|id| matches!(id.order, Order::Middle | Order::Foreground | Order::Tooltip))
                .filter_map(|id| {
                    let transform = mem.to_global.get(&id).copied().unwrap_or_default();
                    let rect = (transform * mem.area_rect(id.id)?).intersect(screen);
                    let radius = if widgets.contains(&id.id)
                        || id.id == Id::unique(PAGE)
                        || id.id == Id::unique("void-overlay-style")
                        || id.id == Id::unique("gallery-player")
                    {
                        22.
                    } else {
                        6.
                    };
                    (rect.is_positive() && rect.is_finite())
                        .then_some((id, physical(rect, radius * transform.scaling)))
                })
                .collect::<Vec<_>>()
        });
        // Area memory includes the preceding frame. Ignore closed layers immediately.
        let mut panes = Vec::new();
        let mut regions = ctx.graphics(|g| {
            layers
                .into_iter()
                // egui inserts Noop shapes for widgets at zero opacity.
                .filter_map(|(id, rect)| {
                    if !g.get(id)?.all_entries().any(|s| !matches!(&s.shape, egui::Shape::Noop)) {
                        return None;
                    }
                    if self.pane_for(widgets.iter().position(|v| *v == id.id)) {
                        panes.push(rect);
                    }
                    Some(rect)
                })
                .collect::<Vec<_>>()
        });
        // The drop preview needs its own transparent cutout, never a DWM pane.
        if let Some(drag) = &self.overlay_drag {
            regions.extend(drag.zones().map(|(_, rect)| physical(rect, 14.)));
        }
        regions.sort_unstable();
        regions.dedup();
        panes.sort_unstable();
        panes.dedup();
        // Radius 0 is the optional egui dimmer, never a native acrylic surface.
        if !self.overlay_page && self.overlay_layout.toolbar.dim > 0. {
            regions.push(physical(screen, 0.));
        }
        (regions, panes)
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "draw each widget and its transformed drag handle together"
)]
fn widgets(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    let screen = ctx.content_rect();
    let Some(grid::Geometry { work, bar_pos, factors }) =
        grid::geometry(&app.overlay_layout, screen)
    else {
        app.overlay_drag = None;
        return;
    };
    let toolbar_skin = app.overlay_layout.toolbar.clone();
    let now = ctx.input(|i| i.time);
    let elapsed = design::fraction(now - *app.overlay_started.get_or_insert(now));
    let opening = !app.reduced_effects
        && app.overlay_layout.animate
        && elapsed < 2_f32.mul_add(ROW_DELAY, ENTER_SECONDS);
    if opening {
        ctx.request_repaint_after(std::time::Duration::from_millis(10));
    }
    if toolbar_skin.dim > 0. {
        let painter = ctx.layer_painter(LayerId::background());
        let fade = if opening { entrance(elapsed, 0) } else { 1. };
        painter.rect_filled(screen, 0, C::BLACK.gamma_multiply(toolbar_skin.dim * fade * 0.01));
    }
    let bottom = toolbar_skin.position == "bottom";
    let cards = grid::arrange(app, ctx, work, factors, now);
    for i in [1, 3, 2, 4, 0] {
        let w = app.overlay_layout.get(i).clone();
        if (w.hidden || app.overlay_layout.compact) && i != 0 {
            continue;
        }
        let (Some(&scale), Some(&height), Some(&glyph), Some(&name)) =
            (factors.get(i), HEIGHTS.get(i), GLYPHS.get(i), NAMES.get(i))
        else {
            continue;
        };
        let size = vec2(if i == 0 { 544. } else { 372. }, height);
        let bounds = size * scale;
        let pos = cards.get(i).map_or(bar_pos, |card| card.min);
        let moving = app.overlay_drag.as_ref().is_some_and(|d| d.moving(i));
        let c = overlay_colors(&w, &state.settings);
        let order = if i == 0 { Order::Foreground } else { Order::Middle };
        let id = Id::unique(("void-widget", i));
        if moving {
            ctx.move_to_top(LayerId::new(order, id));
        }
        // Animate only the render transform. Drag coordinates and the saved
        // layout always refer to the final resting position.
        let reveal = if opening { entrance(elapsed, i) } else { 1. };
        let offset = if i == 0 {
            vec2(0., if bottom { 15. } else { -15. })
        } else if bounds.x.mul_add(0.5, pos.x) < screen.center().x {
            vec2(-18., 4.)
        } else {
            vec2(18., 4.)
        };
        let zoom = (-0.025_f32).mul_add(1. - reveal, 1.);
        let origin = pos + offset * (1. - reveal) + bounds * (0.5 * (1. - zoom));
        ctx.set_transform_layer(
            LayerId::new(order, id),
            egui::emath::TSTransform::new(origin.to_vec2(), scale * zoom),
        );
        Area::new(id).order(order).fixed_pos(Pos2::ZERO).constrain(false).fade_in(false).show(
            ctx,
            |ui| {
                ui.set_min_size(size);
                ui.multiply_opacity(if moving { reveal * 0.62 } else { reveal });
                let r = Rect::from_min_size(ui.min_rect().min, size);
                ui.set_clip_rect(r.expand(9.));
                draw_panel(ui, r, &w, c, app.reduced_effects, app.pane_for(Some(i)), scale * zoom);
                if i == 0 {
                    toolbar(ui, app, r, c, state, out);
                    return;
                }
                let bar = Rect::from_min_size(r.min, vec2(r.width(), 50.));
                let badge =
                    Rect::from_center_size(bar.left_center() + vec2(31., 2.), vec2(28., 28.));
                ui.painter().rect_filled(badge, 9, c.accent.gamma_multiply(0.12));
                icon(ui.painter(), badge.center(), glyph, 17., c.accent);
                label(
                    ui,
                    bar.left_center() + vec2(55., 2.),
                    Align2::LEFT_CENTER,
                    name,
                    15.,
                    true,
                    c.fg,
                );
                if !w.locked {
                    let handle = Rect::from_min_max(bar.min, bar.right_bottom() - vec2(122., 0.));
                    let drag = ui
                        .interact(handle, id.with("move"), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(tr(ui, "Перетащить виджет"));
                    if drag.drag_started_by(egui::PointerButton::Primary)
                        && let Some(start) = ctx.input(|input| input.pointer.press_origin())
                    {
                        app.overlay_drag = Some(Drag::new(i, start, pos, work, now));
                        ctx.request_repaint();
                    }
                }
                for ((j, (g, tip)), right) in [
                    ("tune", "Настроить виджет"),
                    ("pin", if w.locked { "Открепить" } else { "Закрепить" }),
                    ("close", "Скрыть виджет"),
                ]
                .iter()
                .enumerate()
                .zip([103., 66., 29.])
                {
                    let b = Rect::from_center_size(
                        bar.right_center() - vec2(right, -2.),
                        vec2(34., 34.),
                    );
                    if Action::new("", g)
                        .kind(if j == 1 && w.locked { Kind::Tinted } else { Kind::Ghost })
                        .draw(ui, b, c, ("widget-action", i, j))
                        .on_hover_text(tr(ui, *tip))
                        .clicked()
                    {
                        match j {
                            0 => app.customizer = Some(i),
                            1 => app.overlay_layout.edit(i).locked = !w.locked,
                            _ => app.overlay_layout.edit(i).hidden = true,
                        }
                    }
                }
                content(ui, r, c, i, app, state, out);
            },
        );
    }
    if let Some(drag) = &app.overlay_drag {
        let c = overlay_colors(app.overlay_layout.get(drag.index()), &state.settings);
        drag.paint(ctx, c, now, app.overlay_layout.animate && !app.reduced_effects);
    }
}
fn page_action(width: f32, name: &'static str, glyph: &'static str) -> Action<'static> {
    if width >= 134. {
        Action::new(name, glyph)
    } else if width >= 101. {
        Action::new(name, "")
    } else {
        Action::new("", glyph)
    }
}

fn settings_page(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    let c = colors(&state.settings.theme, &state.settings.accent);
    let screen = ctx.content_rect().shrink(10.);
    let size = screen.size().min(vec2(960., 740.));
    let room = screen.size() - size;
    let [horizontal, vertical] = app.overlay_layout.page_position;
    let origin = screen.min + room * vec2(horizontal, vertical);
    let area = Area::new(Id::unique(PAGE))
        .order(Order::Middle)
        .fixed_pos(origin)
        .default_size(size)
        .constrain(false)
        .fade_in(false);
    area.show(ctx, |ui| {
        ui.set_min_size(size);
        let bounds = Rect::from_min_size(ui.min_rect().min, size);
        ui.set_clip_rect(bounds);
        let tint = theme::mix(c.bg, c.accent, 0.075);
        if app.pane_for(None) {
            design::backed_glass(ui, bounds, tint, c.bg, 0.97, 1.);
        } else {
            design::glass(ui, bounds, tint.gamma_multiply(0.98), c.bg.gamma_multiply(0.96), 22);
        }
        let bar = Rect::from_min_size(bounds.min, vec2(size.x, 62.));
        ui.painter().hline(bar.x_range(), bar.bottom(), Stroke::new(1., c.line));
        let handle = Rect::from_center_size(bar.left_center() + vec2(23., 0.), vec2(34., 38.));
        icon(ui.painter(), handle.center(), "grip", 18., c.sub);
        let drag = ui
            .interact(handle, ui.scope_id().with("drag-page"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text(tr(ui, "Переместить"));
        if drag.dragged() {
            let motion = drag.drag_delta();
            for (position, (span, delta)) in app
                .overlay_layout
                .page_position
                .iter_mut()
                .zip([(room.x, motion.x), (room.y, motion.y)])
            {
                if span > 0. {
                    *position = (*position + delta / span).clamp(0., 1.);
                }
            }
        }
        let width = (bar.width() - 98.) / f32::from(u16::try_from(PAGES.len()).unwrap_or(1));
        for (i, (tab, glyph, name)) in PAGES.iter().copied().enumerate() {
            let button = Rect::from_center_size(
                bar.left_center()
                    + vec2(
                        (f32::from(u16::try_from(i).unwrap_or_default()) + 0.5).mul_add(width, 42.),
                        0.,
                    ),
                vec2(width - 4., 38.),
            );
            if tab == Tab::Updates && state.update.badge() {
                ui.painter().circle_filled(button.right_top() + vec2(-5., 5.), 3., c.accent);
            }
            if page_action(width, name, glyph)
                .kind(if app.tab == tab { Kind::Tinted } else { Kind::Ghost })
                .draw(ui, button, c, ("overlay-tab", i))
                .on_hover_text(tr(ui, tab.title()))
                .clicked()
            {
                app.tab = tab;
                if matches!(tab, Tab::Home | Tab::Gallery | Tab::Audio) {
                    out.push(UiCommand::Refresh);
                }
            }
        }
        let button = Rect::from_center_size(bar.right_center() - vec2(30., 0.), vec2(36., 36.));
        if Action::new("", "close")
            .kind(Kind::Ghost)
            .draw(ui, button, c, "return-widgets")
            .on_hover_text(tr(ui, "Вернуться к виджетам · Esc"))
            .clicked()
        {
            app.overlay_page = false;
        }
        let compact = size.x < 850. || size.y < 615.;
        let pad = if compact { 16. } else { 26. };
        let body =
            Rect::from_min_max(bar.left_bottom() + vec2(pad, 12.), bounds.max - vec2(pad, 14.));
        let mut content = ui.new_child(
            egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)),
        );
        content.set_clip_rect(body);
        crate::render_page(app, &mut content, state, c, compact, out);
    });
    // The style page normally opens an overlay viewport. We are already in it.
    out.retain(|cmd| {
        if matches!(cmd, UiCommand::SetOverlay(true)) {
            app.overlay_page = false;
            app.customizer = Some(ALL);
            return false;
        }
        true
    });
    if !app.overlay_page {
        ctx.request_repaint();
    }
}

fn choose_theme(
    ui: &mut Ui,
    widget: &Widget,
    prefs: &Settings,
    common: bool,
) -> Option<&'static str> {
    let current = if common { &prefs.theme } else { &widget.theme };
    let selected = if current == "obsidian" { "oled" } else { current.as_str() };
    let name = theme::THEMES
        .iter()
        .find(|(id, _)| *id == selected)
        .map_or("Как в приложении", |(_, title)| *title);
    let mut chosen = None;
    egui::ComboBox::from_id_salt("widget-theme")
        .width(214.)
        .selected_text(tr(ui, format!("Тема · {name}")))
        .show_ui(ui, |ui| {
            let inherit = (!common).then_some(("global", "Как в приложении"));
            for (id, title) in inherit.into_iter().chain(theme::THEMES.iter().copied()) {
                if ui.selectable_label(id == selected, tr(ui, title)).clicked() {
                    chosen = Some(id);
                }
            }
        });
    chosen
}

#[expect(
    clippy::too_many_lines,
    reason = "the editor applies only touched fields to a shared draft for one or all widgets"
)]
fn edit_widget(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    let Some(mut selection) = app.customizer else {
        return;
    };
    let mut close = false;
    let c = if selection == ALL {
        colors(&state.settings.theme, &state.settings.accent)
    } else {
        overlay_colors(app.overlay_layout.get(selection), &state.settings)
    };
    let mut prefs = state.settings.clone();
    let mut changed = false;
    let result = egui::Modal::new(Id::unique("void-overlay-style"))
        .backdrop_color(C::TRANSPARENT)
        .frame(
            egui::Frame::new()
                .inner_margin(22)
                .corner_radius(22)
                .fill(theme::mix(c.bg, c.accent, 0.025).gamma_multiply(0.98)),
        )
        .show(ctx, |ui| {
            *ui.visuals_mut() = if c.fg == theme::INK { egui::Visuals::light() } else { egui::Visuals::dark() };
            ui.visuals_mut().override_text_color = Some(c.fg);
            ui.visuals_mut().widgets.inactive.bg_fill = c.accent;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::mix(c.bg, c.fg, 0.025);
            ui.set_width(420.);
            ui.spacing_mut().item_spacing.y = 11.;
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(vec2(20., 28.), Sense::hover());
                icon(ui.painter(), badge.center(), "palette", 19., c.accent);
                ui.heading(tr(ui,"Настроить оверлей"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (bounds, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                    if Action::new("", "close").draw(ui, bounds, c, "dismiss").clicked() {
                        close = true;
                    }
                });
            });
            egui::ComboBox::from_id_salt("which-widget")
                .selected_text(tr(ui,NAMES.get(selection).copied().unwrap_or("Все виджеты и панель")))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selection, ALL, tr(ui,"Все виджеты и панель"));
                    ui.separator();
                    for (index, name) in NAMES.iter().enumerate() {
                        ui.selectable_value(&mut selection, index, tr(ui,*name));
                    }
                });
            app.customizer = Some(selection);
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 202.).clamp(176., 540.))
                .show(ui, |ui| {
                    if selection == ALL {
                        ui.horizontal(|ui| {
                            for (name, hidden) in [("Показать все", false), ("Скрыть все", true)]
                            {
                                let (bounds, _) =
                                    ui.allocate_exact_size(vec2(199., 38.), Sense::hover());
                                if Action::new(name, "")
                                    .kind(Kind::Tinted)
                                    .draw(ui, bounds, c, ("all-show", hidden))
                                    .clicked()
                                {
                                    for index in 1..ALL {
                                        app.overlay_layout.edit(index).hidden = hidden;
                                    }
                                }
                            }
                        });
                        ui.small(tr(ui,"Общие тема и акцент применяются и в приложении."));
                    }
                    if selection == 0 || selection == ALL {
                        for (name, value) in [
                            ("Размытие только под виджетами", &mut app.overlay_layout.widgets_only),
                            ("Анимация появления", &mut app.overlay_layout.animate),
                        ] {
                            if !app.windows.system_backdrop() && name == "Размытие только под виджетами" {
                                continue;
                            }
                            ui.horizontal(|ui| {
                                ui.label(tr(ui,name));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        design::toggle(ui, value, c.accent);
                                    },
                                );
                            });
                        }
                        ui.small(tr(ui,if app.overlay_layout.toolbar.dim == 0. {
                            "Клики между виджетами передаются игре."
                        } else {
                            "Чтобы кликать по игре, установите затемнение на 0%."
                        }));
                        ui.separator();
                    }
                    let mut sample = app.overlay_layout.get(selection).clone();
                    let widget = &mut sample;
                    if selection == 0 || selection == ALL {
                        ui.horizontal(|ui| {
                            ui.label(tr(ui,"Расположение"));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.selectable_value(
                                        &mut widget.position,
                                        "bottom".to_owned(),
                                        tr(ui,"Снизу"),
                                    );
                                    ui.selectable_value(
                                        &mut widget.position,
                                        "top".to_owned(),
                                        tr(ui,"Сверху"),
                                    );
                                },
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(tr(ui,"Показывать"));
                            let mut shown = !widget.hidden;
                            if design::toggle(ui, &mut shown, c.accent) {
                                widget.hidden = !shown;
                            }
                            ui.add_space(38.);
                            ui.label(tr(ui,"Закрепить"));
                            design::toggle(ui, &mut widget.locked, c.accent);
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(ui,"Показывать VOID на скриншотах и в Discord")).strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= design::toggle(ui, &mut prefs.share_overlay, c.accent);
                        });
                    });
                    ui.small(tr(ui,if !prefs.share_overlay {
                        "Окна VOID скрыты от захвата экрана."
                    } else if state.sharing_active {
                        "Окна VOID видны при демонстрации всего экрана."
                    } else {
                        "При полноэкранном захвате DXGI и до проверки фильтра окна VOID скрыты."
                    }));
                    ui.horizontal(|ui| {
                        ui.label(tr(ui,"Уведомления поверх окон"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= design::toggle(ui, &mut prefs.notifications, c.accent);
                            if ui
                                .add_enabled(prefs.notifications, egui::Button::new(tr(ui,"Проверить")))
                                .clicked()
                            {
                                out.push(UiCommand::TestNotice);
                            }
                        });
                    });
                    ui.separator();
                    let mixed_material = selection == ALL && (1..ALL).any(|index| app.overlay_layout.get(index).material != widget.material);
                    let mut apply_tone = false;
                    let mut apply_theme = false;
                    let mut apply_material = false;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().interact_size.y = 36.;
                        if let Some(id) = choose_theme(ui, widget, &prefs, selection == ALL) {
                            if selection == ALL {
                                id.clone_into(&mut prefs.theme);
                                "global".clone_into(&mut widget.theme);
                                changed = true;
                                apply_theme = true;
                            } else {
                                id.clone_into(&mut widget.theme);
                            }
                        }
                        let title = if mixed_material { "Разные материалы" } else if widget.material == "glass" { "Liquid Glass" } else { "Матовый" };
                        egui::ComboBox::from_id_salt("widget-material")
                            .width(188.).selected_text(tr(ui,title)).show_ui(ui, |ui| {
                                for (id, name) in [("glass", "Liquid Glass"), ("matte", "Матовый")] {
                                    if ui.selectable_label(!mixed_material && widget.material == id, tr(ui,name)).clicked() {
                                        id.clone_into(&mut widget.material);
                                        apply_material = true;
                                    }
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr(ui,"Акцент"));
                        ui.add_space(37.);
                        let inherit = (selection != ALL).then(|| ("global", "Как в приложении", accent_color(&prefs.accent)));
                        for (id, title, color) in inherit.into_iter().chain(theme::ACCENTS.iter().copied())
                        {
                            let (bounds, response) = ui.allocate_exact_size(vec2(31., 32.), Sense::click());
                            if (selection == ALL && accent_color(&prefs.accent) == color) || (selection != ALL && widget.tone == id) {
                                ui.painter().circle_stroke(
                                    bounds.center(),
                                    15.,
                                    Stroke::new(2., c.accent),
                                );
                            }
                            if id == "global" {
                                icon(ui.painter(), bounds.center(), "palette", 19., c.fg);
                            } else {
                                ui.painter().circle_filled(bounds.center(), 11.8, color);
                            }
                            if response.on_hover_text(tr(ui,title)).clicked() {
                                if selection == ALL {
                                    id.clone_into(&mut prefs.accent);
                                    "global".clone_into(&mut widget.tone);
                                    apply_tone = true;
                                    changed = true;
                                } else {
                                    id.clone_into(&mut widget.tone);
                                }
                            }
                        }
                    });
                    let mut opacity = false;
                    let mut scale = false;
                    let mut dim = false;
                    let mixed_opacity = selection == ALL && (1..ALL).any(|index| (app.overlay_layout.get(index).opacity - widget.opacity).abs() > f32::EPSILON);
                    let mixed_scale = selection == ALL && (1..ALL).any(|index| (app.overlay_layout.get(index).scale - widget.scale).abs() > f32::EPSILON);
                    for (name, value, range, mixed, apply) in [
                        ("Непрозрачность", &mut widget.opacity, 35.0..=100.0, mixed_opacity, &mut opacity),
                        ("Масштаб", &mut widget.scale, 70.0..=140.0, mixed_scale, &mut scale),
                        ("Затемнение игры", &mut widget.dim, 0.0..=75.0, false, &mut dim),
                    ] {
                        if selection != 0 && selection != ALL && name == "Затемнение игры"
                        {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let label = ui.add_sized([146., 30.], egui::Label::new(tr(ui,name)));
                            if name == "Непрозрачность" {
                                label.on_hover_text(tr(ui,"Ниже 85% для панели и 79% для виджетов системное размытие убирается, чтобы фон оставался прозрачным."));
                            }
                            ui.spacing_mut().slider_width = 180.;
                            let response = ui.add(egui::Slider::new(value, range).step_by(1.).show_value(false));
                            *apply = response.clicked() || response.changed();
                            if mixed && !*apply {
                                ui.label(tr(ui,"Разные")).on_hover_text(tr(ui,"У виджетов разные значения. Нажмите на шкалу, чтобы задать общее."));
                            } else {
                                ui.label(format!("{value:.0}%"));
                            }
                        });
                    }
                    if selection == ALL {
                        for index in 1..ALL {
                            let target = app.overlay_layout.edit(index);
                            if opacity {
                                target.opacity = widget.opacity;
                            }
                            if scale {
                                target.scale = widget.scale;
                            }
                            if apply_material {
                                target.material.clone_from(&widget.material);
                            }
                            if apply_theme {
                                target.theme.clone_from(&widget.theme);
                            }
                            if apply_tone {
                                target.tone.clone_from(&widget.tone);
                            }
                        }
                    }
                    *app.overlay_layout.edit(selection) = sample;
                    if selection == ALL || selection==0 {
                        ui.separator();
                        ui.horizontal(|ui|{
                            ui.label(tr(ui,"Раскладка"));
                            for slot in 0_u8..3 {
                                if ui.selectable_label(app.overlay_layout.slot==slot,format!("  {}  ",slot+1)).clicked() && app.overlay_layout.slot!=slot {
                                    app.overlay_layout.switch_slot(&mut prefs,slot);
                                    changed=true;
                                }
                            }
                        });
                        ui.checkbox(&mut app.overlay_layout.compact,tr(ui,"Только панель с быстрыми действиями"));
                    }
                    ui.small(tr(ui,"Изменения сохраняются автоматически."));
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(tr(ui,"Сбросить раскладку")).clicked() {
                    app.overlay_layout = OverlayLayout { slot:app.overlay_layout.slot, loaded: true, ..Default::default() };
                }
                if selection != ALL
                    && ui
                        .button(tr(ui,if selection == 0 {
                            "Сбросить панель"
                        } else {
                            "Сбросить виджет"
                        }))
                        .clicked()
                {
                    *app.overlay_layout.edit(selection) = OverlayLayout::default().get(selection).clone();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (bounds, _) = ui.allocate_exact_size(vec2(86., 38.), Sense::hover());
                    if Action::new("Готово", "")
                        .kind(Kind::Primary)
                        .draw(ui, bounds, c, "accept")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        });
    if result.should_close() || close {
        app.customizer = None;
    }
    if changed {
        out.push(UiCommand::UpdateSettings(Box::new(prefs)));
    }
}

pub fn render(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    if !app.overlay_layout.loaded {
        app.overlay_layout = OverlayLayout::from_settings(&state.settings);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape))
        && app.customizer.is_none()
        && app.player_dialog.is_none()
        && app.monitor_dialog.is_none()
        && app.hotkey_dialog.is_none()
        && !app.confirm_exit
        && !egui::Popup::is_any_open(ctx)
    {
        if app.overlay_page {
            app.overlay_page = false;
            ctx.request_repaint();
        } else {
            out.push(UiCommand::HideToTray);
            return;
        }
    }
    let old = app.overlay_layout.clone();
    if app.overlay_page {
        app.overlay_drag = None;
        settings_page(app, ctx, state, out);
    } else {
        widgets(app, ctx, state, out);
        edit_widget(app, ctx, state, out);
        if app.overlay_page {
            ctx.request_repaint();
        }
    }
    if let Some(UiCommand::UpdateSettings(cfg)) =
        out.iter_mut().rev().find(|cmd| matches!(cmd, UiCommand::UpdateSettings(_)))
    {
        app.overlay_layout.follow_defaults(
            cfg.theme != state.settings.theme,
            cfg.accent != state.settings.accent,
        );
    }
    if app.overlay_layout != old {
        if let Some(UiCommand::UpdateSettings(cfg)) =
            out.iter_mut().rev().find(|cmd| matches!(cmd, UiCommand::UpdateSettings(_)))
        {
            app.overlay_layout.persist(cfg);
        } else {
            let mut cfg = state.settings.clone();
            app.overlay_layout.persist(&mut cfg);
            out.push(UiCommand::UpdateSettings(Box::new(cfg)));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlay_slots_keep_distinct_positions_and_compact_mode() {
        let mut prefs = Settings::default();
        let mut l = OverlayLayout::from_settings(&prefs);
        l.capture.x = Some(0.25);
        l.switch_slot(&mut prefs, 1);
        assert_eq!(l.capture.x, None);
        l.compact = true;
        l.switch_slot(&mut prefs, 0);
        assert_eq!(l.capture.x, Some(0.25));
        assert!(!l.compact);
        let mut restored = OverlayLayout::from_settings(&prefs);
        restored.switch_slot(&mut prefs, 1);
        assert!(restored.compact);
    }
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, RawInput};

    #[test]
    fn widget_edge_covers_the_inset_blur_but_follows_the_opacity_slider() {
        let rect = Rect::from_min_size(pos2(2., 2.), vec2(372., 317.));
        for scale in [0.7, 1., 1.29, 1.4, 2.8] {
            for (opacity, blur) in [(CARD_OPACITY, true), (45., false)] {
                let ctx = Context::default();
                let w = Widget { opacity, ..Widget::default() };
                let frame = ctx.run_ui(RawInput::default(), |ui| {
                    draw_panel(ui, rect, &w, colors("glass", "blue"), false, blur, scale);
                });
                let mut covered = false;
                for item in &frame.shapes {
                    if let egui::Shape::Mesh(mesh) = &item.shape {
                        assert!(mesh.is_valid());
                        for v in &mesh.vertices {
                            if !blur {
                                assert!(v.color.a() <= 116);
                            }
                            let distance = (rect.right() - v.pos.x) * scale;
                            let inset = ((22. * scale).round() * 0.3).ceil();
                            covered |=
                                v.color.a() == 255 && distance >= inset && distance <= inset + 3.;
                        }
                    }
                }
                assert_eq!(covered, blur);
                frame.drop_without_applying_deltas();
            }
        }
    }

    fn frame(
        ctx: &Context,
        app: &mut VoidUi,
        events: Vec<Event>,
    ) -> (Vec<UiCommand>, Vec<[i32; 5]>) {
        let state = UiState { overlay: true, ..Default::default() };
        let mut result = (Vec::new(), Vec::new());
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            result = (app.render(ui, &state), app.overlay_regions(ctx));
        })
        .drop_without_applying_deltas();
        assert!(
            !result
                .0
                .iter()
                .any(|cmd| matches!(cmd, UiCommand::SetOverlay(_) | UiCommand::HideToTray))
        );
        result
    }

    fn click(ctx: &Context, app: &mut VoidUi, pos: Pos2) -> Vec<UiCommand> {
        let press = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        for _ in 0..3 {
            frame(ctx, app, vec![]);
        }
        frame(ctx, app, vec![Event::PointerMoved(pos)]);
        frame(ctx, app, vec![press(true)]);
        frame(ctx, app, vec![press(false)]).0
    }

    fn escape(ctx: &Context, app: &mut VoidUi) -> Vec<UiCommand> {
        let key = |pressed| Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            repeat: false,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, app, vec![key(true), key(false)]).0
    }

    #[test]
    fn gear_tabs_source_popup_and_hotkey_dialog_stay_inside_overlay() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        app.overlay_layout = OverlayLayout { loaded: true, animate: false, ..Default::default() };
        click(&ctx, &mut app, pos2(1151., 54.));
        assert!(app.overlay_page);
        assert_eq!(app.tab, Tab::Home);
        click(&ctx, &mut app, pos2(760., 280.));
        let _ = frame(&ctx, &mut app, vec![]);
        let (_, regions) = frame(&ctx, &mut app, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        assert!(regions.len() >= 2, "{regions:?}");
        escape(&ctx, &mut app);
        assert!(app.overlay_page);
        assert!(!egui::Popup::is_any_open(&ctx));
        for (i, (tab, _, _)) in PAGES.iter().enumerate() {
            let x = (f32::from(u16::try_from(i).unwrap()) + 0.5)
                .mul_add(862. / f32::from(u16::try_from(PAGES.len()).unwrap()), 522.);
            click(&ctx, &mut app, pos2(x, 201.));
            assert_eq!(app.tab, *tab);
            assert!(app.overlay_page);
            if *tab == Tab::Hotkeys {
                let cmds = click(&ctx, &mut app, pos2(850., 404.));
                assert!(cmds.iter().any(|cmd| matches!(cmd, UiCommand::SetEditingHotkeys(true))));
                for _ in 0..3 {
                    frame(&ctx, &mut app, vec![]);
                }
                let cmds = escape(&ctx, &mut app);
                assert!(cmds.iter().any(|cmd| matches!(cmd, UiCommand::SetEditingHotkeys(false))));
                assert!(app.overlay_page && app.hotkey_dialog.is_none());
            }
        }
        escape(&ctx, &mut app);
        assert!(!app.overlay_page);
        for _ in 0..3 {
            frame(&ctx, &mut app, vec![]);
        }
        click(&ctx, &mut app, pos2(1670., 330.));
        assert!(app.overlay_page && app.tab == Tab::Gallery);
        click(&ctx, &mut app, pos2(1410., 201.));
        assert!(!app.overlay_page);
    }

    #[test]
    fn page_drag_persists_fractional_position_without_moving_widgets() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        app.open_overlay_page(Tab::Quality);
        for _ in 0..3 {
            frame(&ctx, &mut app, vec![]);
        }
        let start = pos2(503., 201.);
        let target = start + vec2(100., 50.);
        let action = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(&ctx, &mut app, vec![Event::PointerMoved(start)]);
        frame(&ctx, &mut app, vec![action(start, true)]);
        let (cmds, _) = frame(&ctx, &mut app, vec![Event::PointerMoved(target)]);
        frame(&ctx, &mut app, vec![action(target, false)]);
        let (_, areas) = frame(&ctx, &mut app, vec![]);
        let config = cmds
            .iter()
            .find_map(|cmd| match cmd {
                UiCommand::UpdateSettings(config) => Some(config),
                _ => None,
            })
            .expect("drag should persist the page position");
        let restored = OverlayLayout::from_settings(config);
        assert_eq!(restored, app.overlay_layout);
        assert_eq!(restored.capture, Widget::default());
        assert!(
            areas.iter().any(|r| (r[0] - 580).abs() <= 1 && (r[1] - 220).abs() <= 1),
            "{areas:?}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "this regression checks each stage of the same pointer gesture and the first frame after closing"
    )]
    fn scale_drag_replaces_old_overlay_surfaces_when_editor_closes() {
        for target in [0, 3, ALL] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            app.overlay_layout =
                OverlayLayout { loaded: true, animate: false, ..Default::default() };
            let inspect = |app: &mut VoidUi| {
                let mut surfaces = (Vec::new(), Vec::new());
                let output = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = app.render(ui, &UiState { overlay: true, ..Default::default() });
                        surfaces = app.overlay_surfaces(&ctx);
                    },
                );
                let mut slider = None;
                let mut bars = 0;
                for shape in &output.shapes {
                    if let egui::Shape::Text(t) = &shape.shape {
                        match t.galley.text() {
                            "Масштаб" => {
                                slider = Some(t.pos + vec2(230., t.galley.size().y / 2.));
                            }
                            "VOID" => bars += 1,
                            _ => {}
                        }
                    }
                }
                output.drop_without_applying_deltas();
                assert_eq!(bars, 1, "duplicate toolbar, target {target}");
                (surfaces, slider)
            };
            for _ in 0..4 {
                frame(&ctx, &mut app, vec![]);
            }
            let ((old, _), _) = inspect(&mut app);
            app.customizer = Some(target);
            for _ in 0..6 {
                frame(&ctx, &mut app, vec![]);
            }
            // The common editor can scroll. Bring the scale row into view.
            frame(&ctx, &mut app, vec![Event::PointerMoved(pos2(960., 540.))]);
            for _ in 0..22 {
                frame(
                    &ctx,
                    &mut app,
                    vec![Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0., -10.),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                        modifiers: Modifiers::NONE,
                    }],
                );
            }
            frame(&ctx, &mut app, vec![Event::PointerGone]);
            for _ in 0..30 {
                frame(&ctx, &mut app, vec![]);
            }
            let ((open, _), slider) = inspect(&mut app);
            assert_eq!(open.len(), 6, "{target} {open:?}");
            let start = slider.expect("visible scale slider");
            let end = start - vec2(115., 0.);
            let press = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            frame(&ctx, &mut app, vec![Event::PointerMoved(start)]);
            frame(&ctx, &mut app, vec![press(start, true)]);
            frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
            frame(&ctx, &mut app, vec![press(end, false)]);
            let scale = |i| if target == ALL || i == target { 0.7_f32 } else { 1. };
            for i in 0..ALL {
                let actual = app.overlay_layout.get(i).scale;
                assert!(
                    scale(i).mul_add(-100., actual).abs() < 0.001,
                    "target {target}, widget {i}, scale {actual}"
                );
            }
            escape(&ctx, &mut app);
            assert!(app.customizer.is_none());
            // Inspect the very first frame after Escape: area memory still
            // includes the editor until the end of this frame.
            let ((mask, panes), slider) = inspect(&mut app);
            assert!(slider.is_none());
            assert_eq!(mask.len(), 5, "target {target}: {mask:?}");
            assert!(panes.iter().all(|r| mask.contains(r)));
            let top = 1080. * 0.024;
            let work = 56_f32.mul_add(scale(0), top) + 14.;
            for i in 0..ALL {
                let w = if i == 0 { 544. } else { 372. } * scale(i);
                let h = HEIGHTS[i] * scale(i);
                let x = match i {
                    0 => 960. - w / 2.,
                    1 | 2 => 48.,
                    _ => 1872. - w,
                };
                let y = match i {
                    0 => top,
                    2 | 4 => HEIGHTS[i - 1].mul_add(scale(i - 1), work) + 14.,
                    _ => work,
                };
                let expected = [
                    x.floor(),
                    y.floor(),
                    (x + w).ceil(),
                    (y + h).ceil(),
                    (22. * scale(i)).round(),
                ];
                assert!(
                    mask.iter().any(|r| r
                        .iter()
                        .zip(expected)
                        .all(|(&v, e)| (f64::from(v) - f64::from(e)).abs() <= 1.)),
                    "target {target}, widget {i}: expected {expected:?} in {mask:?}"
                );
            }
            assert!(old.iter().any(|r| !mask.contains(r)));
            app.set_widget_blur(false);
            let ((plain, glass), _) = inspect(&mut app);
            assert_eq!(plain, mask);
            assert_eq!(glass, [] as [[i32; 5]; 0]);
        }
    }

    #[test]
    fn opacity_slider_removes_only_the_selected_acrylic_without_changing_clicks() {
        for target in [0, 3, ALL] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            app.overlay_layout =
                OverlayLayout { loaded: true, animate: false, ..Default::default() };
            app.customizer = Some(target);
            let run = |app: &mut VoidUi| {
                let mut surfaces = (Vec::new(), Vec::new());
                let output = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = app.render(ui, &UiState { overlay: true, ..Default::default() });
                        surfaces = app.overlay_surfaces(&ctx);
                    },
                );
                let pos = output.shapes.iter().find_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape
                        && t.galley.text() == "Непрозрачность"
                    {
                        return Some(t.pos + vec2(155., t.galley.size().y / 2.));
                    }
                    None
                });
                output.drop_without_applying_deltas();
                (surfaces, pos)
            };
            for _ in 0..32 {
                frame(&ctx, &mut app, vec![]);
            }
            let ((mask, initial), pos) = run(&mut app);
            assert_eq!(initial, mask);
            assert_eq!(mask.len(), 6);
            click(&ctx, &mut app, pos.expect("visible opacity slider"));
            let ((after, panes), _) = run(&mut app);
            assert_eq!(mask, after);
            assert_eq!(panes.len(), if target == ALL { 1 } else { 5 }, "target {target}");
            for i in 0..ALL {
                let low = target == ALL || i == target;
                assert_eq!(app.overlay_layout.get(i).opacity < 55., low);
            }
            app.customizer = None;
            let ((after, panes), _) = run(&mut app);
            assert_eq!(after.len(), 5);
            assert_eq!(panes.len(), if target == ALL { 0 } else { 4 });
        }
    }

    #[test]
    fn editor_blur_switch_toggles_effect_without_covering_the_game() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        app.overlay_layout = OverlayLayout { loaded: true, animate: false, ..Default::default() };
        for index in [0, ALL] {
            app.customizer = Some(index);
            for _ in 0..32 {
                frame(&ctx, &mut app, vec![]);
            }
            let (_, before) = frame(&ctx, &mut app, vec![]);
            assert_eq!(before.len(), 6);
            for expected in [false, true] {
                let output = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = app.render(ui, &UiState { overlay: true, ..Default::default() });
                    },
                );
                let pos = output
                    .shapes
                    .iter()
                    .find_map(|s| {
                        if let egui::Shape::Text(t) = &s.shape
                            && t.galley.text() == "Размытие только под виджетами"
                        {
                            return Some(t.pos + vec2(396., t.galley.size().y / 2.));
                        }
                        None
                    })
                    .expect("visible blur switch");
                output.drop_without_applying_deltas();
                let commands = click(&ctx, &mut app, pos);
                assert_eq!(app.widget_blur(), expected, "editor {index} at {pos:?}");
                assert!(commands.iter().any(|cmd| matches!(cmd, UiCommand::UpdateSettings(config)
                    if OverlayLayout::from_settings(config).widgets_only == expected)));
                let (_, after) = frame(&ctx, &mut app, vec![]);
                assert_eq!(before, after);
                assert!(after.iter().all(|rect| rect[4] > 0));
            }
        }
    }

    #[test]
    fn common_visibility_preserves_individual_widget_preferences() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        app.overlay_layout = OverlayLayout { loaded: true, animate: false, ..Default::default() };
        app.overlay_layout.audio.tone = "mint".into();
        app.overlay_layout.audio.scale = 134.;
        let original = app.overlay_layout.clone();
        click(&ctx, &mut app, pos2(1107., 54.));
        assert_eq!(app.customizer, Some(ALL));
        for _ in 0..4 {
            frame(&ctx, &mut app, vec![]);
        }
        let rect = ctx.memory(|m| m.area_rect(Id::unique("void-overlay-style"))).unwrap();
        for hidden in [true, false] {
            let label = if hidden { "Скрыть все" } else { "Показать все" };
            let output = ctx.run_ui(RawInput::default(), |ui| {
                let _ = app.render(ui, &UiState { overlay: true, ..Default::default() });
            });
            let center = output
                .shapes
                .iter()
                .find_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape
                        && t.galley.text() == label
                    {
                        return Some(t.pos + t.galley.size() * 0.5);
                    }
                    None
                })
                .expect("common visibility button should be visible");
            output.drop_without_applying_deltas();
            let cmds = click(&ctx, &mut app, center);
            assert!(
                cmds.iter().any(|cmd| matches!(cmd, UiCommand::UpdateSettings(_))),
                "{rect:?} {center:?} {cmds:?} {app:?}"
            );
            for k in 1..ALL {
                assert_eq!(app.overlay_layout.get(k).hidden, hidden);
            }
        }
        assert_eq!(app.overlay_layout, original);
    }
    fn mask_at(
        ctx: &Context,
        app: &mut VoidUi,
        state: &UiState,
        time: f64,
        scale: f32,
    ) -> Vec<[i32; 5]> {
        let mut rects = Vec::new();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.));
        let mut raw =
            RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        if let Some(info) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            info.native_pixels_per_point = Some(scale);
        }
        ctx.run_ui(raw, |root| {
            let _ = app.render(root, state);
            rects = app.overlay_regions(root.ctx());
        })
        .drop_without_applying_deltas();
        rects
    }

    #[test]
    fn opening_moves_the_regions_then_stops_and_preserves_layout() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let state = UiState { overlay: true, ..Default::default() };
        mask_at(&ctx, &mut app, &state, 0., 1.);
        let layout = app.overlay_layout.clone();
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.015, 1.).len(), 1);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.040, 1.).len(), 3);
        let start = mask_at(&ctx, &mut app, &state, 0.06, 1.);
        let middle = mask_at(&ctx, &mut app, &state, 0.11, 1.);
        let end = mask_at(&ctx, &mut app, &state, 0.24, 1.);
        assert_eq!(end.len(), 5, "{end:?}");
        assert_ne!(start, middle);
        assert_ne!(middle, end);
        assert_eq!(end, mask_at(&ctx, &mut app, &state, 2., 1.));
        // Header begins at 2.4% of screen height, so the top rounds down from 95.92.
        assert!(end.contains(&[48, 95, 420, 413, 22]), "{end:?}");
        assert!(end.iter().all(|&[x, y, r, b, _]| 960 < x || 960 >= r || 540 < y || 540 >= b));
        assert_eq!(app.overlay_layout, layout);
        app.reset_transient();
        mask_at(&ctx, &mut app, &state, 3., 1.);
        assert_eq!(start, mask_at(&ctx, &mut app, &state, 3.06, 1.));
    }

    #[test]
    fn dpi_hidden_widgets_editor_and_instant_open_use_the_same_mask() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let mut state = UiState { overlay: true, ..Default::default() };
        state.settings.other.insert(
            "overlayLayout".into(),
            serde_json::json!({
                "animate":false, "capture":{"scale":120}, "audio":{"hidden":true}
            }),
        );
        mask_at(&ctx, &mut app, &state, 0., 1.25);
        let fixed = mask_at(&ctx, &mut app, &state, 0.01, 1.25);
        assert_eq!(fixed.len(), 4, "{fixed:?}");
        assert!(fixed.contains(&[60, 119, 618, 596, 33]), "{fixed:?}");
        assert_eq!(fixed, mask_at(&ctx, &mut app, &state, 0.3, 1.25));
        app.customize_toolbar();
        mask_at(&ctx, &mut app, &state, 0.35, 1.25);
        let editor = mask_at(&ctx, &mut app, &state, 0.55, 1.25);
        assert_eq!(editor.len(), 5, "{editor:?}");
        assert!(editor.iter().any(|&[x, y, r, b, _]| x < 1200 && r > 1200 && y < 675 && b > 675));
        app.customizer = None;
        assert_eq!(fixed, mask_at(&ctx, &mut app, &state, 0.6, 1.25));
        app.set_widget_blur(false);
        app.overlay_layout.persist(&mut state.settings);
        assert_eq!(OverlayLayout::from_settings(&state.settings), app.overlay_layout);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.7, 1.25), fixed);
        app.set_widget_blur(true);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.8, 1.25), fixed);
        app.overlay_layout.toolbar.dim = 15.;
        let mut dimmed = fixed;
        dimmed.push([0, 0, 2400, 1350, 0]);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.9, 1.25), dimmed);
        app.set_widget_blur(false);
        assert_eq!(mask_at(&ctx, &mut app, &state, 1., 1.25), dimmed);
    }

    #[test]
    fn old_fullscreen_setting_disables_blur_without_enabling_dimmer() {
        let mut cfg = Settings::default();
        cfg.other.insert(
            "overlayLayout".into(),
            serde_json::json!({
                "widgetsOnly":false,"toolbar":{"dim":28,"opacity":84}
            }),
        );
        let mut layout = OverlayLayout::from_settings(&cfg);
        assert!(!layout.widgets_only);
        assert!(layout.toolbar.dim.abs() < f32::EPSILON);
        assert!((layout.toolbar.opacity - 84.).abs() < f32::EPSILON);
        layout.toolbar.dim = 23.;
        layout.persist(&mut cfg);
        assert_eq!(OverlayLayout::from_settings(&cfg), layout);
    }

    #[test]
    fn editor_theme_picker_updates_all_or_only_the_selected_widget() {
        for target in [ALL, 2] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            app.customizer = Some(target);
            let locate = |app: &mut VoidUi, text: &str| {
                for _ in 0..5 {
                    frame(&ctx, app, vec![]);
                }
                let output = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = app.render(ui, &UiState { overlay: true, ..Default::default() });
                    },
                );
                let pos = output
                    .shapes
                    .iter()
                    .find_map(|s| {
                        if let egui::Shape::Text(t) = &s.shape
                            && t.galley.text().starts_with(text)
                        {
                            Some(t.pos + t.galley.size() * 0.5)
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| panic!("missing {text}, target {target}"));
                output.drop_without_applying_deltas();
                pos
            };
            let combo = locate(&mut app, "Тема · ");
            click(&ctx, &mut app, combo);
            let oled = locate(&mut app, "OLED");
            let commands = click(&ctx, &mut app, oled);
            let saved = commands
                .iter()
                .find_map(|cmd| match cmd {
                    UiCommand::UpdateSettings(cfg) => Some(cfg),
                    _ => None,
                })
                .expect("theme selection should persist");
            let layout = OverlayLayout::from_settings(saved);
            assert_eq!(saved.theme == "oled", target == ALL);
            for i in 0..ALL {
                let c = overlay_colors(layout.get(i), saved);
                assert_eq!(c.bg == C::BLACK, target == ALL || target == i);
            }
        }
    }

    #[test]
    fn theme_and_accent_propagate_independently_of_widget_layout() {
        let mut cfg = Settings::default();
        let mut layout = OverlayLayout::from_settings(&cfg);
        layout.audio.theme = "light".into();
        layout.clips.tone = "rose".into();
        layout.capture.scale = 75.;
        layout.persist(&mut cfg);
        assert_eq!(overlay_colors(&layout.audio, &cfg).fg, theme::INK);
        assert_eq!(overlay_colors(&layout.clips, &cfg).accent, accent_color("rose"));
        cfg.accent = "blue".into();
        synchronize_palette(&mut cfg, false, true);
        let next = OverlayLayout::from_settings(&cfg);
        assert_eq!(overlay_colors(&next.audio, &cfg).fg, theme::INK);
        assert_eq!(overlay_colors(&next.clips, &cfg).accent, accent_color("blue"));
        cfg.theme = "oled".into();
        synchronize_palette(&mut cfg, true, false);
        let next = OverlayLayout::from_settings(&cfg);
        for i in 0..ALL {
            let c = overlay_colors(next.get(i), &cfg);
            assert_eq!(c.bg, C::BLACK);
            assert_eq!(c.accent, accent_color("blue"));
        }
        assert!((next.capture.scale - 75.).abs() < f32::EPSILON);
    }

    #[test]
    fn potato_temporarily_skips_blur_and_motion_without_rewriting_layout() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let mut state = UiState { overlay: true, ..Default::default() };
        let draw = |app: &mut VoidUi, state: &UiState| {
            let mut surfaces = (Vec::new(), Vec::new());
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                    ..Default::default()
                },
                |ui| {
                    let _ = app.render(ui, state);
                    surfaces = app.overlay_surfaces(&ctx);
                },
            )
            .drop_without_applying_deltas();
            surfaces
        };
        state.settings.potato = true;
        let _ = draw(&mut app, &state);
        let (mask, panes) = draw(&mut app, &state);
        assert_eq!(mask.len(), 5);
        assert_eq!(panes.len(), 0);
        let layout = app.overlay_layout.clone();
        state.settings.potato = false;
        for _ in 0..20 {
            let _ = draw(&mut app, &state);
        }
        assert_eq!(draw(&mut app, &state), (mask.clone(), mask));
        assert_eq!(layout, app.overlay_layout);
    }

    #[test]
    fn windows_10_overlay_keeps_its_shape_without_asking_for_a_backdrop() {
        let surfaces = |build| {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            let state = UiState {
                overlay: true,
                windows: void_core::WindowsBuild(build),
                ..Default::default()
            };
            let mut surfaces = (Vec::new(), Vec::new());
            for _ in 0..20 {
                ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = app.render(ui, &state);
                        surfaces = app.overlay_surfaces(&ctx);
                    },
                )
                .drop_without_applying_deltas();
            }
            assert!(app.widget_blur(), "the saved preference must survive");
            surfaces
        };
        let (mask, glass) = surfaces(26_100);
        assert_eq!(mask, glass);
        assert_eq!(surfaces(19_045), (mask, Vec::new()));
    }

    #[test]
    fn legacy_widget_positions_and_personal_style_survive() {
        let mut cfg = Settings::default();
        cfg.other.insert("overlayLayout".into(),serde_json::json!({"audio":{"x":110,"y":95,"tone":"mint","locked":true},"capture":{"scale":991,"opacity":2},"clips":{"hidden":true}}));
        let layout = OverlayLayout::from_settings(&cfg);
        assert!((layout.capture.scale - 140.).abs() < f32::EPSILON);
        assert!((layout.capture.opacity - 35.).abs() < f32::EPSILON);
        assert!(layout.clips.hidden && !layout.quality.hidden);
        assert!(layout.audio.locked);
        layout.persist(&mut cfg);
        assert_eq!(OverlayLayout::from_settings(&cfg), layout);
        let work = Rect::from_min_size(Pos2::ZERO, vec2(1060., 625.));
        assert_eq!(position(&layout.audio, 2, work, vec2(372., 234.), 330.), pos2(110., 95.));
    }

    #[test]
    fn recent_widget_scrolls_large_lists_and_clicks_after_dragging_header() {
        use egui::{
            Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, RawInput, TouchPhase,
        };
        for (size, scale) in [(vec2(800., 520.), 80.), (vec2(1920., 1080.), 130.)] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            let clips = (0..1_000)
                .map(|i| void_core::ClipInfo {
                    id: i.to_string(),
                    path: format!("{i}.mp4").into(),
                    name: format!("VOID_Clip_{i}.mp4"),
                    date: "2026-04-04T10:10:23+03:00".into(),
                    game: "deadlock.exe".into(),
                    duration: 45.,
                    size: 1_000,
                    marks: vec![10.],
                })
                .collect::<Vec<_>>();
            let mut state = UiState { overlay: true, clips: clips.into(), ..Default::default() };
            state.settings.other.insert("overlayLayout".into(),serde_json::json!({
                "animate":false,"clips":{"scale":scale},"audio":{"hidden":true},"quality":{"hidden":true},"capture":{"hidden":true}
            }));
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut frame = |events| {
                let mut commands = Vec::new();
                ctx.run_ui(
                    RawInput { screen_rect: Some(screen), events, ..Default::default() },
                    |ui| {
                        commands = app.render(ui, &state);
                    },
                )
                .drop_without_applying_deltas();
                assert!(
                    commands.iter().filter(|cmd| matches!(cmd, UiCommand::Thumbnail(_))).count()
                        <= 8
                );
                commands
            };
            for _ in 0..4 {
                frame(vec![]);
            }
            let initial = frame(vec![]);
            assert!(
                initial
                    .iter()
                    .any(|cmd| matches!(cmd,UiCommand::Thumbnail(p) if p.ends_with("0.mp4")))
            );
            let position = |p| {
                ctx.memory(|m| {
                    let layer = LayerId::new(Order::Middle, Id::unique(("void-widget", 3_usize)));
                    m.to_global.get(&layer).copied().unwrap_or_default() * p
                })
            };
            let press = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            let header = position(pos2(100., 24.));
            let moved = header + vec2(-45., 17.);
            frame(vec![Event::PointerMoved(header)]);
            frame(vec![press(header, true)]);
            frame(vec![Event::PointerMoved(moved)]);
            frame(vec![press(moved, false)]);
            frame(vec![]);
            assert!(position(pos2(100., 24.)).distance(header) > 20.);
            let row = position(pos2(130., 134.));
            frame(vec![Event::PointerMoved(row)]);
            for _ in 0..40 {
                frame(vec![Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., -5.),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                }]);
            }
            for _ in 0..20 {
                frame(vec![]);
            }
            let scrolled = frame(vec![]);
            assert!(
                scrolled
                    .iter()
                    .any(|cmd| matches!(cmd,UiCommand::Thumbnail(p) if p.ends_with("5.mp4"))),
                "{scrolled:?}"
            );
            frame(vec![press(row, true)]);
            let result = frame(vec![press(row, false)]);
            assert!(result.iter().any(|cmd|matches!(cmd,UiCommand::Player(crate::PlayerCommand::Open{path,at_secs})if *at_secs==0. && !path.ends_with("1.mp4"))),"{result:?}");
        }
    }

    #[test]
    fn game_to_desktop_resize_keeps_drag_and_blur_in_physical_pixels() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let mut state = UiState { overlay: true, ..Default::default() };
        state.settings.other.insert("overlayLayout".into(), serde_json::json!({"animate":false}));
        let mut paint = |size: Vec2, dpi: f32, events| {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size / dpi)),
                events,
                ..Default::default()
            };
            raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point =
                Some(dpi);
            let mut surfaces = (Vec::new(), Vec::new());
            ctx.run_ui(raw, |ui| {
                let _ = app.render(ui, &state);
                surfaces = app.overlay_surfaces(&ctx);
            })
            .drop_without_applying_deltas();
            surfaces
        };
        let game = vec2(1280., 960.);
        let desktop = vec2(1920., 1080.);
        for _ in 0..3 {
            paint(game, 1., vec![]);
        }
        let (game_regions, _) = paint(game, 1., vec![]);
        assert!(game_regions.iter().any(|r| r[0] == 32 && r[1] == 93));
        let mut frame = |events| paint(desktop, 1.25, events);
        frame(vec![]);
        let (areas, panes) = frame(vec![]);
        assert_eq!(areas, panes);
        assert!(areas.iter().any(|r| r[0] == 48 && r[1] == 113), "{areas:?}");
        assert!(areas.iter().any(|r| r[2] == 1872));
        let start = pos2(128., 112.);
        let end = start + vec2(100., 44.);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![press(start, true)]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![press(end, false)]);
        let (moved, glass) = frame(vec![]);
        assert_eq!(moved, glass);
        assert!(
            moved.iter().any(|r| (r[0] - 173).abs() <= 1 && (r[1] - 168).abs() <= 1),
            "{moved:?}"
        );
        assert!(!moved.iter().any(|r| r[0] == 48 && r[1] == 113));
    }

    #[test]
    fn overlay_receives_clicks_at_native_and_scaled_positions() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        for scale in [1., 1.3] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            let mut state = UiState { overlay: true, ..Default::default() };
            state.settings.other.insert(
                "overlayLayout".into(),
                serde_json::json!({"animate":false,"capture":{"scale":scale*100.}}),
            );
            state.status.replay = true;
            state.status.seconds = 10.;
            let mut actions = Vec::new();
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.));
            let mut frame = |events| {
                ctx.run_ui(
                    RawInput { screen_rect: Some(screen), events, ..Default::default() },
                    |ui| {
                        actions.extend(app.render(ui, &state));
                    },
                )
                .drop_without_applying_deltas();
            };
            for _ in 0..4 {
                frame(Vec::new());
            }
            let start = pos2(48., 96.);
            let key = start + vec2(130., 279.) * scale;
            let delta = vec2(115., 60.);
            let press = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            for step in 0..3 {
                let pos = match step {
                    0 => key,
                    1 => start + vec2(85., 24.) * scale,
                    _ => key + delta,
                };
                frame(vec![Event::PointerMoved(pos)]);
                frame(vec![press(pos, true)]);
                let end = if step == 1 { pos + delta } else { pos };
                frame(vec![Event::PointerMoved(end)]);
                frame(vec![press(end, false)]);
                frame(Vec::new());
                frame(Vec::new());
            }
            assert_eq!(
                actions
                    .iter()
                    .filter(|a| matches!(a, UiCommand::Capture(CaptureCommand::Clip)))
                    .count(),
                2,
                "scale={scale}, {actions:?}"
            );
            assert!(actions.iter().any(|a| matches!(a, UiCommand::UpdateSettings(_))));
        }
    }
}
