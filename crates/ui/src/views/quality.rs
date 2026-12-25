//! Video presets and recording settings. The host owns folder selection and
//! approval of the executable used for automatic recording.

use super::encoder;
use crate::locale::tr;
use egui::{
    Align, Button, ComboBox, Label, Layout, RichText, Slider, Stroke, TextWrapMode, Ui, vec2,
};
use std::ops::RangeInclusive;
use void_core::Settings;

use crate::{
    UiCommand, UiState,
    design::{card, toggle},
    format_bytes,
    theme::{self, Colors},
};

pub(super) fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(tr(ui, text)).monospace().size(16.0));
}

pub(super) fn hint(ui: &mut Ui, c: Colors, text: &str) {
    ui.label(RichText::new(tr(ui, text)).size(13.).color(c.sub));
}

pub(super) fn choice(
    ui: &mut Ui,
    c: Colors,
    text: &str,
    selected: bool,
    width: f32,
    height: f32,
) -> bool {
    let color = if selected { c.accent } else { c.fg };
    let mut b = Button::new(RichText::new(tr(ui, text)).monospace().size(14.).color(color))
        .min_size(vec2(width, height))
        .corner_radius(11);
    if selected {
        b = b.fill(c.accent.gamma_multiply(0.13)).stroke(Stroke::new(1., c.accent));
    }
    ui.add(b).clicked()
}

// Constrain both halves. A long executable name, device or path should never
// push controls past the right edge of a narrow viewport.
pub(super) fn row(
    ui: &mut Ui,
    width: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        let left_width = (ui.available_width() - width - ui.spacing().item_spacing.x).max(1.);
        let left_rect = ui
            .allocate_ui_with_layout(vec2(left_width, 19.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left_width);
                ui.spacing_mut().item_spacing.y = 3.;
                left(ui);
            })
            .response
            .rect;
        let height = (left_rect.height() + 10.).max(36.);
        ui.allocate_ui_with_layout(
            vec2(width, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(width);
                right(ui);
            },
        );
    });
}

pub(super) fn field(ui: &mut Ui, c: Colors, id: &str, text: &str, body: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.weak_bg_fill = c.field;
        ui.visuals_mut().widgets.inactive.bg_fill = c.field;
        ui.spacing_mut().button_padding = vec2(10., 7.);
        ui.spacing_mut().interact_size.y = 36.;
        ComboBox::from_id_salt(id)
            .width(ui.available_width())
            .truncate()
            .selected_text(RichText::new(text).family(egui::FontFamily::Proportional).size(14.))
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                ui.spacing_mut().item_spacing.y = 3.;
                body(ui);
            })
            .response
            .on_hover_text(text);
    });
}

pub(super) fn range<N: egui::emath::Numeric + std::fmt::Display>(
    ui: &mut Ui,
    c: Colors,
    value: &mut N,
    bounds: RangeInclusive<N>,
    unit: &str,
    label_width: f32,
) -> bool {
    let changed = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 19.;
            ui.spacing_mut().slider_rail_height = 4.;
            ui.spacing_mut().slider_width =
                (ui.available_width() - label_width - ui.spacing().item_spacing.x).max(50.);
            let v = ui.visuals_mut();
            v.selection.bg_fill = c.accent;
            v.widgets.inactive.bg_fill = theme::mix(c.bg, c.fg, 0.038);
            v.widgets.inactive.fg_stroke = Stroke::new(3., c.accent);
            v.widgets.hovered.bg_fill = c.accent;
            v.widgets.hovered.fg_stroke = Stroke::new(1., c.accent);
            v.widgets.active = v.widgets.hovered;
            ui.add(
                Slider::new(value, bounds).show_value(false).trailing_fill(true).smart_aim(false),
            )
            .changed()
        })
        .inner;
    ui.add_sized(
        [label_width, 22.],
        Label::new(RichText::new(tr(ui, format!("{value}{unit}"))).color(c.accent))
            .halign(Align::Max),
    );
    changed
}

const fn choose_video(cfg: &mut Settings, fps: i32, fast: bool) {
    cfg.potato = false;
    cfg.width = 1920;
    cfg.height = 1080;
    cfg.fps = fps;
    if fast {
        cfg.mbps = 25;
    } else if cfg.fast_nvenc && cfg.mbps == 25 {
        cfg.mbps = 20;
    }
    cfg.fast_nvenc = fast;
}

const fn profile(cfg: &mut Settings) {
    choose_video(cfg, 60, false);
    cfg.mbps = 20;
    cfg.bitrates = [320, 128, 192];
    cfg.before = 30;
}

// Nominal decimal GB/h. At 1 kbit/s the payload grows by 450000 bytes/h.
fn per_hour(cfg: &Settings) -> String {
    let [mix, mic, chat] = cfg.bitrates;
    let mut kbps = i64::from(cfg.mbps) * 1000;
    if cfg.audio != "off" {
        kbps += i64::from(mix);
        if cfg.separate {
            kbps += i64::from(mix);
            if !cfg.mic.is_empty() {
                kbps += i64::from(mic);
            }
            if cfg.audio == "game" && cfg.chat != 0 {
                kbps += i64::from(chat);
            }
        }
    }
    let tenths = (kbps * 45 + 5000) / 10000;
    format!("{},{} ГБ/ч", tenths / 10, tenths % 10)
}

fn buffer_size(cfg: &Settings) -> String {
    let bytes = void_core::history_bytes(cfg.mbps, cfg.before);
    format!("Буфер повтора · {} ОЗУ", format_bytes(bytes as u64))
}

fn modes(ui: &mut Ui, c: Colors, cfg: &mut Settings) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let width = 3.0_f32.mul_add(-ui.spacing().item_spacing.x, ui.available_width()) / 4.;
        for (name, mbps, fast) in [
            ("Potato", 8, true),
            ("Баланс", 20, false),
            ("Качество", 35, false),
            ("Лёгкий 60", 25, true),
        ] {
            let potato = mbps == 8;
            let selected = if potato {
                cfg.potato
            } else {
                !cfg.potato
                    && cfg.height == 1080
                    && cfg.fps == 60
                    && cfg.fast_nvenc == fast
                    && cfg.mbps == mbps
            };
            let size = if potato { "720p30" } else { "1080p60" };
            if choice(ui, c, &format!("{name}\n{size}"), selected, width, 54.) {
                if potato {
                    cfg.potato = !cfg.potato;
                } else {
                    choose_video(cfg, 60, fast);
                    cfg.mbps = mbps;
                }
                changed = true;
            }
        }
    });
    let text = if cfg.potato {
        "Только клипы · 8 Мбит/с. Анимации, размытие и автозапись выключены. Нажмите Potato ещё раз для возврата."
    } else {
        "Баланс · 20 Мбит/с. Качество · 35 Мбит/с. Лёгкий 60 · ускоренное кодирование при 25 Мбит/с."
    };
    hint(ui, c, text);
    changed
}

fn video_controls(ui: &mut Ui, c: Colors, cfg: &mut Settings, changed: &mut bool, state: &UiState) {
    title(ui, "Параметры видео");
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 8.;
        let w = (ui.available_width() * 0.43).min(260.);
        row(
            ui,
            w,
            |ui| {
                ui.label(RichText::new(tr(ui, "Разрешение")).monospace());
            },
            |ui| {
                field(ui, c, "resolution", &format!("{} × {}", cfg.width, cfg.height), |ui| {
                    for (w, h) in [(1920, 1080), (1280, 720)] {
                        if ui.selectable_label(cfg.height == h, format!("{w} × {h}")).clicked() {
                            cfg.width = w;
                            cfg.height = h;
                            *changed = true;
                        }
                    }
                });
            },
        );
        ui.separator();
        row(
            ui,
            w,
            |ui| {
                ui.label(RichText::new(tr(ui, "Частота кадров")).monospace());
            },
            |ui| {
                field(ui, c, "fps", &tr(ui, format!("{} кадр/с", cfg.fps)), |ui| {
                    for fps in [120, 60, 30] {
                        *changed |= ui
                            .selectable_value(&mut cfg.fps, fps, tr(ui, format!("{fps} кадр/с")))
                            .changed();
                    }
                });
            },
        );
        ui.separator();
        row(
            ui,
            ui.available_width() * 0.55,
            |ui| {
                ui.label(RichText::new(tr(ui, "Битрейт видео")).monospace());
            },
            |ui| {
                *changed |= range(ui, c, &mut cfg.mbps, 5..=80, " Мбит/с", 85.);
            },
        );
        ui.separator();
        row(
            ui,
            43.,
            |ui| {
                ui.label(RichText::new(tr(ui, "Ускоренное кодирование")).monospace());
                hint(
                    ui,
                    c,
                    &format!(
                        "{} · {} вместо {}. Битрейт и разрешение сохраняются.",
                        cfg.encoder.label(),
                        cfg.encoder.preset(true),
                        cfg.encoder.preset(false)
                    ),
                );
            },
            |ui| {
                *changed |= toggle(ui, &mut cfg.fast_nvenc, c.accent);
            },
        );
        ui.separator();
        let app =
            state.sources.iter().find(|s| s.id == cfg.source && !s.monitor && !s.path.is_empty());
        let automatic = cfg.source == Settings::AUTO_GAME;
        let enabled = !automatic && (cfg.auto || app.is_some());
        let auto = if automatic {
            "Для автозаписи видео выберите конкретное окно игры в разделе «Захват».".into()
        } else if enabled {
            let exe = app.map_or(&cfg.auto_exe, |s| &s.exe);
            tr(ui, "Начинать запись при запуске %exe%, пока VOID открыт.").replace("%exe%", exe)
        } else {
            "Сначала выберите окно игры в разделе «Захват».".into()
        };
        row(
            ui,
            43.,
            |ui| {
                ui.label(RichText::new(tr(ui, "Автозапись игры")).monospace());
                hint(ui, c, &auto);
            },
            |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    *changed |= toggle(ui, &mut cfg.auto, c.accent);
                });
            },
        );
    });
}

fn format_choice(ui: &mut Ui, c: Colors, cfg: &mut Settings) -> bool {
    let mut changed = false;
    ui.add_space(8.);
    title(ui, "Формат файла");
    card(ui, c, |ui| {
        ui.horizontal(|ui| {
            let width = (-3_f32).mul_add(ui.spacing().item_spacing.x, ui.available_width()) / 4.;
            for (id, name) in [("mp4", "MP4"), ("mkv", "MKV"), ("mov", "MOV"), ("webm", "WebM")] {
                if choice(ui, c, name, cfg.format == id, width, 36.) && cfg.format != id {
                    id.clone_into(&mut cfg.format);
                    changed = true;
                }
            }
        });
        hint(
            ui,
            c,
            match cfg.format.as_str() {
                "webm" => {
                    "VP9 и Opus. После сохранения VOID конвертирует видео в фоне. Это займёт время и дополнительно нагрузит процессор."
                }
                "mkv" | "mov" => "Видео H.264 и звук AAC сохраняются без повторного кодирования.",
                _ => "H.264 и AAC. Быстрое сохранение без конвертации.",
            },
        );
    });
    changed
}

fn advanced(ui: &mut Ui, state: &UiState, c: Colors, cfg: &mut Settings, changed: &mut bool) {
    ui.add_space(5.);
    egui::CollapsingHeader::new(tr(ui, "Дополнительно · кодировщик и параметры видео"))
        .id_salt("advanced-video")
        .show_unindented(ui, |ui| {
            *changed |= encoder::picker(ui, c, state, cfg);
            if !cfg.potato {
                video_controls(ui, c, cfg, changed, state);
                if ui
                    .button(tr(ui, "Стандартные параметры · 1080p60, 20 Мбит/с, 30 с"))
                    .on_hover_text(tr(
                        ui,
                        "Также вернёт исходные битрейты звука. Профили игр останутся.",
                    ))
                    .clicked()
                {
                    profile(cfg);
                    *changed = true;
                }
            }
        });
}

fn capture_border(ui: &mut Ui, c: Colors, state: &UiState, commands: &mut Vec<UiCommand>) {
    title(ui, "Рамка захвата");
    card(ui, c, |ui| {
        if !state.windows.borderless_capture() {
            hint(
                ui,
                c,
                "Эта версия Windows показывает жёлтую рамку при записи окна и рабочего стола. Чтобы записать полноэкранную игру без рамки, выберите монитор.",
            );
            return;
        }
        row(
            ui,
            128.,
            |ui| {
                ui.label(tr(ui, "Захват без жёлтой рамки"));
                hint(
                    ui,
                    c,
                    "VOID запрашивает режим без рамки для каждого сеанса. Если Windows требует разрешение, предоставьте его и перезапустите захват.",
                );
            },
            |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(128., 36.), egui::Sense::hover());
                if crate::design::Action::new("Разрешить", "video")
                    .draw(ui, rect, c, "border-permission")
                    .clicked()
                {
                    commands.push(UiCommand::AllowBorderless);
                }
            },
        );
    });
}

pub fn render(ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let mut cfg = state.settings.clone();
    let c = theme::colors(&cfg.theme, &cfg.accent);
    let mut changed = modes(ui, c, &mut cfg);
    advanced(ui, state, c, &mut cfg, &mut changed);
    ui.add_space(6.);
    changed |= super::games::render(ui, state, c, &mut cfg, commands);
    changed |= format_choice(ui, c, &mut cfg);
    ui.add_space(8.);
    title(ui, "Мгновенный повтор");
    card(ui, c, |ui| {
        row(
            ui,
            ui.available_width() * 0.55,
            |ui| {
                ui.label(RichText::new(tr(ui, "Длительность клипа")).monospace());
            },
            |ui| {
                changed |= range(ui, c, &mut cfg.before, 1..=90, " с", 61.);
            },
        );
        hint(ui, c, &buffer_size(&cfg.effective_capture()));
    });
    hint(
        ui,
        c,
        "При долгом простое повтор ждёт активности и продолжает работу автоматически. Для следующего клипа нужно до 3 секунд нового видео.",
    );
    ui.add_space(8.);
    capture_border(ui, c, state, commands);
    ui.add_space(8.);
    title(ui, "Папка записей");
    card(ui, c, |ui| {
        row(
            ui,
            116.,
            |ui| {
                ui.add(Label::new(&cfg.dir).truncate()).on_hover_text(&cfg.dir);
                let mut space = per_hour(&cfg.effective_capture());
                if crate::locale::language(ui.ctx()) != void_core::locale::Language::Russian {
                    space = space.replace(',', ".");
                }
                if let Some(free) = state.free_bytes {
                    space.push_str(" · Свободно ");
                    space.push_str(&format_bytes(free));
                }
                hint(ui, c, &space);
            },
            |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(116., 36.), egui::Sense::hover());
                if crate::design::Action::new("Изменить", "folder")
                    .draw(ui, rect, c, "choose-directory")
                    .clicked()
                {
                    commands.push(UiCommand::PickFolder);
                }
            },
        );
    });
    hint(
        ui,
        c,
        if state.status.active {
            "Новая папка применяется со следующего сеанса. Текущий захват продолжит запись в прежнюю папку."
        } else {
            "VOID создаёт отдельную папку для каждой игры. Ранее записанные файлы остаются на своих местах."
        },
    );
    super::health::render(ui, state, c, commands);
    if changed {
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_tabs_fit_and_click_once_at_compact_and_standard_widths() {
        use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2};
        for width in [570., 690.] {
            for audio in [false, true] {
                let ctx = Context::default();
                theme::windows_fonts(&ctx);
                theme::apply_theme(&ctx, "void", "violet");
                let mut state = UiState::default();
                state.settings.dir =
                    "C:\\Videos\\".to_owned() + &"Папка с длинным названием ".repeat(7);
                state.settings.mic = "test".into();
                state.settings.separate = true;
                state.mics.push(void_core::MicDevice {
                    id: "test".into(),
                    name: "Microphone Maono ".repeat(12),
                });
                let pos = if audio { pos2(width / 2., 90.) } else { pos2(width * 7. / 8., 26.) };
                let click = |pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                };
                let mut commands = Vec::new();
                for events in
                    [vec![], vec![Event::PointerMoved(pos)], vec![click(true)], vec![click(false)]]
                {
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1400.))),
                        events,
                        ..RawInput::default()
                    };
                    ctx.run_ui(input, |ui| {
                        if audio {
                            crate::views::audio::render(ui, &state, &mut commands);
                        } else {
                            render(ui, &state, &mut commands);
                        }
                        let used = ui.min_rect().width();
                        assert!(used <= width + 1., "audio={audio}, used {used} of {width}");
                    })
                    .drop_without_applying_deltas();
                }
                assert!(
                    matches!(commands.as_slice(), [UiCommand::UpdateSettings(_)]),
                    "width={width} audio={audio}, {commands:?}"
                );
                if let Some(UiCommand::UpdateSettings(cfg)) = commands.first() {
                    if audio {
                        assert_eq!(cfg.bitrates, [192, 96, 128]);
                    } else {
                        assert!(cfg.fast_nvenc);
                        assert_eq!(cfg.mbps, 25);
                    }
                }
            }
        }
    }

    #[test]
    fn video_shortcuts_preserve_separate_audio_and_custom_recording_settings() {
        let mut cfg = Settings {
            encoder: void_core::Encoder::Amf,
            bitrates: [192, 96, 160],
            mic: "maono".into(),
            chat: 11,
            separate: true,
            before: 45,
            mbps: 35,
            height: 720,
            width: 1280,
            ..Settings::default()
        };
        choose_video(&mut cfg, 30, false);
        assert_eq!((cfg.width, cfg.height, cfg.fps, cfg.mbps), (1920, 1080, 30, 35));
        choose_video(&mut cfg, 60, true);
        assert!(cfg.fast_nvenc);
        assert_eq!((cfg.fps, cfg.mbps, cfg.before), (60, 25, 45));
        assert_eq!(cfg.bitrates, [192, 96, 160]);
        choose_video(&mut cfg, 60, false);
        assert_eq!(cfg.mbps, 20);
        profile(&mut cfg);
        assert_eq!(cfg.encoder, void_core::Encoder::Amf);
        cfg.potato = true;
        assert_eq!(cfg.effective_capture().encoder, cfg.encoder);
        assert_eq!(cfg.before, 30);
        assert!(cfg.separate);
        assert_eq!(per_hour(&cfg), "9,4 ГБ/ч");
        cfg.separate = false;
        assert_eq!(per_hour(&cfg), "9,1 ГБ/ч");
        cfg.audio = "off".into();
        assert_eq!(per_hour(&cfg), "9,0 ГБ/ч");
        assert_eq!(buffer_size(&cfg), "Буфер повтора · 83.9 МБ ОЗУ");
    }
}
