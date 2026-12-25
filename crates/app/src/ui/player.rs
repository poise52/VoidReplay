//! Control path and single-slot frame handoff for both egui viewports.
//! The WinRT player and D3D11 context never leave their owning worker.
mod compat;
mod inspect;
mod step;
use crossbeam_channel::{Receiver, Sender, bounded};
use eframe::{egui_wgpu::RenderState, wgpu};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use void_platform_win::playback::{Frame, Player, State};
use void_ui::{Playback, PlayerCommand as Cmd};

#[derive(Default)]
struct Mailbox {
    serial: u64,
    commands: Vec<Cmd>,
    state: Option<Result<State, String>>,
    warning: Option<String>,
    /// Aborts the probe behind a frame step once a newer command replaces it.
    interrupt: Arc<AtomicBool>,
    frame: Option<Frame>,
    decoded: u64,
    quit: bool,
    overlay: bool,
    fullscreen: bool,
}
impl Mailbox {
    fn push(&mut self, mut cmd: Cmd) {
        if matches!(cmd, Cmd::Open { .. } | Cmd::Close) {
            self.serial = self.serial.wrapping_add(1);
            self.commands.clear();
            self.frame = None;
            self.state = None;
            self.warning = None;
            self.decoded = 0;
            self.fullscreen = false;
        }
        if matches!(cmd, Cmd::Open { .. } | Cmd::Close | Cmd::Seek(_) | Cmd::Pause(false)) {
            self.interrupt.store(true, Ordering::Release);
        }
        // Frame steps are relative, unlike seeks. Coalesce bursts while a probe is running.
        if let Cmd::Step(delta) = &mut cmd {
            if let Some(Cmd::Step(prev)) = self.commands.iter().find(|c| matches!(c, Cmd::Step(_)))
            {
                *delta = delta.saturating_add(*prev).clamp(-64, 64);
            }
        } else if matches!(cmd, Cmd::Seek(_) | Cmd::Pause(false)) {
            self.commands.retain(|c| !matches!(c, Cmd::Step(_)));
        }
        // Keep only the last slider/seek value. A close or a new file always wins.
        self.commands.retain(|prev| std::mem::discriminant(prev) != std::mem::discriminant(&cmd));
        self.commands.push(cmd);
    }

    fn take(&mut self) -> Vec<Cmd> {
        self.interrupt.store(false, Ordering::Release);
        std::mem::take(&mut self.commands)
    }

    fn publish(
        &mut self,
        serial: u64,
        update: Result<State, String>,
        frame: Option<Frame>,
    ) -> bool {
        if serial != self.serial || self.quit {
            return false;
        }
        if frame.is_some() {
            self.frame = frame;
            self.decoded = self.decoded.saturating_add(1);
        }
        self.state = Some(update);
        true
    }
}

fn apply(
    player: &mut Option<Player>,
    cmd: Cmd,
) -> Result<(), void_platform_win::playback::PlaybackError> {
    match cmd {
        Cmd::Open { path, at_secs } => {
            *player = None;
            *player = Some(Player::open(&path, at_secs)?);
        }
        Cmd::Close => *player = None,
        control => {
            if let Some(p) = player {
                match control {
                    Cmd::Pause(b) => p.pause(b)?,
                    Cmd::Seek(t) => p.seek(t)?,
                    Cmd::Volume(v) => p.volume(v)?,
                    Cmd::Mute(b) => p.mute(b)?,
                    Cmd::Track(n) => p.track(n)?,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

const fn poll_interval(forced: bool, idle: bool) -> Duration {
    Duration::from_millis(match (forced, idle) {
        (true, _) => 0,
        (false, true) => 40,
        (false, false) => 14,
    })
}

fn run(shared: &Mutex<Mailbox>, rx: &Receiver<()>, ctx: &egui::Context) {
    // Declared first so the last player is released before WinRT shuts down.
    #[cfg(windows)]
    let mut runtime = None;
    let mut retry = compat::Retry::default();
    let mut steps = step::Timeline::default();
    let mut player = None;
    let mut last = Instant::now();
    let mut idle = false;
    loop {
        if player.is_none() && rx.recv().is_err() {
            break;
        }
        let (serial, commands, fullscreen, interrupt) = {
            let Ok(mut m) = shared.lock() else { break };
            if m.quit {
                break;
            }
            let _ = rx.try_recv();
            (m.serial, m.take(), m.fullscreen, Arc::clone(&m.interrupt))
        };
        let mut forced = !commands.is_empty();
        if matches!(commands.first(), Some(Cmd::Open { .. } | Cmd::Close)) {
            player = None;
            idle = false;
        }
        retry.observe(&commands);
        let mut warning = None;
        let result = (|| {
            for cmd in commands {
                #[cfg(windows)]
                if runtime.is_none() && matches!(cmd, Cmd::Open { .. }) {
                    runtime = Some(Player::worker_runtime()?);
                }
                if let Err(e) = steps.apply(player.as_mut(), &cmd, &interrupt) {
                    warning = Some(e.to_string());
                }
                if matches!(cmd, Cmd::Step(_)) {
                    continue;
                }
                // An invalid control must not shut down a healthy decoder.
                let opening = matches!(cmd, Cmd::Open { .. });
                if let Err(e) = apply(&mut player, cmd) {
                    if opening {
                        return Err(e);
                    }
                    warning = Some(e.to_string());
                }
            }
            let Some(p) = &mut player else { return Ok(None) };
            if let Err(e) = p.set_fullscreen(fullscreen) {
                warning = Some(format!("Прежний размер видео сохранён · {e}"));
                forced = true;
            }
            let frame = p.poll(poll_interval(forced, idle))?;
            if !forced && frame.is_none() && last.elapsed() < Duration::from_millis(150) {
                return Ok(None);
            }
            let next = p.state()?;
            if !forced && frame.is_none() && idle && next.paused {
                return Ok(None);
            }
            idle = next.paused;
            Ok::<_, void_platform_win::playback::PlaybackError>(Some((next, frame)))
        })();
        let (update, frame) = match result {
            Ok(None) => continue,
            Ok(Some((s, f))) => {
                if f.is_some() {
                    retry.decoded();
                }
                (Ok(s), f)
            }
            Err(e) => {
                player = None;
                match retry.reopen(shared, serial, ctx) {
                    Ok(Some(p)) => {
                        player = Some(p);
                        continue;
                    }
                    Ok(None) => (Err(e.to_string()), None),
                    Err(err) => (Err(format!("{e} · {err}")), None),
                }
            }
        };
        last = Instant::now();
        let wake = shared.lock().ok().and_then(|mut m| {
            if !m.publish(serial, update, frame) {
                return None;
            }
            // Frame-only updates must not overwrite warnings before the UI reads them.
            if forced {
                m.warning = warning;
            }
            Some(m.overlay)
        });
        if let Some(overlay) = wake {
            ctx.request_repaint_of(if overlay {
                super::overlay_id()
            } else {
                egui::ViewportId::ROOT
            });
        }
    }
}

/// Copies outlive a renderer that crashed or was killed while closing.
pub(super) fn clean_temp() {
    let _ = thread::Builder::new()
        .name("void-temp".into())
        .spawn(|| compat::sweep(&std::env::temp_dir()));
}

struct Worker {
    shared: Arc<Mutex<Mailbox>>,
    tx: Sender<()>,
    handle: Option<JoinHandle<()>>,
}
impl Worker {
    fn start(ctx: egui::Context) -> std::io::Result<Self> {
        let shared = Arc::new(Mutex::new(Mailbox::default()));
        let mailbox = Arc::clone(&shared);
        let (tx, rx) = bounded(1);
        let handle = thread::Builder::new()
            .name("void-player".into())
            .spawn(move || run(&mailbox, &rx, &ctx))?;
        Ok(Self { shared, tx, handle: Some(handle) })
    }
    fn send(&self, cmd: Cmd) {
        if let Ok(mut m) = self.shared.lock() {
            m.push(cmd);
        }
        let _ = self.tx.try_send(());
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut m) = self.shared.lock() {
            m.quit = true;
            m.interrupt.store(true, Ordering::Release);
        }
        let _ = self.tx.try_send(());
        if let Some(handle) = self.handle.take() {
            // The decoder owns its WinRT/D3D resources. A stalled driver must not
            // keep the entire disposable UI process alive on shutdown.
            let until = Instant::now() + Duration::from_millis(750);
            while !handle.is_finished() && Instant::now() < until {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                super::log("Плеер ещё завершает работу в своём потоке");
            }
        }
    }
}

struct VideoTexture {
    size: [u32; 2],
    image: wgpu::Texture,
    id: egui::TextureId,
    renderer: RenderState,
}
impl VideoTexture {
    fn new(rs: &RenderState, size: [u32; 2]) -> Self {
        let image = rs.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("VOID clip"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            view_formats: &[],
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        });
        let view = image.create_view(&wgpu::TextureViewDescriptor::default());
        let id = rs.renderer.write().register_native_texture(
            &rs.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        Self { size, image, id, renderer: rs.clone() }
    }
    fn upload(&self, f: &Frame) {
        self.renderer.queue.write_texture(
            self.image.as_image_copy(),
            &f.bgra,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * f.width),
                rows_per_image: Some(f.height),
            },
            self.image.size(),
        );
    }
}
impl Drop for VideoTexture {
    fn drop(&mut self) {
        self.renderer.renderer.write().free_texture(&self.id);
    }
}

#[derive(Default)]
pub(super) struct Hub {
    worker: Option<Worker>,
    inspector: inspect::Inspector,
    pub(super) playback: Option<Playback>,
    texture: Option<VideoTexture>,
    pub(super) uploads: u64,
    pub(super) decoded: u64,
    sound: Option<(f64, bool)>,
}
impl Hub {
    pub(super) fn command(&mut self, ctx: &egui::Context, cmd: Cmd, overlay: bool) {
        match &cmd {
            Cmd::Open { path, at_secs } => {
                self.inspector.forget();
                let (volume, muted) = self.sound.unwrap_or((1., false));
                self.playback = Some(Playback {
                    path: path.clone(),
                    texture: None,
                    size: [0, 0],
                    position: *at_secs,
                    duration: 0.,
                    paused: false,
                    ended: false,
                    volume,
                    muted,
                    tracks: 0,
                    track: 0,
                    check: void_ui::ClipCheck::Unchecked,
                    error: None,
                    warning: None,
                });
                self.uploads = 0;
                self.decoded = 0;
                if self.worker.is_none() {
                    match Worker::start(ctx.clone()) {
                        Ok(w) => self.worker = Some(w),
                        Err(e) => {
                            self.fail(format!("Не удалось открыть плеер · {e}"));
                            return;
                        }
                    }
                }
                if let Some(w) = &self.worker {
                    if let Ok(mut m) = w.shared.lock() {
                        m.overlay = overlay;
                        m.push(cmd);
                        m.push(Cmd::Volume(volume));
                        m.push(Cmd::Mute(muted));
                    }
                    let _ = w.tx.try_send(());
                }
                return;
            }
            Cmd::Inspect | Cmd::InspectFrames => {
                if let Some(s) = self.playback.as_mut() {
                    self.inspector.request(ctx, s, overlay, matches!(cmd, Cmd::InspectFrames));
                }
                return;
            }
            Cmd::Close => {
                self.close();
                return;
            }
            Cmd::Volume(value) => self.sound.get_or_insert((1., false)).0 = value.clamp(0., 1.),
            Cmd::Mute(muted) => self.sound.get_or_insert((1., false)).1 = *muted,
            _ => {}
        }
        if let Some(w) = &self.worker {
            w.send(cmd);
        }
    }
    pub(super) fn close(&mut self) {
        self.inspector.forget();
        if self.playback.take().is_some()
            && let Some(w) = &self.worker
        {
            w.send(Cmd::Close);
        }
        // Drop the binding on the next logic pass, after this frame was painted.
    }
    fn fail(&mut self, message: String) {
        super::log(&format!("Плеер · {message}"));
        if let Some(s) = &mut self.playback {
            s.warning = None;
            s.error = Some(message);
            s.paused = true;
        }
    }
    pub(super) fn poll(&mut self, rs: Option<&RenderState>, fullscreen: bool) {
        let Some(s) = &mut self.playback else {
            self.texture = None;
            return;
        };
        self.inspector.poll(s);
        let Some(w) = &self.worker else {
            return;
        };
        let (result, frame, warning) = {
            let Ok(mut m) = w.shared.lock() else { return };
            m.fullscreen = fullscreen;
            self.decoded = m.decoded;
            (m.state.take(), m.frame.take(), m.warning.clone())
        };
        match result {
            Some(Ok(v)) => {
                s.warning = warning;
                s.position = v.position;
                s.duration = v.duration;
                s.paused = v.paused;
                s.ended = v.ended;
                s.volume = v.volume;
                s.muted = v.muted;
                s.tracks = v.tracks;
                s.track = v.track;
            }
            Some(Err(message)) => {
                self.fail(message);
                return;
            }
            None => {
                s.warning = warning;
                return;
            }
        }
        if let Some(f) = frame {
            let Some(rs) = rs else {
                w.send(Cmd::Close);
                self.fail("Графическое устройство недоступно".to_owned());
                return;
            };
            let size = [f.width, f.height];
            if self.texture.as_ref().is_none_or(|t| t.size != size) {
                self.texture = Some(VideoTexture::new(rs, size));
            }
            if let Some(texture) = &self.texture {
                texture.upload(&f);
                s.texture = Some(texture.id);
                s.size = size;
                self.uploads = self.uploads.saturating_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows MediaPlayer, D3D11 and VOID_STEP_MEDIA or VOID_TEST_MEDIA"]
    fn frame_step_test_and_reopen_clips_on_the_same_worker() -> anyhow::Result<()> {
        let _runtime = Player::ui_runtime()?;
        let steps = std::env::var_os("VOID_STEP_MEDIA");
        if steps.is_some() {
            thread::spawn(step::tests::frame_step_test)
                .join()
                .map_err(|_| anyhow::anyhow!("frame step worker panicked"))??;
        }
        let path = std::path::PathBuf::from(
            std::env::var_os("VOID_TEST_MEDIA")
                .or(steps)
                .ok_or_else(|| anyhow::anyhow!("VOID_TEST_MEDIA or VOID_STEP_MEDIA required"))?,
        );
        // Restart the entire worker, not just the decoder within a worker.
        for count in [8, 1] {
            reopen(&path, count);
        }
        Ok(())
    }

    #[cfg(windows)]
    fn reopen(path: &std::path::Path, count: u32) {
        let ctx = egui::Context::default();
        let mut hub = Hub::default();
        hub.command(&ctx, Cmd::Mute(true), false);
        for n in 0..count {
            let at_secs = f64::from(n % 2);
            hub.command(&ctx, Cmd::Open { path: path.to_owned(), at_secs }, false);
            let worker = hub.worker.as_ref().unwrap();
            let start = Instant::now();
            loop {
                {
                    let m = worker.shared.lock().unwrap();
                    assert!(!matches!(&m.state, Some(Err(_))), "{:?}", m.state);
                    if m.decoded > 0 {
                        eprintln!("open {} decoded a frame", n + 1);
                        break;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(10), "no frame on open {}", n + 1);
                thread::sleep(Duration::from_millis(10));
            }
            if n % 2 == 0 {
                hub.close();
            }
        }
    }

    #[test]
    fn bounded_control_and_stale_frames() {
        let mut m = Mailbox::default();
        for n in 0..500 {
            m.push(Cmd::Seek(f64::from(n)));
            m.push(Cmd::Volume(0.5));
        }
        assert!(
            matches!(m.commands.as_slice(),[Cmd::Seek(t),Cmd::Volume(_)] if (*t-499.).abs()<f64::EPSILON)
        );
        let serial = m.serial;
        m.push(Cmd::Step(1));
        m.push(Cmd::Step(1));
        assert!(matches!(m.commands.last(), Some(Cmd::Step(2))));
        m.push(Cmd::Seek(1.));
        assert!(!m.commands.iter().any(|cmd| matches!(cmd, Cmd::Step(_))));
        m.push(Cmd::Close);
        assert!(!m.publish(serial, Err("старый файл".into()), None));
        assert!(m.state.is_none());
        assert!(matches!(m.commands.as_slice(), [Cmd::Close]));
    }

    #[test]
    fn only_a_new_position_or_clip_stops_a_frame_step() {
        let mut m = Mailbox::default();
        for (cmd, stops) in [
            (Cmd::Step(1), false),
            (Cmd::Volume(0.5), false),
            (Cmd::Pause(true), false),
            (Cmd::Pause(false), true),
            (Cmd::Seek(1.), true),
            (Cmd::Close, true),
        ] {
            m.take();
            assert!(!m.interrupt.load(Ordering::Acquire));
            m.push(cmd);
            assert_eq!(m.interrupt.load(Ordering::Acquire), stops);
        }
    }
}
