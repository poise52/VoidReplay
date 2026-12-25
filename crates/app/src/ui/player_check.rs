//! Isolated playback and replay benchmarks. No hooks, user media scan or global hotkeys.
use super::{VoidApp, data_dir, diagnostic::PASSED, log, overlay_id, win};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};
use void_core::{Budget, CaptureCommand, ClipInfo, Settings, Source, TrackId};
use void_ui::{PlayerCommand, Tab, UiCommand};

pub(super) struct Check {
    clip: ClipInfo,
    source: Option<Source>,
    phases: File,
    phase: usize,
    since: Instant,
    shot: Arc<AtomicUsize>,
    step: u8,
    round: u8,
    probe: Option<AudioProbe>,
    steady: Option<(Instant, u64, u64)>,
}

impl Check {
    pub(super) fn from_args(args: &[String]) -> Result<Option<Self>> {
        let bench = match args.get(1).map(String::as_str) {
            Some("--bench-player") => true,
            Some("--check-player") => false,
            _ => return Ok(None),
        };
        let dir = PathBuf::from(args.get(2).context("Не указан каталог теста")?).canonicalize()?;
        let source = if bench {
            Some(crate::fixture(args.get(3).context("Укажите PID fixture.exe")?.parse()?)?)
        } else {
            None
        };
        let path =
            PathBuf::from(args.get(if bench { 4 } else { 3 }).context("Укажите тестовый клип")?)
                .canonicalize()?;
        let parent = path.parent().context("Нет тестовой папки")?;
        let clip = void_storage::gallery(parent)
            .0
            .into_iter()
            .find(|c| c.path == path)
            .context("Локальная запись не найдена в галерее")?;
        let phases =
            OpenOptions::new().create_new(true).write(true).open(dir.join("phases.txt"))?;
        Ok(Some(Self {
            clip,
            source,
            phases,
            phase: 0,
            since: Instant::now(),
            shot: Arc::default(),
            step: 0,
            round: 1,
            probe: None,
            steady: None,
        }))
    }
    fn enter(&mut self, phase: usize, name: &str) -> Result<()> {
        writeln!(self.phases, "{name}")?;
        self.phases.flush()?;
        self.phase = phase;
        self.since = Instant::now();
        self.step = 0;
        self.steady = None;
        log(&format!("PLAYER {name}"));
        Ok(())
    }
    fn open(&mut self, app: &mut VoidApp, ctx: &egui::Context, overlay: bool) -> Result<()> {
        self.shot.store(0, Ordering::Release);
        app.set_visible(ctx, true, overlay);
        ensure!(app.visible && app.overlay == overlay, "Окно плеера недоступно");
        app.clips = vec![self.clip.clone()].into();
        let commands = if overlay {
            let mut view =
                app.overlay_view.lock().map_err(|_| anyhow::anyhow!("Ошибка оверлея"))?;
            view.ui.open_player(&self.clip)
        } else {
            app.ui.tab = Tab::Gallery;
            app.ui.open_player(&self.clip)
        };
        for cmd in commands {
            app.handle_command(ctx, cmd, win::now())?;
        }
        self.enter(if overlay { 3 } else { 2 }, if overlay { "OVERLAY" } else { "PANEL" })
    }
    fn screenshot(&self, ctx: &egui::Context) {
        let number = match self.step {
            6 => self.phase + 10,
            9 => self.phase + 10 + usize::from(self.round) * 10,
            _ => self.phase,
        };
        let done = Arc::clone(&self.shot);
        let id = if self.phase == 2 { egui::ViewportId::ROOT } else { overlay_id() };
        ctx.send_viewport_cmd_to(
            id,
            egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                let path = data_dir().join(format!(
                    "player-{number}-{}x{}.rgba",
                    image.width(),
                    image.height()
                ));
                let mut pixels = Vec::with_capacity(image.pixels().len() * 4);
                for p in image.pixels() {
                    pixels.extend_from_slice(&p.to_array());
                }
                if fs::write(path, pixels).is_ok() {
                    done.store(number, Ordering::Release);
                }
            })),
        );
        ctx.request_repaint_of(id);
    }
    fn fullscreen(app: &mut VoidApp, ctx: &egui::Context, enabled: bool) -> Result<()> {
        if app.overlay {
            let mut view =
                app.overlay_view.lock().map_err(|_| anyhow::anyhow!("Ошибка оверлея"))?;
            view.ui.set_player_fullscreen(ctx, true, enabled);
            drop(view);
            ctx.request_repaint_of(overlay_id());
        } else {
            app.ui.set_player_fullscreen(ctx, false, enabled);
        }
        Ok(())
    }
    fn check_fullscreen(app: &VoidApp, ctx: &egui::Context) -> Result<bool> {
        if app.overlay {
            let view = app.overlay_view.lock().map_err(|_| anyhow::anyhow!("Ошибка оверлея"))?;
            return Ok(view.ui.player_fullscreen()
                && view.panes.is_empty()
                && matches!(view.regions.as_slice(), [[0, 0, _, _, 0]]));
        }
        Ok(app.ui.player_fullscreen() && ctx.input(|i| i.viewport().fullscreen == Some(true)))
    }
    fn preview_tools(&mut self, app: &mut VoidApp, ctx: &egui::Context) -> Result<()> {
        app.control(ctx, PlayerCommand::Pause(true));
        app.control(ctx, PlayerCommand::Inspect);
        let editing = self.round == 2;
        let opened = if app.overlay {
            let mut view =
                app.overlay_view.lock().map_err(|_| anyhow::anyhow!("Ошибка оверлея"))?;
            view.ui.preview_clip_tools(editing)
        } else {
            app.ui.preview_clip_tools(editing)
        };
        ensure!(opened, "Нет плеера для проверки фрагмента");
        self.step = 9;
        self.since = Instant::now();
        Ok(())
    }
    fn check_overlay(app: &VoidApp, ctx: &egui::Context) -> Result<()> {
        let (regions, panes) = app
            .overlay_view
            .lock()
            .map(|view| (view.regions.clone(), view.panes.clone()))
            .map_err(|_| anyhow::anyhow!("Ошибка оверлея"))?;
        ensure!(
            regions.len() >= 6 && win::desktop::test_overlay_regions(app.overlay_window, &regions),
            "Не виден плеер оверлея"
        );
        let screen =
            ctx.input_for(overlay_id(), |i| i.content_rect().size() * i.pixels_per_point());
        ensure!(
            panes.iter().all(|r| {
                let [left, top, right, bottom, _] = *r;
                let width = f32::from(u16::try_from(right - left).unwrap_or(u16::MAX));
                let height = f32::from(u16::try_from(bottom - top).unwrap_or(u16::MAX));
                width < screen.x || height < screen.y
            }),
            "Размытие закрывает весь экран"
        );
        log(&format!("PLAYER OVERLAY PASS · panes={panes:?}"));
        Ok(())
    }
    fn verify_tools(
        &mut self,
        app: &VoidApp,
        ctx: &egui::Context,
        check: &void_ui::ClipCheck,
    ) -> Result<()> {
        use void_ui::{ClipCheck, ImageCheck};
        let info = match check {
            ClipCheck::Failed(e) => anyhow::bail!("Проверка клипа · {e}"),
            ClipCheck::Ready(info) => info,
            _ => return Ok(()),
        };
        ensure!(info.audio_tracks >= 2 && info.fps > 0., "Неполная проверка дорожек");
        if self.round == 1 {
            match &info.images {
                ImageCheck::Unchecked => {
                    app.control(ctx, PlayerCommand::InspectFrames);
                    return Ok(());
                }
                ImageCheck::Running => return Ok(()),
                ImageCheck::Failed(message) => anyhow::bail!("Проверка изображения · {message}"),
                ImageCheck::Ready { to, still_secs, .. } => {
                    ensure!(*to > 6. && *still_secs < *to, "Не проверены кадры клипа");
                    log(&format!("PLAYER MOTION PASS · overlay={} {:?}", app.overlay, info.images));
                }
            }
        }
        self.screenshot(ctx);
        self.step = 10;
        Ok(())
    }
    fn controls(&mut self, app: &mut VoidApp, ctx: &egui::Context, t: f64) -> Result<()> {
        let p = app.playback().context("Плеер был закрыт")?;
        match self.step {
            0 if t > 1.5 && p.texture.is_some() && p.position > 0.25 => {
                ensure!(
                    p.tracks >= 2 && p.track == 0 && p.position > 0.25 && !p.muted && p.volume > 0.,
                    "Для проверки нужен клип с двумя звуковыми дорожками · {p:?}"
                );
                self.screenshot(ctx);
                app.control(ctx, PlayerCommand::Track(u32::MAX));
                self.step = 5;
            }
            5 if p.warning.is_some() => {
                ensure!(
                    p.error.is_none() && p.track == 0 && p.texture.is_some(),
                    "Сброс после неверной дорожки"
                );
                log(&format!("PLAYER CONTROL PASS · round {} · {:?}", self.round, p.warning));
                app.control(ctx, PlayerCommand::Pause(true));
                app.control(ctx, PlayerCommand::Seek(5.));
                self.step = 1;
            }
            1 if t > 2.0 && p.paused && (p.position - 5.).abs() < 0.25 => {
                app.control(ctx, PlayerCommand::Track(1));
                app.control(ctx, PlayerCommand::Mute(true));
                app.control(ctx, PlayerCommand::Volume(0.8));
                self.step = 2;
            }
            2 if t > 2.4 && p.muted && p.track == 1 && (p.volume - 0.8).abs() < 0.02 => {
                app.control(ctx, PlayerCommand::Mute(false));
                app.control(ctx, PlayerCommand::Pause(false));
                self.step = 3;
            }
            3 if t > 4.5 && p.position > 6. => {
                ensure!(
                    self.shot.load(Ordering::Acquire) == self.phase,
                    "Не получен кадр интерфейса"
                );
                ensure!(
                    p.warning.is_none() && !p.paused && !p.muted && p.track == 1 && p.position > 6.,
                    "Проверка воспроизведения после перемотки не пройдена"
                );
                if self.phase == 3 {
                    Self::check_overlay(app, ctx)?;
                }
                if self.round == 2 {
                    Self::fullscreen(app, ctx, true)?;
                    self.since = Instant::now();
                    self.step = 6;
                } else {
                    self.preview_tools(app, ctx)?;
                }
            }
            6 if t > 0.7 && Self::check_fullscreen(app, ctx)? => {
                log(&format!("PLAYER FULLSCREEN PASS · overlay={} size={:?}", app.overlay, p.size));
                self.screenshot(ctx);
                self.step = 7;
            }
            7 if self.shot.load(Ordering::Acquire) == self.phase + 10 => {
                Self::fullscreen(app, ctx, false)?;
                self.step = 8;
            }
            8 if t > 1.3
                && !Self::check_fullscreen(app, ctx)?
                && p.size[0] <= 960
                && p.size[1] <= 540 =>
            {
                self.preview_tools(app, ctx)?;
            }
            9 if t > 0.6 && p.paused => {
                self.verify_tools(app, ctx, &p.check)?;
            }
            10 if self.shot.load(Ordering::Acquire)
                == self.phase + 10 + usize::from(self.round) * 10 =>
            {
                log(&format!(
                    "PLAYER TOOLS PASS · overlay={} editing={}",
                    app.overlay,
                    self.round == 2
                ));
                self.step = 4;
            }
            _ => {}
        }
        Ok(())
    }
    fn check_position(&self, app: &VoidApp, bench: bool, decoded: u64, uploads: u64) -> Result<()> {
        if matches!(self.phase, 2 | 3) {
            let p = app.playback().context("Плеер недоступен")?;
            log(&format!(
                "PLAYER position={:.3} duration={:.3} tracks={} selected={} muted={} size={:?} received={} uploaded={}",
                p.position, p.duration, p.tracks, p.track, p.muted, p.size, decoded, uploads
            ));
            if let Some((at, d, u)) = self.steady {
                let secs = at.elapsed().as_secs_f64();
                log(&format!(
                    "PLAYER steady {secs:.3}s · received={:.2}/s uploaded={:.2}/s",
                    f64::from(u32::try_from(decoded.saturating_sub(d))?) / secs,
                    f64::from(u32::try_from(uploads.saturating_sub(u))?) / secs
                ));
            }
            ensure!(
                uploads > 20
                    && p.texture.is_some()
                    && (!bench
                        || (p.position > 10.
                            && !p.paused
                            && p.tracks > 0
                            && !p.muted
                            && p.volume > 0.)),
                "Нет непрерывного воспроизведения со звуком"
            );
        }
        Ok(())
    }
    #[expect(clippy::too_many_lines, reason = "ordered playback and recording test phases")]
    fn advance(&mut self, app: &mut VoidApp, ctx: &egui::Context) -> Result<bool> {
        let t = self.since.elapsed().as_secs_f64();
        let bench = self.source.is_some();
        let (decoded, uploads) = app
            .player
            .lock()
            .map(|p| (p.decoded, p.uploads))
            .map_err(|_| anyhow::anyhow!("Плеер недоступен"))?;
        if self.phase == 0 {
            ensure!(t < 6., "Окна не созданы");
            if t < 0.45 || win::find_overlay_hidden().is_none() {
                return Ok(false);
            }
            app.settings.notifications = false;
            app.settings.share_overlay = true;
            if let Some(src) = &self.source {
                app.settings.source.clone_from(&src.id);
                app.settings.fast_nvenc = true;
                app.settings.mbps = 25;
                app.sources = vec![src.clone()];
                app.start_capture(CaptureCommand::Replay, win::now())?;
                app.set_visible(ctx, false, false);
                self.enter(6, "WARMUP")?;
            } else {
                app.clips = vec![self.clip.clone()].into();
                app.ui.tab = Tab::Gallery;
                self.enter(7, "THUMBNAIL")?;
            }
            return Ok(false);
        }
        if self.phase == 7 {
            ensure!(t < 9., "В галерее не появилась миниатюра");
            if app.thumbs.lock().is_ok_and(|thumbs| thumbs.ids.contains_key(&self.clip.path)) {
                ensure!(
                    app.clips.first().is_some_and(|c| c.duration > 0.),
                    "Не получена длительность"
                );
                log("THUMBNAIL PASS · 224x126");
                self.probe = Some(AudioProbe::start()?);
                self.open(app, ctx, false)?;
            }
            return Ok(false);
        }
        if bench {
            ensure!(app.status.replay && app.session.is_some(), "Повтор остановился");
            if self.phase == 6 {
                // Fill the 30 s history before comparing working sets.
                ensure!(t < 40., "Не заполнился буфер повтора");
                if t >= 31. && app.status.seconds >= 29. {
                    self.enter(1, "REPLAY")?;
                }
                return Ok(false);
            }
        }
        if let Some(probe) = &mut self.probe {
            probe.drain()?;
        }
        if matches!(self.phase, 2 | 3) {
            let p = app.playback().context("Плеер закрыт раньше времени")?;
            ensure!(p.error.is_none(), "Плеер · {:?}", p.error);
            if !bench {
                if t > 18. {
                    anyhow::bail!("Плеер не ответил на шаге {} · {p:?}", self.step);
                }
                self.controls(app, ctx, t)?;
                if self.step != 4 {
                    return Ok(false);
                }
            } else if t >= 3. && self.steady.is_none() {
                self.steady = Some((Instant::now(), decoded, uploads));
            }
        }
        if bench && t < 12. {
            return Ok(false);
        }
        if bench {
            log(&format!(
                "REPLAY {:.2}s drops={} buffer={}",
                app.status.seconds, app.status.drops, app.status.memory
            ));
        }
        self.check_position(app, bench, decoded, uploads)?;
        match self.phase {
            1 => {
                ensure!(app.status.seconds > 8., "Нет истории повтора");
                self.open(app, ctx, false)?;
            }
            2 => self.open(app, ctx, true)?,
            3 if !bench && self.round == 1 => {
                self.round += 1;
                self.open(app, ctx, false)?;
            }
            3 => {
                app.set_visible(ctx, false, false);
                ensure!(
                    app.playback().is_none() && win::desktop::test_glass().0 == 0,
                    "Плеер не закрылся"
                );
                if bench {
                    app.start_capture(CaptureCommand::Clip, win::now())?;
                    self.enter(4, "REPLAY2")?;
                } else {
                    self.enter(4, "CLOSE")?;
                }
            }
            _ => {
                if !bench && t < 0.65 {
                    return Ok(false);
                }
                if let Some(probe) = &self.probe {
                    ensure!(probe.peak > 0, "Нет выходного сигнала плеера");
                    log(&format!("PLAYER process loopback peak={}%", probe.peak));
                }
                if bench {
                    ensure!(
                        !app.clips.is_empty()
                            && app
                                .clips
                                .iter()
                                .any(|clip| clip.path != self.clip.path && clip.duration > 24.),
                        "Не сохранён тестовый повтор"
                    );
                }
                self.enter(5, "END")?;
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub(super) fn tick(&mut self, app: &mut VoidApp, ctx: &egui::Context) {
        match self.advance(app, ctx) {
            Ok(false) => return,
            Ok(true) => {
                PASSED.store(true, Ordering::Release);
                log("PLAYER PASS");
            }
            Err(err) => log(&format!("PLAYER FAIL · {err:#}")),
        }
        let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
    }
}

// Verification only: attach to our own test process. No input device, system mix,
// foreground applications or game audio participate in this playback check.
struct AudioProbe {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    rx: crossbeam_channel::Receiver<void_core::CaptureMsg>,
    file: File,
    peak: i32,
}
impl AudioProbe {
    fn start() -> Result<Self> {
        let path = data_dir().join("player-output.aac");
        let file = File::create(path)?;
        let src = Source {
            id: "void-test".into(),
            name: "VOID".into(),
            exe: "VoidReplay.exe".into(),
            pid: std::process::id(),
            path: String::new(),
            monitor: false,
            hwnd: 0,
        };
        let (tx, rx) = crossbeam_channel::bounded(256);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = win::spawn_audio(void_core::CaptureJob {
            source: src,
            settings: Settings::default(),
            tx,
            stop: Arc::clone(&stop),
            budget: Budget::default(),
            video_idle: Arc::default(),
            audio_idle: Arc::default(),
            mic_muted: Arc::default(),
        });
        Ok(Self { worker: Some(worker), rx, stop, file, peak: 0 })
    }
    fn drain(&mut self) -> Result<()> {
        for event in self.rx.try_iter() {
            match event {
                void_core::CaptureMsg::Event(void_core::CaptureEvent::AudioPeak {
                    percent,
                    ..
                }) => {
                    self.peak = self.peak.max(percent);
                }
                void_core::CaptureMsg::Event(void_core::CaptureEvent::Fatal(msg)) => {
                    anyhow::bail!("{msg}")
                }
                void_core::CaptureMsg::Event(void_core::CaptureEvent::AudioLost { .. }) => {
                    anyhow::bail!("Windows не отдала звук процесса")
                }
                void_core::CaptureMsg::Packet(p) if p.track == TrackId::Mix => {
                    // ADTS, AAC-LC, 48 kHz stereo. Used only for inspecting the test tones.
                    let len = p.data.bytes.len() + 7;
                    ensure!(len < 8192, "Слишком большой пакет AAC");
                    self.file.write_all(&[
                        0xff,
                        0xf1,
                        0x4c,
                        0x80 | u8::try_from(len >> 11)?,
                        u8::try_from((len >> 3) & 255)?,
                        u8::try_from((len & 7) << 5)? | 0x1f,
                        0xfc,
                    ])?;
                    self.file.write_all(&p.data.bytes)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}
impl Drop for AudioProbe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.drain();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
