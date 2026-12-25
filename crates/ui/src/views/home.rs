//! Capture dashboard and shared capture controls for the overlay.
use crate::locale::tr;
use crate::{
    Tab, UiCommand, UiState, VoidUi,
    design::{self, Action, Kind, label},
    format_duration_hhmmss, format_duration_mmss,
    icons::icon,
    theme::{Colors, RED, colors},
};
use egui::{Align2, Color32 as C, Rect, Sense, Shape, Ui, pos2, vec2};
use void_core::{CaptureCommand as Cmd, Settings, Source};

const AUTO_LABEL: &str = "Автоопределение игры";

// Automatic selection is a preference, not a window ID. The mixer must exclude
// the same game PID that the capture selector displays.
pub(super) fn selected_source(state: &UiState) -> Option<&Source> {
    let id = if state.settings.source == Settings::AUTO_GAME {
        let live = state.live.as_ref()?;
        if !live.source.starts_with("w:") {
            return None;
        }
        &live.source
    } else {
        &state.settings.source
    };
    state.sources.iter().find(|src| src.id == *id)
}

fn source_menu(ui: &mut Ui, app: &mut VoidUi, state: &UiState, out: &mut Vec<UiCommand>) {
    let automatic = state.settings.source == Settings::AUTO_GAME;
    if ui
        .selectable_label(automatic, tr(ui, AUTO_LABEL))
        .on_hover_text(tr(ui, "Включите повтор. VOID дождётся игры и начнёт захват её окна."))
        .clicked()
    {
        let mut cfg = state.settings.clone();
        Settings::AUTO_GAME.clone_into(&mut cfg.source);
        cfg.auto = false;
        cfg.auto_exe.clear();
        if cfg.audio == "system" {
            "game".clone_into(&mut cfg.audio);
        }
        out.push(UiCommand::UpdateSettings(Box::new(cfg)));
        ui.close();
    }
    ui.separator();
    if state.sources.is_empty() {
        ui.weak(tr(ui, "Нет доступных окон. Обновите список."));
    }
    for monitor in [false, true] {
        if state.sources.iter().any(|config| config.monitor == monitor) {
            ui.small(tr(ui, if monitor { "Мониторы" } else { "Окна" }));
        }
        for src in state.sources.iter().filter(|config| config.monitor == monitor) {
            let title = if monitor { tr(ui, &src.name) } else { src.name.clone() };
            if ui
                .add(egui::Button::selectable(src.id == state.settings.source, &title).truncate())
                .on_hover_text(title)
                .clicked()
            {
                if monitor {
                    app.monitor_dialog = Some(src.clone());
                } else {
                    let mut config = state.settings.clone();
                    config.source.clone_from(&src.id);
                    if config.chat == src.pid {
                        config.chat = 0;
                    }
                    out.push(UiCommand::UpdateSettings(Box::new(config)));
                }
                ui.close();
            }
        }
    }
}

pub(crate) fn source(
    ui: &Ui,
    bounds: Rect,
    c: Colors,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
    compact: bool,
) {
    let button_x = bounds.right() - bounds.height() / 2.;
    let right = Rect::from_center_size(
        pos2(button_x, bounds.center().y),
        vec2(bounds.height(), bounds.height()),
    );
    if Action::new("", "refresh")
        .draw(ui, right, c, "refresh")
        .on_hover_text(tr(ui, "Обновить список окон и устройств"))
        .clicked()
    {
        out.push(UiCommand::Refresh);
    }
    let area = Rect::from_min_max(bounds.min, pos2(right.left() - 10., bounds.bottom()));
    let resp = design::hit(ui, area, "pick-source", true);
    let fg = if resp.hovered() { c.accent } else { c.fg };
    let selected = selected_source(state);
    let auto_name;
    let name = if state.settings.source == Settings::AUTO_GAME {
        auto_name = selected.map(|game| format!("{} · {}", tr(ui, "Авто"), game.name));
        auto_name.as_deref().unwrap_or(AUTO_LABEL)
    } else if let Some(src) = selected {
        &src.name
    } else if state.status.waiting && !state.status.active {
        "Ожидание источника повтора"
    } else if state.settings.source.is_empty() {
        "Выберите окно игры"
    } else {
        "Источник недоступен"
    };
    let glyph = area.left_center() + vec2(17., 0.);
    if compact {
        ui.painter().rect_filled(area, 10, C::from_black_alpha(34));
    } else {
        ui.painter().rect_filled(
            Rect::from_center_size(glyph, vec2(36., 36.)),
            10,
            c.accent.gamma_multiply(0.12),
        );
    }
    icon(
        ui.painter(),
        glyph,
        if selected.is_some_and(|config| config.monitor) { "screen" } else { "window" },
        18.,
        c.accent,
    );
    icon(ui.painter(), area.right_center() - vec2(14., 0.), "down", 18., c.sub);
    let mut name_box = area.shrink2(vec2(if compact { 35. } else { 48. }, 0.));
    if !compact {
        label(
            ui,
            name_box.left_center() - vec2(0., 11.),
            Align2::LEFT_CENTER,
            "Источник захвата",
            12.,
            false,
            c.sub,
        );
        name_box = name_box.translate(vec2(0., 8.));
    }
    let paint =
        if selected.is_some_and(|s| !s.monitor) { design::clipped_raw } else { design::clipped };
    paint(ui, name_box, name, if compact { 13. } else { 16. }, true, fg);
    egui::Popup::menu(&resp).width(area.width().max(320.)).show(|ui| {
        ui.set_max_width(area.width().max(320.));
        egui::ScrollArea::vertical()
            .max_height(300.)
            .show(ui, |ui| source_menu(ui, app, state, out));
    });
}

fn ribbon(ui: &Ui, bounds: Rect, accent: C) {
    let rect = Rect::from_min_max(
        bounds.right_top() - vec2(bounds.width() * 0.69, 0.),
        bounds.right_bottom() - vec2(0., bounds.height() * 0.31),
    );
    let map = |x, y| rect.min + vec2(rect.width() * x / 460., rect.height() * y / 180.);
    let painter = ui.painter().with_clip_rect(bounds.shrink(1.).intersect(ui.clip_rect()));
    let bezier = |points: [egui::Pos2; 4], t: f32| {
        let [start, first, second, join] = points;
        let step = 1. - t;
        start
            + (first - start) * (3. * step * step * t)
            + (second - start) * (3. * step * t * t)
            + (join - start) * t.powi(3)
    };
    for i in 0_u8..50 {
        let t = f32::from(i) / 49.;
        let start = map(-10., t.mul_add(95., 84.));
        let first = map(120., t.mul_add(126., 43.));
        let cc = map(160., t.mul_add(-152., 169.));
        let join = map(292., t.mul_add(-35., 112.));
        let last = map(388., t.mul_add(199., -49.));
        let end = map(478., t.mul_add(112., 30.));
        // Fade the lines into the card underneath the timer. The two Beziers
        // share a tangent, so there is no visible joint halfway through the wave.
        let mut mesh = egui::Mesh::default();
        let alpha = 0.55_f32.mul_add((1. - t).powi(2), 0.15);
        for step in 0_u16..=112 {
            let point = if step <= 58 {
                bezier([start, first, cc, join], f32::from(step) / 58.)
            } else {
                bezier([join, join + (join - cc), last, end], f32::from(step - 58) / 54.)
            };
            let relative = ((point.x - rect.left()) / rect.width()).clamp(0., 1.);
            let col = accent.gamma_multiply(alpha * (relative * 1.28).min(1.).powi(2));
            for (dy, color) in [(-1., C::TRANSPARENT), (0., col), (1., C::TRANSPARENT)] {
                mesh.colored_vertex(point + vec2(0., dy), color);
            }
            if step > 0 {
                let vertex = u32::from(step) * 3;
                for n in [vertex, vertex + 1] {
                    mesh.add_triangle(n - 3, n, n + 1);
                    mesh.add_triangle(n - 3, n + 1, n - 2);
                }
            }
        }
        painter.add(Shape::mesh(mesh));
    }
}

pub(crate) fn clip_action(ui: &Ui, r: Rect, c: Colors, state: &UiState, out: &mut Vec<UiCommand>) {
    let ready =
        state.status.replay && state.status.seconds > 0. && state.status.clip_cooldown_ms == 0;
    let wait = state.status.clip_cooldown_ms.div_ceil(1000);
    let title = if wait > 0 {
        format!("Ещё {wait} с")
    } else {
        "Сохранить клип".to_owned()
    };
    let resp = Action::new(&title, "")
        .kind(if ready { Kind::Primary } else { Kind::Disabled })
        .key(&state.settings.keys[0])
        .draw(ui, r, c, "save-clip");
    if ready && resp.clicked() {
        out.push(UiCommand::Capture(Cmd::Clip));
    }
    if !ready {
        resp.on_hover_text(tr(
            ui,
            if state.status.replay {
                "Дождитесь новых кадров"
            } else {
                "Включите мгновенный повтор"
            },
        ));
    }
}

pub(crate) fn record_actions(
    ui: &Ui,
    bounds: Rect,
    c: Colors,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let st = &state.status;
    if !st.recording && state.live.as_ref().unwrap_or(settings).potato {
        Action::new("Только клипы", "replay")
            .kind(Kind::Disabled)
            .draw(ui, bounds, c, "potato-only")
            .on_hover_text(tr(
                ui,
                "Для записи видео выключите Potato Mode в разделе «Видео и повтор».",
            ));
        return;
    }
    let mut button = bounds;
    if st.recording {
        let side_width = bounds.height().min(42.);
        let mut x = bounds.left();
        let mut group = ["record", "pause", "mark"];
        group.sort_by_key(|key| settings.order.iter().position(|k| k == key).unwrap_or(usize::MAX));
        for id in group {
            let width = if id == "record" {
                (-2_f32).mul_add(side_width + 8., bounds.width())
            } else {
                side_width
            };
            let side = Rect::from_min_size(pos2(x, bounds.top()), vec2(width, bounds.height()));
            x += width + 8.;
            let (glyph, action, key, desc) = match id {
                "record" => {
                    button = side;
                    continue;
                }
                "pause" => (
                    if st.paused { "play" } else { "pause" },
                    Cmd::Pause,
                    &settings.keys[2],
                    if st.paused { "Продолжить" } else { "Пауза" },
                ),
                _ => ("flag", Cmd::Mark, &settings.keys[3], "Добавить метку"),
            };
            let allowed = !(action == Cmd::Mark && st.paused);
            if Action::new("", glyph)
                .kind(if allowed { Kind::Normal } else { Kind::Disabled })
                .draw(ui, side, c, glyph)
                .on_hover_text(tr(ui, format!("{desc} · {key}")))
                .clicked()
                && allowed
            {
                out.push(UiCommand::Capture(action));
            }
        }
    }
    let act = if st.recording {
        Action::new("Завершить", "stop").kind(Kind::Danger)
    } else {
        Action::new("Начать запись", "record")
    };
    if act.key(&settings.keys[1]).draw(ui, button, c, "record").clicked() {
        out.push(UiCommand::Capture(Cmd::Record));
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "record and replay cards follow one shared adaptive layout and user-defined order"
)]
pub fn render(
    app: &mut VoidUi,
    ui: &mut Ui,
    state: &UiState,
    _accent: C,
    out: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let active = state.live.as_ref().unwrap_or(settings).effective_capture();
    let cfg = &active;
    let st = &state.status;
    let c = colors(&settings.theme, &settings.accent);
    let small = ui.ctx().content_rect().height() < 620. || ui.available_width() < 610.;
    let pad = if small { 18. } else { 24. };
    let (bounds, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), if small { 61. } else { 72. }),
        Sense::hover(),
    );
    design::shell(ui, bounds, c);
    let picker =
        Rect::from_center_size(bounds.center(), vec2((-2_f32).mul_add(pad, bounds.width()), 38.));
    source(ui, picker, c, app, state, out, false);
    ui.add_space(3.);
    for recording in [settings.primary == "record", settings.primary != "record"] {
        let height = match (recording, small) {
            (true, true) => 78.,
            (true, false) => 104.,
            (false, true) => 211.,
            _ => 272.,
        };
        let (bounds, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        design::shell(ui, bounds, c);
        let left = bounds.left() + pad;
        let right = bounds.right() - pad;
        let top = bounds.top() + if small { 27. } else { 38. };
        let font_size = if small { 16. } else { 18. };
        if recording {
            let side = settings.position == "left";
            let width = if st.recording { 295. } else { 192. };
            let start = if side { right - 159. } else { left };
            icon(
                ui.painter(),
                pos2(start + 11., top),
                "record",
                22.,
                if st.recording { RED } else { c.accent },
            );
            label(
                ui,
                pos2(start + 32., top),
                Align2::LEFT_CENTER,
                "Запись видео",
                font_size,
                true,
                c.fg,
            );
            label(
                ui,
                pos2(start + 32., top + if small { 23. } else { 28. }),
                Align2::LEFT_CENTER,
                &format_duration_hhmmss(st.elapsed),
                font_size,
                true,
                if st.recording { RED } else { c.sub },
            );
            let actions = Rect::from_center_size(
                pos2(if side { left + width / 2. } else { right - width / 2. }, bounds.center().y),
                vec2(width, if small { 40. } else { 44. }),
            );
            record_actions(ui, actions, c, state, out);
        } else {
            if settings.theme != "minimal" && !settings.potato {
                design::glass(ui, bounds, c.accent.gamma_multiply(0.08), C::TRANSPARENT, c.radius);
                ribbon(ui, bounds, c.accent);
            }
            icon(ui.painter(), pos2(left + 11., top), "replay", 22., c.accent);
            label(
                ui,
                pos2(left + 32., top),
                Align2::LEFT_CENTER,
                if st.waiting {
                    "Повтор · ожидание"
                } else {
                    "Мгновенный повтор"
                },
                font_size,
                true,
                c.fg,
            );
            if super::encoder::home_badge(ui, pos2(right, top), c, state) {
                app.tab = Tab::Quality;
            }
            let pos = pos2(left, bounds.top() + if small { 74. } else { 98. });
            let (filled, limit) = design::replay_progress(st.seconds, cfg.before);
            let timer = label(
                ui,
                pos,
                Align2::LEFT_CENTER,
                &format_duration_mmss(filled),
                if small { 38. } else { 46. },
                true,
                c.fg,
            );
            let duration = format_duration_mmss(limit);
            label(
                ui,
                pos2(timer.right() + 12., pos.y + 11.),
                Align2::LEFT_CENTER,
                &tr(ui, "из %duration% в буфере").replace("%duration%", &duration),
                14.,
                false,
                c.sub,
            );
            let progress = Rect::from_min_size(
                pos2(left, bounds.top() + if small { 106. } else { 139. }),
                vec2(right - left, 7.),
            );
            design::meter(
                ui,
                progress,
                design::fraction(filled / limit),
                80,
                c.accent,
                c.fg.gamma_multiply(0.14),
            );
            let bh = if small { 40. } else { 44. };
            let top_y = bounds.bottom() - if small { 83. } else { 102. };
            let left_x = if settings.position == "left" { left } else { right - 394. };
            let primary_button = Rect::from_min_size(pos2(left_x, top_y), vec2(184., bh));
            let secondary_button = Rect::from_min_size(pos2(left_x + 194., top_y), vec2(200., bh));
            let (primary_button, secondary_button) =
                if settings.order.iter().position(|k| k == "clip").unwrap_or(usize::MAX)
                    < settings.order.iter().position(|k| k == "replay").unwrap_or(usize::MAX)
                {
                    (secondary_button, primary_button)
                } else {
                    (primary_button, secondary_button)
                };
            let on = st.replay;
            if Action::new(
                if on {
                    "Выключить повтор"
                } else {
                    "Включить повтор"
                },
                "power",
            )
            .kind(if on { Kind::Normal } else { Kind::Primary })
            .draw(ui, primary_button, c, "replay")
            .on_hover_text(tr(
                ui,
                "VOID запомнит переключатель и возобновит повтор при следующем запуске.",
            ))
            .clicked()
            {
                out.push(UiCommand::Capture(Cmd::Replay));
            }
            clip_action(ui, secondary_button, c, state, out);
            let line = if st.waiting && !st.active && settings.source == Settings::AUTO_GAME {
                "Ждём игру. Когда она откроется, повтор начнётся автоматически.".to_owned()
            } else if st.waiting && !st.active {
                "Ждём прежний источник. Можно выбрать другой или выключить повтор.".to_owned()
            } else if st.waiting {
                "Повтор ждёт активности и продолжится автоматически.".to_owned()
            } else if on && super::encoder::cpu_fallback(state) {
                format!("Запись на CPU может снизить FPS игры. Клип · {}", settings.keys[0])
            } else if on {
                tr(ui, "Повтор включён. Клавиша %key% сохранит последние %seconds% с игры.")
                    .replace("%seconds%", &cfg.before.to_string())
                    .replace("%key%", &settings.keys[0])
            } else {
                "Повтор кодирует видео в фоне. При 30 кадрах в секунду нагрузка ниже.".to_owned()
            };
            design::clipped(
                ui,
                Rect::from_center_size(
                    pos2(bounds.center().x, bounds.bottom() - if small { 24. } else { 36. }),
                    vec2(right - left, 22.),
                ),
                &line,
                13.,
                false,
                c.sub,
            );
        }
        ui.add_space(3.);
    }
    let width = ui.available_width();
    let (bounds, _) = ui.allocate_exact_size(vec2(width, 34.), Sense::hover());
    let mut box1 = bounds;
    box1.max.x = bounds.left() + if small { 195. } else { 220. };
    let mut box2 = box1;
    box2.min.x = box1.right() + 6.;
    box2.max.x = box2.min.x + 160.;
    let mut box3 = bounds;
    box3.min.x = box2.right() + 6.;
    if Action::new(&format!("{}p{} · {} Мбит/с", cfg.height, cfg.fps, cfg.mbps), "tune")
        .kind(Kind::Ghost)
        .draw(ui, box1, c, "profile")
        .clicked()
    {
        app.tab = Tab::Quality;
    }
    let eco = settings.fps >= 60;
    if Action::new(
        if settings.potato {
            "Вернуть профиль"
        } else if eco {
            "Экономный · 1080p30"
        } else {
            "Обычный · 1080p60"
        },
        "",
    )
    .kind(Kind::Tinted)
    .draw(ui, box2, c, "fps")
    .clicked()
    {
        let mut next = settings.clone();
        if next.potato {
            next.potato = false;
        } else {
            next.fps = if eco { 30 } else { 60 };
            next.height = 1080;
            next.width = 1920;
            if next.fast_nvenc && next.mbps == 25 {
                next.mbps = 20;
            }
            next.fast_nvenc = false;
        }
        out.push(UiCommand::UpdateSettings(Box::new(next)));
    }
    let mut audio = match cfg.audio.as_str() {
        "game" if st.game_lost => "Без звука",
        "game" => "Звук игры",
        "system" => "Звук Windows",
        _ => "Без звука",
    }
    .to_owned();
    if !st.mic_lost && settings.live_mic_enabled(cfg) {
        audio.push_str(" + микрофон");
    }
    if cfg.audio == "game" && cfg.chat != 0 {
        audio.push_str(" + чат");
    }
    if Action::new(&audio, "wave")
        .kind(Kind::Ghost)
        .draw(ui, box3, c, "mixer")
        .on_hover_text(tr(ui, &audio))
        .clicked()
    {
        app.tab = Tab::Audio;
        out.push(UiCommand::Refresh);
    }
    if st.drops > 0 {
        let busy = st.drops.saturating_sub(st.resize_drops);
        let text = if busy > 0 {
            "Кодировщик пропускал кадры. Если видео дёргается, попробуйте «Лёгкий 60»."
        } else {
            "Кадры пропущены при смене разрешения. Это возможно при Alt+Tab."
        };
        ui.colored_label(c.sub,tr(ui,text))
            .on_hover_text(tr(ui,format!("За сеанс пропущено {} кадров. Смена размера — {}, нагрузка на кодировщик — {}. Это не счётчик FPS игры.",st.drops,st.resize_drops,busy)));
    }
    if state.free_bytes.is_some_and(|b| b < 2_147_483_648) {
        ui.colored_label(RED, tr(ui, "На диске осталось менее 2 ГБ."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    #[test]
    fn game_detection_is_available_before_a_game_opens_and_follows_the_live_window() {
        for (compact, audio, expected) in [(false, "system", "game"), (true, "off", "off")] {
            let ctx = Context::default();
            crate::theme::windows_fonts(&ctx);
            crate::theme::apply_theme(&ctx, "glass", "violet");
            let mut app = VoidUi::new();
            let mut state = UiState::default();
            state.settings.audio = audio.into();
            state.settings.auto = true;
            state.settings.auto_exe = "previous.exe".into();
            let bounds = Rect::from_min_size(
                pos2(20., 25.),
                if compact { vec2(336., 36.) } else { vec2(540., 38.) },
            );
            let mut frame = |state: &UiState, events, find: &str| {
                let mut commands = Vec::new();
                let output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                    source(
                        ui,
                        bounds,
                        colors("glass", "violet"),
                        &mut app,
                        state,
                        &mut commands,
                        compact,
                    );
                });
                let pos = output.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == find && !t.galley.elided => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                });
                output.drop_without_applying_deltas();
                (commands, pos)
            };
            let mut click = |pos: Pos2| {
                let button = |pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                };
                frame(&state, vec![], "");
                frame(&state, vec![Event::PointerMoved(pos)], "");
                frame(&state, vec![button(true)], "");
                let (commands, _) = frame(&state, vec![button(false)], "");
                frame(&state, vec![], "");
                (commands, frame(&state, vec![], AUTO_LABEL).1)
            };
            let (_, entry) = click(bounds.center());
            let (commands, _) = click(entry.expect("automatic choice in the source menu"));
            let [UiCommand::UpdateSettings(cfg)] = commands.as_slice() else {
                panic!("{commands:?}");
            };
            assert_eq!(cfg.source, Settings::AUTO_GAME);
            assert!(!cfg.auto && cfg.auto_exe.is_empty());
            assert_eq!(cfg.audio, expected);
            state.settings.clone_from(cfg);
            state.status.waiting = true;
            state.status.replay = true;
            assert!(frame(&state, vec![], AUTO_LABEL).1.is_some());
            state.sources.push(Source {
                id: "w:15:9".into(),
                pid: 15,
                hwnd: 9,
                name: "Deadlock".into(),
                exe: "deadlock.exe".into(),
                path: "C:\\Games\\deadlock.exe".into(),
                monitor: false,
            });
            state.live = Some(Settings { source: "w:15:9".into(), ..state.settings.clone() });
            state.status.waiting = false;
            state.status.active = true;
            assert_eq!(selected_source(&state).map(|s| s.pid), Some(15));
            assert!(frame(&state, vec![], "Авто · Deadlock").1.is_some());
        }
    }
}
