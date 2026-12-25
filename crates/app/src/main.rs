// Module: void-replay::main
// Purpose: Windows GUI binary entrypoint, logging setup, data/output path resolution, and headless --test-fixture capture self-test harness.
// Key items: data_dir, default_output_dir, log, fixture, self_test, main.
// Notes: Installs a panic hook writing to void.log, parses CLI args, and either runs the automated capture benchmark/self-test or launches the background recorder and its on-demand UI.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod ui;

use std::{io::Write, path::PathBuf, sync::OnceLock, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use void_core::{Budget, CaptureCommand, Encoder, Settings, Source, US, locale::Language};
use void_engine::{Session, Status, Update};
use void_platform_win as win;

static TEST_DATA: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn data_dir() -> PathBuf {
    if let Some(dir) = TEST_DATA.get() {
        return dir.clone();
    }
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("VoidReplay")
}

pub(crate) fn default_output_dir() -> String {
    dirs::video_dir().unwrap_or_else(data_dir).join("VoidReplay").to_string_lossy().into_owned()
}

fn log_path() -> PathBuf {
    data_dir().join("void.log")
}

pub(crate) fn log(text: &str) {
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(file, "{} {text}", chrono::Local::now().format("%F %T%.3f"));
    }
}

/// Without this window a failed start of a GUI program looks like nothing happened.
pub(crate) fn report_failure(language: Language, title: &str, reason: &str) {
    win::desktop::report_failure(language, &failure_text(title, reason));
}

fn failure_text(title: &str, reason: &str) -> String {
    format!("{title}\n\n{reason}\n\nПодробности в журнале {}", log_path().display())
}

pub(crate) fn fixture(pid: u32) -> Result<Source> {
    win::sources()
        .into_iter()
        .find(|s| {
            !s.monitor
                && pid != 0
                && s.pid == pid
                && s.name == "VOID Test Pattern"
                && s.exe.eq_ignore_ascii_case("fixture.exe")
        })
        .context("Тестовое окно не найдено")
}

fn fixture_encoder(args: &[String]) -> Result<Encoder> {
    let id = args.get(6).map_or("auto", String::as_str);
    Encoder::from_id(id).context("Неизвестный кодировщик для теста")
}

fn check_test_encoder(requested: Encoder, actual: Option<Encoder>) -> Result<()> {
    let active = actual.context("Кодировщик не удалось запустить")?;
    ensure!(
        active != Encoder::Auto && (requested == Encoder::Auto || active == requested),
        "Выбран {}, но работает {}",
        requested.id(),
        active.id()
    );
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn self_test(args: &[String]) -> Result<()> {
    let dir = PathBuf::from(args.get(2).context("Укажите папку теста")?).canonicalize()?;
    let mode = args.get(4).map_or("normal", String::as_str);
    let smoke = matches!(mode, "smoke" | "smoke60");
    if smoke {
        ensure!(dir.read_dir()?.next().is_none(), "Для проверки нужна новая пустая папка");
        std::fs::create_dir(dir.join(".void-test"))?;
    }
    let _ = TEST_DATA.set(dir.join(".void-test"));
    let requested = fixture_encoder(args)?;
    let pid = args.get(3).context("Нужен PID fixture.exe")?.parse::<u32>()?;
    let src = fixture(pid)?;
    let mut settings = Settings {
        dir: dir.to_string_lossy().into_owned(),
        source: src.id.clone(),
        encoder: requested,
        separate: !smoke,
        audio: if smoke { "off" } else { "game" }.into(),
        mic: String::new(),
        chat: 0,
        before: 4,
        ..Settings::default()
    };
    let stress = mode == "stress";
    let standard = mode == "default";
    let long_fast = mode == "fast60-long";
    let render_bench = matches!(mode, "bench-p4" | "bench-p2");
    if mode == "smoke" {
        settings.width = 1280;
        settings.height = 720;
        settings.mbps = 8;
    }
    if matches!(mode, "eco" | "smoke") {
        settings.fps = 30;
    }
    if matches!(mode, "fast60" | "fast60-long" | "bench-p2") {
        settings.mbps = 25;
        settings.fast_nvenc = true;
    }
    if standard || long_fast || render_bench {
        settings.before = 30;
        settings.separate = false;
    }

    settings.validate(&src, |_| false)?;

    let (rtx, results) = crossbeam_channel::bounded(128);
    let mut session = Session::start(
        win::WindowsCapture,
        settings,
        src,
        CaptureCommand::Replay,
        rtx.clone(),
        Budget::default(),
    );
    let start = win::now();
    let mut done = 0_usize;
    let mut status = Status::default();
    let mut actions = if smoke {
        vec![(0, CaptureCommand::Clip)]
    } else if render_bench {
        Vec::new()
    } else if long_fast {
        vec![(32_i64, CaptureCommand::Clip), (94, CaptureCommand::Clip)]
    } else if standard {
        vec![(32, CaptureCommand::Clip)]
    } else if stress {
        let mut v = vec![(2, CaptureCommand::Record)];
        v.extend((0..20_i64).map(|i| (6 + 4 * i, CaptureCommand::Clip)));
        v
    } else {
        vec![
            (2, CaptureCommand::Record),
            (6, CaptureCommand::Clip),
            (7, CaptureCommand::Clip),
            (8, CaptureCommand::Clip),
            (9, CaptureCommand::Mark),
            (11, CaptureCommand::Pause),
            (13, CaptureCommand::Pause),
            (16, CaptureCommand::Record),
            (17, CaptureCommand::Clip),
        ]
    };
    let mut final_at = if render_bench {
        13_i64
    } else if long_fast {
        102
    } else if standard {
        40
    } else if stress {
        49
    } else {
        21
    };
    let mut count = if render_bench {
        0_usize
    } else if long_fast {
        2
    } else if standard || smoke {
        1
    } else if stress {
        21
    } else {
        3
    };
    if !smoke
        && !render_bench
        && !long_fast
        && let Some(t) = args.get(5).and_then(|v| v.parse::<i64>().ok()).filter(|&t| t > 60)
    {
        final_at = t;
        count += 1;
        actions.push((t - 4, CaptureCommand::Clip));
    }

    while win::now().saturating_sub(start) < final_at.saturating_mul(US) {
        if let Ok(update) = session.rx.recv_timeout(Duration::from_millis(100)) {
            match update {
                Update::State(st) => {
                    if let Some(active) = st.encoder {
                        if status.encoder.is_none() {
                            log(&format!("TEST started encoder={}", active.id()));
                        }
                        check_test_encoder(requested, Some(active))?;
                    }
                    status = st;
                }
                Update::Done => break,
                // The engine emits the same text once for presentation and once for the log.
                Update::Info(_) => {}
                Update::Log(msg) => log(&msg),
            }
        }
        // The probe may need several seconds for driver initialization. Count
        // actual replay history, not time since the process was started.
        if (!smoke || status.seconds >= 4.0)
            && actions
                .first()
                .is_some_and(|&(at, _)| win::now().saturating_sub(start) >= at.saturating_mul(US))
        {
            let (_, cmd) = actions.remove(0);
            log(&format!(
                "TEST {cmd:?} history={:.2} memory={} dropped={}",
                status.seconds, status.memory, status.drops
            ));
            ensure!(session.send(cmd, win::now()), "Не удалось передать тестовую команду");
        }
        while let Ok(res) = results.try_recv() {
            match res {
                Ok(msg) => {
                    log(&msg);
                    done += 1;
                }
                Err(err) => log(&format!("TEST export: {err:#}")),
            }
        }
        if smoke && done != 0 {
            break;
        }
    }
    session.stop();
    log(&format!(
        "TEST encoder requested={} actual={} drops={} version={}",
        requested.id(),
        status.encoder.map_or("none", Encoder::id),
        status.drops,
        env!("CARGO_PKG_VERSION")
    ));
    check_test_encoder(requested, status.encoder)?;
    log(&format!(
        "TEST replay {:.3}s, {} bytes, {} drops",
        status.seconds, status.memory, status.drops
    ));
    if render_bench {
        ensure!(status.seconds >= 10.0, "Тест не накопил 10 секунд повтора");
    }
    drop(rtx);
    while let Ok(res) = results.recv_timeout(Duration::from_secs(60)) {
        match res {
            Ok(msg) => {
                log(&msg);
                done += 1;
            }
            Err(err) => log(&format!("TEST export: {err:#}")),
        }
    }
    if done < count {
        bail!("Готово {done} из {count} файлов");
    }
    log(&format!("TEST passed: {done}"));
    Ok(())
}

fn main() {
    std::panic::set_hook(Box::new(|info| log(&format!("Ошибка: {info}"))));
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|s| s == "--uninstall-startup") {
        // Only remove a managed Startup shortcut pointing to this exact install.
        if matches!(win::autostart::get(), Ok(true)) {
            let _ = win::autostart::set(false);
        }
        return;
    }
    if args.get(1).is_some_and(|s| s == "--migrate-metadata") {
        let [_, _, root] = args.as_slice() else {
            log("Укажите одну папку с записями VOID для переноса меток");
            std::process::exit(2);
        };
        match void_storage::migrate_metadata(std::path::Path::new(root), log) {
            Ok(total) => log(&format!("Перенос метаданных завершён · {total}")),
            Err(error) => {
                log(&format!("Перенос метаданных · {error}"));
                std::process::exit(1);
            }
        }
        return;
    }
    let test = args.get(1).is_some_and(|s| s == "--test-fixture");
    let result = if test { self_test(&args) } else { ui::launch() };
    if let Err(err) = result {
        // Invalid test arguments must never redirect output into a user's log.
        if !test || TEST_DATA.get().is_some() {
            log(&format!("Ошибка запуска: {err:#}"));
        }
        ui::report_start(&args, &err);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_text_keeps_the_reason_and_the_log_path_in_every_language() {
        let text = failure_text("Панель VOID не открылась.", "Панель не ответила за 12 секунд.");
        for (code, _) in Language::OPTIONS {
            let shown = Language::from_code(code).text(&text).into_owned();
            assert!(shown.contains("void.log") && shown.contains("VOID"), "{shown}");
            let translated = !shown.contains(|c: char| matches!(c, 'А'..='я'));
            assert_eq!(translated, code != "ru", "{shown}");
        }
    }

    #[test]
    fn fixture_preserves_old_arguments_and_rejects_silent_fallback() -> Result<()> {
        let mut args =
            ["app", "--test-fixture", "dir", "42", "normal", "0"].map(String::from).to_vec();
        assert!(matches!(fixture_encoder(&args)?, Encoder::Auto));
        args.push("AMF".to_owned());
        let requested = fixture_encoder(&args)?;
        assert!(matches!(requested, Encoder::Amf));
        check_test_encoder(requested, Some(Encoder::Amf))?;
        check_test_encoder(Encoder::Auto, Some(Encoder::Cpu))?;
        assert!(check_test_encoder(requested, Some(Encoder::Cpu)).is_err());
        assert!(check_test_encoder(Encoder::Auto, Some(Encoder::Auto)).is_err());
        assert!(check_test_encoder(Encoder::Auto, None).is_err());
        let _ = args.pop();
        args.push("other".to_owned());
        assert!(fixture_encoder(&args).is_err());
        Ok(())
    }
}
