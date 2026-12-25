//! Native mixer for the combined AAC track and optional separate tracks.

use super::quality::{choice, field, hint, range, row, title};
use crate::locale::tr;
use crate::{
    UiCommand, UiState,
    design::{card, toggle},
    icons::icon,
    theme::{self, Colors},
};
use egui::{Color32, RichText, Sense, Ui, vec2};
use std::collections::HashSet;
use void_core::Settings;
use void_core::microphone::{MicProcessing, MicTestStatus};

const PRESETS: [[i32; 3]; 3] = [[128, 64, 96], [192, 96, 128], [320, 128, 192]];
const RATES: [i32; 8] = [64, 96, 128, 160, 192, 224, 256, 320];

fn presets(ui: &mut Ui, c: Colors, cfg: &mut Settings) -> bool {
    let mut changed = false;
    let enabled = cfg.audio != "off";
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 7.;
        title(ui, "Качество звука");
        hint(
            ui,
            c,
            if cfg.separate {
                "Микс и игра / микрофон / чат, кбит/с"
            } else {
                "Битрейт общего микса AAC"
            },
        );
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                let width =
                    (-2_f32).mul_add(ui.spacing().item_spacing.x, ui.available_width()) / 3.;
                for rates in PRESETS {
                    let [mix, mic, chat] = rates;
                    let (text, selected) = if cfg.separate {
                        (format!("{mix} / {mic} / {chat}"), cfg.bitrates == rates)
                    } else {
                        (format!("{mix} кбит/с"), cfg.bitrates[0] == mix)
                    };
                    if choice(ui, c, &text, selected, width, 38.) {
                        if cfg.separate {
                            cfg.bitrates = rates;
                        } else {
                            cfg.bitrates[0] = mix;
                        }
                        changed = true;
                    }
                }
            });
        });
        ui.add_space(2.);
        ui.separator();
        let description = if !enabled {
            "Чтобы добавить звук, выберите источник в микшере."
        } else if cfg.separate {
            "Сохраняются общий стереомикс и дорожки включённых источников."
        } else {
            "Все включённые источники сводятся в одну стереодорожку."
        };
        row(
            ui,
            43.,
            |ui| {
                ui.label(RichText::new(tr(ui, "Раздельные дорожки")).monospace());
                hint(ui, c, description);
            },
            |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    changed |= toggle(ui, &mut cfg.separate, c.accent);
                });
            },
        );
    });
    changed
}

fn route(cfg: &mut Settings, mode: &str) {
    mode.clone_into(&mut cfg.audio);
    if mode != "game" {
        cfg.chat = 0;
    }
    if mode == "off" {
        cfg.mic.clear();
    }
}

fn audio_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, monitor: bool) -> bool {
    let modes = [("game", "Звук игры"), ("system", "Весь звук Windows"), ("off", "Без звука")];
    let selected = modes
        .iter()
        .find(|(id, _)| *id == cfg.audio)
        .map_or("Выберите источник", |(_, text)| *text);
    let mut changed = false;
    field(ui, c, "mix-source", &tr(ui, selected), |ui| {
        for (id, text) in modes {
            ui.add_enabled_ui(!monitor || id != "game", |ui| {
                if ui.selectable_label(cfg.audio == id, tr(ui, text)).clicked() {
                    route(cfg, id);
                    changed = true;
                }
            });
        }
    });
    changed
}

fn mic_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, state: &UiState) -> bool {
    let mut changed = false;
    let selected = if cfg.mic.is_empty() {
        tr(ui, "Выключен")
    } else {
        state
            .mics
            .iter()
            .find(|m| m.id == cfg.mic)
            .map_or_else(|| tr(ui, "Устройство недоступно"), |m| m.name.clone())
    };
    ui.add_enabled_ui(cfg.audio != "off", |ui| {
        field(ui, c, "mic-source", &selected, |ui| {
            if ui.selectable_label(cfg.mic.is_empty(), tr(ui, "Выключен")).clicked() {
                cfg.mic.clear();
                changed = true;
            }
            for mic in &state.mics {
                if ui
                    .selectable_label(mic.id == cfg.mic, &mic.name)
                    .on_hover_text(&mic.name)
                    .clicked()
                {
                    cfg.mic.clone_from(&mic.id);
                    changed = true;
                }
            }
        });
    });
    changed
}

fn chat_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, state: &UiState, game_pid: u32) -> bool {
    let mut changed = false;
    let selected = if cfg.chat == 0 {
        tr(ui, "Выключен")
    } else {
        state
            .sources
            .iter()
            .find(|s| s.pid == cfg.chat && !s.monitor && s.pid != game_pid)
            .map_or_else(|| tr(ui, "Процесс недоступен"), |s| s.name.clone())
    };
    ui.add_enabled_ui(cfg.audio == "game", |ui| {
        field(ui, c, "chat-source", &selected, |ui| {
            changed |= ui.selectable_value(&mut cfg.chat, 0, tr(ui, "Выключен")).changed();
            let mut seen = HashSet::from([0, game_pid]);
            for src in &state.sources {
                if !src.monitor && seen.insert(src.pid) {
                    let label = format!("{} · {}", src.name, src.pid);
                    changed |= ui
                        .selectable_value(&mut cfg.chat, src.pid, &label)
                        .on_hover_text(&label)
                        .changed();
                }
            }
        });
    });
    changed
}

fn meter(ui: &mut Ui, c: Colors, percent: i32) {
    let value = u8::try_from(percent.clamp(0, 100)).unwrap_or(0);
    let color = match value {
        90.. => theme::RED,
        70.. => Color32::from_rgb(255, 184, 97),
        _ => theme::LIVE,
    };
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 4.), Sense::hover());
    ui.painter().rect_filled(r, 2., theme::mix(c.bg, c.fg, 0.032));
    if value != 0 {
        let mut fill = r;
        fill.set_width(r.width() * f32::from(value) / 100.);
        ui.painter().rect_filled(fill, 2., color);
    }
    response.on_hover_text(tr(ui, format!("Пиковый уровень {value}%")));
}

fn channel(ui: &mut Ui, c: Colors, cfg: &mut Settings, i: usize, enabled: bool, peak: i32) -> bool {
    let mut changed = false;
    let use_rate = i == 0 || cfg.separate;
    let Some(volume) = cfg.volumes.get_mut(i) else {
        return false;
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            let rate_width = if use_rate { 118. } else { 0. };
            let w = (ui.available_width() - rate_width).max(1.);
            ui.allocate_ui(vec2(w, 36.), |ui| {
                ui.set_width(w);
                changed |= range(ui, c, volume, 0..=150, "%", 48.);
            });
            if use_rate && let Some(rate) = cfg.bitrates.get_mut(i) {
                field(ui, c, "rate", &tr(ui, format!("{rate} кбит/с")), |ui| {
                    for value in RATES {
                        changed |= ui
                            .selectable_value(rate, value, tr(ui, format!("{value} кбит/с")))
                            .changed();
                    }
                });
            }
        });
    });
    meter(ui, c, peak);
    changed
}

fn mute_row(ui: &mut Ui, c: Colors, state: &UiState, cfg: &mut Settings, input: i32) -> bool {
    let mut fx = cfg.mic_processing();
    let mut changed = false;
    row(
        ui,
        43.,
        |ui| {
            ui.label(tr(ui, "Заглушить на всех дорожках"));
        },
        |ui| {
            changed = toggle(ui, &mut fx.muted, c.accent);
        },
    );
    if changed {
        cfg.set_mic_processing(fx);
    }
    if !cfg.mic_enabled() {
        hint(
            ui,
            c,
            if state.status.active {
                "Вход выключен. Уже записанный голос останется в буфере."
            } else {
                "При запуске записи VOID не откроет микрофон."
            },
        );
    } else if state.status.mic_lost {
        ui.colored_label(
            theme::RED,
            tr(ui, "Вход недоступен. Проверьте устройство и перезапустите захват."),
        );
    } else if state.live.as_ref().is_some_and(|live| !cfg.live_mic_enabled(live)) {
        hint(ui, c, "Чтобы включить выбранный микрофон, перезапустите захват.");
    } else if input >= 100 {
        ui.colored_label(
            theme::RED,
            tr(ui, "Вход перегружен. Уменьшите усиление микрофона в Windows."),
        );
    }
    changed
}

fn option(ui: &mut Ui, c: Colors, name: &str, detail: &str, enabled: &mut bool) {
    row(
        ui,
        43.,
        |ui| {
            ui.label(RichText::new(tr(ui, name)).monospace());
            hint(ui, c, detail);
        },
        |ui| {
            toggle(ui, enabled, c.accent);
        },
    );
}

fn test_controls(
    ui: &mut Ui,
    c: Colors,
    state: &UiState,
    cfg: &Settings,
    commands: &mut Vec<UiCommand>,
) {
    let busy = state.mic_test.as_ref().is_some_and(MicTestStatus::busy);
    if !cfg.mic_enabled() {
        hint(ui, c, "Для проверки выберите и включите микрофон в микшере.");
        return;
    }
    if state.status.active || state.status.replay {
        hint(ui, c, "Для прослушивания выключите повтор и запись видео.");
        return;
    }
    hint(
        ui,
        c,
        "Скажите пару слов. Через 3 секунды вы услышите обработанный голос. Запись останется только в памяти до конца проверки.",
    );
    match &state.mic_test {
        Some(MicTestStatus::Listening { input }) => {
            ui.colored_label(c.accent, tr(ui, "Слушаю микрофон…"));
            meter(ui, c, *input);
        }
        Some(MicTestStatus::Playback { .. }) => {
            ui.colored_label(c.accent, tr(ui, "Воспроизведение…"));
        }
        Some(MicTestStatus::Done { input, output }) => {
            ui.label(tr(ui, format!("Пик на входе {input}%  ·  После обработки {output}%")));
            if *input >= 100 {
                ui.colored_label(
                    theme::RED,
                    tr(ui, "Пик достиг 100%. Уменьшите усиление в Windows."),
                );
            } else if *input == 0 {
                hint(ui, c, "Сигнал слишком тихий. Проверьте устройство и громкость входа.");
            } else if *output == 0 {
                hint(ui, c, "Фильтры заглушили сигнал. Попробуйте снизить порог гейта.");
            }
        }
        Some(MicTestStatus::Failed(message)) => {
            ui.colored_label(theme::RED, tr(ui, message));
        }
        None => {}
    }
    let text = if busy {
        "Остановить проверку"
    } else {
        "Проверить и прослушать"
    };
    if choice(ui, c, text, busy, ui.available_width(), 37.) {
        commands.push(UiCommand::TestMicrophone(!busy));
    }
}

fn processing(
    ui: &mut Ui,
    c: Colors,
    state: &UiState,
    cfg: &mut Settings,
    commands: &mut Vec<UiCommand>,
) -> bool {
    let before = cfg.mic_processing();
    let mut fx = before;
    ui.add_space(8.);
    card(ui, c, |ui| {
        title(ui, "Обработка микрофона");
        hint(ui, c, "Фильтры применяются к миксу и дорожке голоса при запуске захвата.");
        ui.spacing_mut().item_spacing.y = 7.;
        option(
            ui,
            c,
            "Шумоподавление RNNoise",
            "Снижает фоновый шум. Голос становится моно.",
            &mut fx.denoise,
        );
        option(ui, c, "Шумовой гейт", "Приглушает тихий фон между фразами.", &mut fx.gate);
        if fx.gate {
            ui.horizontal(|ui| {
                range(ui, c, &mut fx.gate_db, -70..=-20, " дБ", 67.);
            });
        }
        option(
            ui,
            c,
            "Компрессор",
            "Смягчает громкие фразы выше порога, 3 к 1.",
            &mut fx.compressor,
        );
        if fx.compressor {
            ui.horizontal(|ui| {
                range(ui, c, &mut fx.compressor_db, -36..=-6, " дБ", 67.);
            });
        }
        option(ui, c, "Лимитер", "Ограничивает пики после обработки.", &mut fx.limiter);
        if fx.limiter {
            ui.horizontal(|ui| {
                range(ui, c, &mut fx.ceiling_db, -12..=-1, " дБ", 67.);
            });
        }
        if fx.active() && ui.small_button(tr(ui, "Сбросить фильтры")).clicked() {
            fx = MicProcessing { muted: fx.muted, ..MicProcessing::default() };
        }
        ui.separator();
        if fx != before {
            cfg.set_mic_processing(fx);
        }
        test_controls(ui, c, state, cfg, commands);
    });
    fx != before
}

pub fn render(ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let mut cfg = state.settings.clone();
    let c = theme::colors(&cfg.theme, &cfg.accent);
    let captured = super::home::selected_source(state);
    let monitor = cfg.source.starts_with("m:") || captured.is_some_and(|s| s.monitor);
    let game_pid = captured.map_or(0, |s| s.pid);
    let mut changed = presets(ui, c, &mut cfg);
    ui.add_space(8.);
    title(ui, "Микшер");
    if cfg.separate && cfg.audio != "off" {
        hint(
            ui,
            c,
            "Громкость игры и чата влияет только на микс. При 0% микрофон отключён на всех дорожках.",
        );
    }
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 8.;
        for (i, (name, glyph)) in
            [("Звук игры или системы", "wave"), ("Микрофон", "mic"), ("Голосовой чат", "chat")]
                .into_iter()
                .enumerate()
        {
            if i != 0 {
                ui.add_space(5.);
                ui.separator();
                ui.add_space(3.);
            }
            ui.push_id(("mixer", i), |ui| {
                row(
                    ui,
                    ui.available_width() * 0.54,
                    |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(20., 20.), Sense::hover());
                            icon(ui.painter(), r.center(), glyph, 18., c.sub);
                            ui.label(RichText::new(tr(ui, name)).monospace());
                        });
                    },
                    |ui| {
                        changed |= match i {
                            0 => audio_source(ui, c, &mut cfg, monitor),
                            1 => mic_source(ui, c, &mut cfg, state),
                            _ => chat_source(ui, c, &mut cfg, state, game_pid),
                        };
                    },
                );
                let enabled = match i {
                    0 => cfg.audio != "off",
                    1 => cfg.audio != "off" && !cfg.mic.is_empty(),
                    _ => cfg.audio == "game" && cfg.chat != 0,
                };
                let peak = state.status.peaks.get(i).copied().unwrap_or(0);
                changed |= channel(ui, c, &mut cfg, i, enabled, peak);
                if i == 0 && enabled && state.status.game_lost {
                    ui.colored_label(
                        theme::RED,
                        tr(ui, "Windows не отдала звук игры. Перезапустите захват или выберите «Весь звук Windows». Тогда в клип попадут и другие программы."),
                    );
                }
                if i == 1 && enabled {
                    changed |= mute_row(ui, c, state, &mut cfg, peak);
                }
            });
        }
    });
    hint(ui, c, "100% сохраняет исходный уровень. Индикаторы показывают уровень на входе.");
    match cfg.audio.as_str() {
        "system" => hint(ui, c, "Общий звук Windows уже включает голосовой чат."),
        "game" => hint(
            ui,
            c,
            "Для чата выберите отдельное окно приложения. Его звук добавится в общий микс.",
        ),
        _ => {}
    }
    changed |= processing(ui, c, state, &mut cfg, commands);
    if changed {
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_requires_a_click_and_an_idle_unmuted_microphone() {
        use egui::{Context, Event, Modifiers, PointerButton, RawInput, Rect, Shape};
        let ctx = Context::default();
        theme::windows_fonts(&ctx);
        let mut state = UiState::default();
        state.settings.mic = "test".into();
        let frame = |state: &UiState, events| {
            let mut commands = Vec::new();
            let output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                ui.set_width(360.);
                test_controls(
                    ui,
                    theme::colors("glass", "violet"),
                    state,
                    &state.settings,
                    &mut commands,
                );
            });
            let pos = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t)
                    if t.galley.text() == "Проверить и прослушать" && !t.galley.elided =>
                {
                    Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (commands, pos)
        };
        let (commands, pos) = frame(&state, vec![]);
        assert!(commands.is_empty());
        let pos = pos.unwrap();
        let click = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(&state, vec![Event::PointerMoved(pos)]);
        frame(&state, vec![click(true)]);
        let (commands, _) = frame(&state, vec![click(false)]);
        assert!(matches!(commands.as_slice(), [UiCommand::TestMicrophone(true)]));
        state.status.replay = true;
        assert!(frame(&state, vec![]).1.is_none());
        state.status.replay = false;
        state.settings.volumes[1] = 0;
        assert!(frame(&state, vec![]).1.is_none());
    }

    #[test]
    fn routes_cannot_duplicate_chat_or_silently_restart_the_mic() {
        let mut cfg = Settings { mic: "maono".into(), chat: 123, ..Settings::default() };
        route(&mut cfg, "system");
        assert_eq!(cfg.chat, 0);
        assert_eq!(cfg.mic, "maono");
        route(&mut cfg, "off");
        route(&mut cfg, "game");
        assert_eq!(cfg.mic, "");
    }
}
