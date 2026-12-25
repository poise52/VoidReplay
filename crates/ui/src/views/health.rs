//! Short, user-triggered check using live counters, never recording content.
use super::quality::{hint, title};
use crate::locale::tr;
use crate::{UiCommand, UiState, design::card, theme::Colors};
use egui::Ui;

#[derive(Clone, Default)]
struct Sample {
    since: f64,
    frames: u64,
    audio: u64,
    drops: i32,
    peak: [i32; 3],
    done: Option<String>,
}

fn describe(state: &UiState, s: &Sample) -> String {
    let st = &state.status;
    let live = state.live.as_ref().unwrap_or(&state.settings);
    let kind = if live.source.starts_with("m:") {
        "Монитор"
    } else if live.source.starts_with("w:") {
        "Окно"
    } else {
        "Ожидание"
    };
    let encoder = st.encoder.map_or("Нет данных", |e| e.label());
    let frames = st.video_frames.saturating_sub(s.frames);
    let audio = st.audio_packets.saturating_sub(s.audio);
    let busy = st.drops.saturating_sub(s.drops).max(0);
    let signal = |index: usize| match s.peak.get(index).copied().unwrap_or_default() {
        0 => "Тишина",
        98.. => "Высокий уровень",
        _ => "Есть сигнал",
    };
    let mic = if st.mic_lost {
        "Связь потеряна"
    } else if !state.settings.live_mic_enabled(live) {
        "Выключен"
    } else {
        signal(1)
    };
    let sound = if live.audio == "off" {
        "Выключен"
    } else if st.game_lost {
        "Связь потеряна"
    } else {
        signal(0)
    };
    let chat = if live.chat == 0 { "Выключен" } else { signal(2) };
    let video = if !st.active {
        "Захват остановлен"
    } else if frames == 0 {
        "Нет новых кадров"
    } else {
        "Кадры поступают"
    };
    format!(
        "VOID {} · {kind} · {encoder}\n{}p{} · {} Мбит/с · буфер {} с\n{video} · {frames} кадров · пропуски {busy}\nЗвук · {sound} · {audio} аудиопакетов\nМикрофон · {mic}    Чат · {chat}",
        env!("CARGO_PKG_VERSION"),
        live.height,
        live.fps,
        live.mbps,
        live.before
    )
}

pub(super) fn render(ui: &mut Ui, state: &UiState, c: Colors, out: &mut Vec<UiCommand>) {
    let id = ui.scope_id().with("check-capture");
    let t = ui.input(|i| i.time);
    let mut sample = ui.data(|d| d.get_temp::<Sample>(id));
    let st = &state.status;
    ui.add_space(8.);
    title(ui, "Проверка захвата");
    card(ui, c, |ui| {
        let running = sample.as_ref().is_some_and(|s| s.done.is_none());
        let button = if running {
            "Проверяю…"
        } else {
            "Проверить за 3 секунды"
        };
        if ui.add_enabled(st.active && !running, egui::Button::new(tr(ui, button))).clicked() {
            sample = Some(Sample {
                since: t,
                frames: st.video_frames,
                audio: st.audio_packets,
                drops: st.drops,
                ..Sample::default()
            });
        }
        hint(
            ui,
            c,
            if st.active {
                "Оставьте проверку открытой. Подвигайте мышью и произнесите несколько слов. Проверяются новые кадры и сигнал на входах."
            } else {
                "Включите повтор или запись для проверки. Здесь можно проверить поступление видео и звука без создания клипа."
            },
        );
        if let Some(s) = &mut sample {
            if s.done.is_none() {
                for (peak, value) in s.peak.iter_mut().zip(st.peaks) {
                    *peak = (*peak).max(value);
                }
                if t - s.since > 4.5 || t < s.since || st.video_frames < s.frames {
                    s.done = Some("Проверка прервана. Запустите её ещё раз.".into());
                } else if !st.active || t - s.since >= 3. {
                    s.done = Some(describe(state, s));
                } else {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            if let Some(report) = &s.done {
                ui.label(tr(ui, report));
                if ui
                    .button(tr(ui, "Сохранить отчёт ZIP"))
                    .on_hover_text(tr(
                        ui,
                        "Только этот текст. Файлы, пути и звук не включены. Отправки нет.",
                    ))
                    .clicked()
                {
                    out.push(UiCommand::SaveReport(
                        void_core::locale::Language::from_code(&state.settings.language)
                            .text(report)
                            .into_owned(),
                    ));
                }
            }
        }
    });
    if let Some(s) = sample {
        ui.data_mut(|d| d.insert_temp(id, s));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_export_user_data_or_treat_stale_frames_as_success() {
        let mut state = UiState::default();
        state.settings.dir = "secret-dir".into();
        state.settings.mic = "private-mic".into();
        state.settings.source = "w:private".into();
        state.message = "my username".into();
        state.status.active = true;
        state.status.video_frames = 50;
        let sample = Sample { frames: 50, ..Sample::default() };
        let report = describe(&state, &sample);
        for secret in ["private", "secret-dir", "username"] {
            assert!(!report.contains(secret));
        }
        assert!(report.contains("Нет новых кадров"));
        state.status.video_frames += 1;
        assert!(describe(&state, &sample).contains("Кадры поступают"));
    }
}
