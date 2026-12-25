// Module: void-engine
// Purpose: Capture session orchestrator tying a void_core::Capture implementation, replay ring buffer, request lifecycle, and storage export jobs together.
// Key items: Status, Update, Session, Session::start, Session::send, Session::stop.
// Notes: Uses bounded channels, RAII JobGuard/Drop shutdown, single shared packet ownership between replay and normal recording, and emits UI status/log updates safely without unsafe code.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::{Receiver, Sender, bounded, select};
use serde::Serialize;
use void_core::{
    Budget, Capture, CaptureCommand, CaptureEvent, CaptureJob, CaptureMsg, Packet, Request,
    STALL_SECONDS, Settings, Source, Track, TrackId, US, WindowHandle, encoder_reserve,
    trim_history,
};
use void_storage::{Job, Results, WriteCommand};

const UPDATE_CAPACITY: usize = 256;
const MAX_JOBS: usize = 4;

#[derive(Default)]
struct ClipCooldown {
    accepted_at: i64,
    interval_us: i64,
    logged: bool,
}

impl ClipCooldown {
    fn start(t: i64, before: i64) -> Self {
        Self { accepted_at: t, interval_us: before.clamp(1, 3) * US, logged: false }
    }

    fn remaining_ms(&self, t: i64, video_end: i64) -> u64 {
        // Preserve queued hotkey timestamps, and never let audio alone re-enable
        // saving when the game stops presenting new frames.
        let fresh = t.min(video_end).saturating_sub(self.accepted_at).max(0);
        u64::try_from(self.interval_us - fresh).unwrap_or_default().div_ceil(1000)
    }
}

struct JobGuard(Arc<AtomicUsize>);

impl JobGuard {
    fn acquire(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(counter))
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Default, Serialize, serde::Deserialize, Clone)]
pub struct Status {
    #[serde(skip)]
    pub overlay_filter: i32,
    #[serde(rename = "clipCooldownMs")]
    pub clip_cooldown_ms: u64,
    #[serde(default)]
    pub encoder: Option<void_core::Encoder>,
    pub active: bool,
    pub replay: bool,
    #[serde(default)]
    pub waiting: bool,
    pub recording: bool,
    pub paused: bool,
    pub seconds: f64,
    pub elapsed: f64,
    pub peaks: [i32; 3],
    #[serde(default)]
    pub mic_lost: bool,
    #[serde(default)]
    pub game_lost: bool,
    pub drops: i32,
    #[serde(default)]
    pub resize_drops: i32,
    pub memory: usize,
    #[serde(default)]
    pub video_frames: u64,
    #[serde(default)]
    pub audio_packets: u64,
}

#[derive(Debug)]
pub enum Update {
    State(Status),
    Info(String),
    Log(String),
    Done,
}

#[derive(Debug)]
pub struct Session {
    mic_muted: Arc<AtomicBool>,
    tx: Option<Sender<(CaptureCommand, i64)>>,
    pub rx: Receiver<Update>,
    handle: Option<JoinHandle<()>>,
    diagnostic_idle: Arc<AtomicBool>,
}

impl Session {
    #[must_use]
    pub fn start(
        capture: impl Capture + 'static,
        settings: Settings,
        source: Source,
        initial: CaptureCommand,
        out: Results,
        budget: Budget,
    ) -> Self {
        let (tx, cmd_rx) = bounded(64);
        let (update_tx, update_rx) = bounded(UPDATE_CAPACITY);
        let controller =
            Controller::new(Box::new(capture), settings, &source, update_tx.clone(), out, budget);
        let diagnostic_idle = Arc::clone(&controller.clock.diagnostic_idle);
        let mic_muted = Arc::new(AtomicBool::new(false));
        let mute_control = Arc::clone(&mic_muted);
        let handle = thread::spawn(move || {
            controller.run(source, &cmd_rx, initial, &mute_control);
            let _ = update_tx.try_send(Update::Done);
        });
        Self { tx: Some(tx), rx: update_rx, handle: Some(handle), diagnostic_idle, mic_muted }
    }

    pub fn set_mic_muted(&self, muted: bool) {
        self.mic_muted.store(muted, Ordering::Release);
    }

    #[must_use]
    pub fn send(&self, cmd: CaptureCommand, timestamp_us: i64) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.try_send((cmd, timestamp_us)).is_ok())
    }

    /// Exercise the ordinary inactivity path without injecting system input.
    #[doc(hidden)]
    pub fn diagnostic_idle(&self, enable: bool) {
        self.diagnostic_idle.store(enable, Ordering::Release);
    }

    pub fn stop(&mut self) {
        // A full queue must not block shutdown. Disconnect after all accepted commands.
        self.tx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Queued packets share their payloads with the replay ring.
fn writer_capacity(fps: i32, tracks: usize) -> usize {
    // 48 kHz audio in blocks of 1024 samples.
    const AAC_PER_SECOND: usize = 47;
    let video = usize::try_from(fps).unwrap_or(120);
    (video + tracks.saturating_sub(1) * AAC_PER_SECOND) * STALL_SECONDS
}

enum Target {
    Window(String),
    Monitor(WindowHandle),
}

impl Target {
    fn from_source(source: &Source) -> Self {
        if source.monitor {
            Self::Monitor(source.window_handle())
        } else {
            Self::Window(source.exe.clone())
        }
    }

    fn label(&self, capture: &dyn Capture) -> String {
        match self {
            Self::Window(exe) if exe.is_empty() => "Приложение".into(),
            Self::Window(exe) => exe.clone(),
            Self::Monitor(handle) => {
                capture.application(*handle).unwrap_or_else(|| "Рабочий стол".into())
            }
        }
    }
}

const FRAME_TIMEOUT: i64 = 8 * US;
const IDLE_MS: u32 = 300_000;

/// Commands, video and AAC packets all use the same monotonic time base.
/// Exclude idle gaps once, at the next keyframe, so a saved clip can span
/// multiple breaks without a frozen picture or an extra audio-only tail.
#[derive(Default)]
struct CaptureClock {
    started: i64,
    skipped: i64,
    earliest: i64,
    frozen: Option<i64>,
    video_idle: Arc<AtomicBool>,
    audio_idle: Arc<AtomicBool>,
    audio_until: i64,
    diagnostic_idle: Arc<AtomicBool>,
}

impl CaptureClock {
    fn at(&self, raw: i64) -> i64 {
        // A hotkey enqueued just before the first resumed packet belongs
        // exactly at the join, never several minutes back in the history.
        let t = raw.max(self.earliest).saturating_sub(self.skipped);
        self.frozen.map_or(t, |end| t.min(end))
    }

    fn set_video_idle(&mut self, idle: bool, now_us: i64) {
        if self.video_idle.swap(idle, Ordering::AcqRel) && !idle {
            // The WGC frame pool can still contain frames from before idle.
            self.earliest = now_us;
            // Prime WASAPI in parallel with WGC. If the game is still
            // minimized, do not capture audio indefinitely.
            self.audio_until = now_us.saturating_add(2 * US);
            self.audio_idle.store(false, Ordering::Release);
        }
    }

    fn resume(&mut self, pts: i64) {
        if let Some(end) = self.frozen.take() {
            self.skipped = pts.saturating_sub(end).max(self.skipped);
            self.earliest = pts;
            self.audio_idle.store(false, Ordering::Release);
        }
    }
}

struct ClipOrigin {
    game: String,
    history_only: bool,
}

impl ClipOrigin {
    // At keypress the source can already be stalled, or the replay clock
    // can be paused exactly at the last video packet. Preserve that history
    // without suggesting that the missing interval was recorded.
    const fn history_only(waiting: bool, key: i64, last_frame: i64) -> bool {
        waiting || key.saturating_sub(last_frame) > 2 * US
    }

    const fn confirmation(&self) -> &'static str {
        if self.history_only {
            "Клип сохранён · до паузы"
        } else {
            "Клип сохранён"
        }
    }
}

struct Controller {
    capture: Box<dyn Capture>,
    clock: CaptureClock,
    cfg: Settings,
    target: Target,
    recording_game: String,
    status: Status,
    tracks: Vec<Track>,
    budget: Budget,
    updates: Sender<Update>,
    out: Results,
    ring: VecDeque<Packet>,
    ids: VecDeque<i64>,
    requests: VecDeque<Request>,
    // Same order as the immutable ranges retained by void_core::trim_history.
    clip_origins: VecDeque<ClipOrigin>,
    clip_cooldown: ClipCooldown,
    last: [i64; TrackId::COUNT],
    writer: Option<Sender<WriteCommand>>,
    running_from: Option<i64>,
    written: i64,
    rec_start: i64,
    cut: Option<(i64, bool)>,
    pending_audio: VecDeque<Packet>,
    jobs: Arc<AtomicUsize>,
    replay_from: i64,
}

impl Controller {
    fn publish(&self, update: Update) {
        // Sole producer. Reserve the last slot for Update::Done even with a hidden UI.
        if self.updates.len() < UPDATE_CAPACITY - 1 {
            let _ = self.updates.try_send(update);
        }
    }

    fn note(&self, text: impl Into<String>) {
        let msg = text.into();
        self.publish(Update::Info(msg.clone()));
        self.publish(Update::Log(msg));
    }

    fn publish_state(&mut self, t: i64) {
        self.status.clip_cooldown_ms =
            self.clip_cooldown.remaining_ms(t, self.last_for(TrackId::Video));
        if self.updates.len() < 4 {
            self.publish(Update::State(self.status.clone()));
        }
    }

    fn job(&self, game: String) -> Job {
        Job {
            dir: PathBuf::from(&self.cfg.dir),
            game,
            fps: self.cfg.fps,
            format: self.cfg.format.clone(),
            tracks: self.tracks.clone(),
        }
    }

    fn ready(&self) -> bool {
        self.tracks.len() == self.cfg.expected_track_count()
    }

    fn last_for(&self, track: TrackId) -> i64 {
        self.last.get(track.as_index()).copied().unwrap_or(0)
    }

    fn start_writer(&mut self) -> bool {
        let (tx, rx) = bounded(writer_capacity(self.cfg.fps, self.tracks.len()));
        let job = self.job(self.recording_game.clone());
        let out = self.out.clone();
        if let Err(error) = thread::Builder::new().name("VOID record".into()).spawn(move || {
            let _ = out.send(job.record(&rx));
        }) {
            self.close_writer();
            self.note(format!("Не удалось запустить запись · {error}"));
            return false;
        }
        self.writer = Some(tx);
        true
    }

    fn close_writer(&mut self) {
        self.cut = None;
        self.pending_audio.clear();
        if let Some(tx) = self.writer.take() {
            if tx.send_timeout(WriteCommand::Finish, Duration::from_secs(2)).is_ok() {
                self.note("Запись выключена");
            } else {
                self.note("Запись прервана. Проверьте незавершённые файлы");
            }
        }
        self.running_from = None;
        self.status.recording = false;
        self.status.paused = false;
    }

    fn write(&mut self, packet: &Packet) {
        if self.cut.is_some_and(|(t, _)| packet.pts_us >= t)
            || !self.status.recording
            || self.status.paused
            || packet.pts_us < self.rec_start
        {
            return;
        }
        let starting = self.writer.is_none();
        let origin = if let Some(base) = self.running_from {
            base
        } else {
            if !packet.is_idr() || !self.ready() {
                return;
            }
            if starting && !self.start_writer() {
                return;
            }
            self.rec_start = packet.pts_us;
            let base = packet.pts_us.saturating_sub(self.written);
            self.running_from = Some(base);
            base
        };
        let rel_us = packet.pts_us.saturating_sub(origin);
        if rel_us < 0 {
            return;
        }
        if self
            .writer
            .as_ref()
            .is_some_and(|tx| tx.try_send(WriteCommand::Data(packet.clone(), rel_us)).is_err())
        {
            self.writer = None;
            self.close_writer();
            self.note("Запись остановлена. Диск не успевает или файл недоступен");
            return;
        }
        if starting {
            self.note("Запись включена");
        }
        self.written = self.written.max(rel_us.saturating_add(packet.duration_us));
    }

    fn push(&mut self, packet: Packet) {
        if packet.track == TrackId::Video {
            self.status.video_frames = self.status.video_frames.saturating_add(1);
        } else if packet.track.is_audio() {
            self.status.audio_packets = self.status.audio_packets.saturating_add(1);
        }
        if let Some(slot) = self.last.get_mut(packet.track.as_index()) {
            *slot = packet.pts_us.saturating_add(packet.duration_us);
        }
        let video_last = self.last_for(TrackId::Video);
        if packet.track.is_audio()
            && packet.pts_us >= video_last
            && self.status.recording
            && !self.status.paused
        {
            if self.pending_audio.len() < 1700 {
                self.pending_audio.push_back(packet.clone());
            }
        } else {
            self.write(&packet);
            if matches!(packet.track, TrackId::Video) {
                while self.pending_audio.front().is_some_and(|q| q.pts_us < video_last) {
                    if let Some(queued) = self.pending_audio.pop_front() {
                        self.write(&queued);
                    }
                }
            }
        }
        self.finish_cut(packet.pts_us);
        if (!self.status.replay && self.requests.is_empty()) || packet.pts_us < self.replay_from {
            return;
        }
        if packet.is_idr() {
            self.ids.push_back(packet.pts_us);
        }
        if !self.ids.is_empty() {
            self.ring.push_back(packet);
        }
    }

    fn finish_cut(&mut self, current_us: i64) {
        let Some((cut_at, pause)) = self.cut else {
            return;
        };
        if self.tracks.iter().any(|t| self.last_for(t.id) < cut_at)
            && current_us < cut_at.saturating_add(US)
        {
            return;
        }
        self.cut = None;
        if pause {
            self.status.paused = true;
            self.pending_audio.clear();
            self.running_from = None;
            self.note("Запись на паузе");
        } else {
            self.close_writer();
        }
    }

    fn sweep(&mut self) {
        let video_last = self.last_for(TrackId::Video);
        let cutoff = if self.status.replay {
            video_last.saturating_sub(self.cfg.before.saturating_add(1).saturating_mul(US))
        } else {
            i64::MAX
        };
        trim_history(
            &mut self.ids,
            &mut self.ring,
            &self.requests,
            &self.budget,
            cutoff,
            encoder_reserve(self.cfg.mbps),
        );
        if !self.status.replay && self.requests.is_empty() {
            self.ring.clear();
            self.ids.clear();
        }
        #[allow(clippy::cast_precision_loss)]
        let us_f64 = US as f64;
        self.status.seconds = if self.status.replay {
            self.ids.front().map_or(0.0, |&t| {
                #[allow(clippy::cast_precision_loss)]
                let secs = video_last.saturating_sub(t).max(0) as f64 / us_f64;
                secs
            })
        } else {
            0.0
        };
        #[allow(clippy::cast_precision_loss)]
        {
            self.status.elapsed = self.written as f64 / us_f64;
        }
        self.status.memory = self.budget.used();
    }

    fn clip(&mut self, t: i64) {
        if !self.status.replay {
            self.note("Клип не сохранён · повтор выключен");
            return;
        }
        let video_end = self.last_for(TrackId::Video);
        // A hotkey can arrive in the gap between the last frame and the
        // standby timer. Save the captured history right up to that frame.
        let history_only = ClipOrigin::history_only(self.status.waiting, t, video_end);
        let t = if history_only { t.min(video_end) } else { t };
        let wait_ms = self.clip_cooldown.remaining_ms(t, video_end);
        if wait_ms != 0 {
            if !self.clip_cooldown.logged {
                self.clip_cooldown.logged = true;
                self.publish(Update::Log(format!(
                    "Повторное нажатие пропущено · осталось {wait_ms} мс"
                )));
            }
            return;
        }
        let reserve = encoder_reserve(self.cfg.mbps);
        if !self.budget.fits(reserve) {
            self.sweep();
        }
        if video_end == 0 || !self.ready() {
            self.note("Клип не сохранён · буфер ещё не готов");
            return;
        }
        let Some(request) = Request::mark(&self.ids, t, self.cfg.before.saturating_mul(US)) else {
            self.note("Клип не сохранён · ожидаю ключевой кадр");
            return;
        };
        if self.jobs.load(Ordering::Acquire).saturating_add(self.requests.len()) >= MAX_JOBS {
            self.note("Сохраняются четыре клипа. Подождите завершения");
            return;
        }
        if !self.budget.fits(reserve) {
            self.note("Недостаточно места в буфере для нового запроса");
            return;
        }
        // A request is immutable once accepted. Drain only samples that were
        // captured by the trigger time, including the delayed WASAPI packets.
        // Resolve at the hotkey, before audio drain/export or a focus change.
        let game = self.target.label(&*self.capture);
        self.clip_origins.push_back(ClipOrigin { game, history_only });
        self.requests.push_back(request);
        self.clip_cooldown = ClipCooldown::start(t, self.cfg.before);
        self.note("Сохраняю клип…");
        let current = self.clock.at(self.capture.now());
        self.publish_state(current);
        self.export(self.clock.audio_idle.load(Ordering::Acquire), current);
    }

    fn export(&mut self, force: bool, current_us: i64) {
        let limit = self.tracks.iter().map(|t| self.last_for(t.id)).min().unwrap_or(0);
        let video_last = self.last_for(TrackId::Video);
        while self
            .requests
            .front()
            .is_some_and(|r| force || r.end_us <= limit || current_us.saturating_sub(r.end_us) > US)
        {
            let Some(request) = self.requests.pop_front() else {
                break;
            };
            let end = request.end_us.min(video_last);
            let mut list = request.packets(&self.ring, end);
            let marks = [end.saturating_sub(request.start_us)];
            let origin = self.clip_origins.pop_front().unwrap_or_else(|| ClipOrigin {
                game: self.target.label(&*self.capture),
                history_only: true,
            });
            let confirmation = origin.confirmation();
            let job = self.job(origin.game);
            let out = self.out.clone();
            let guard = JobGuard::acquire(&self.jobs);
            if let Err(error) = thread::Builder::new().name("VOID clip".into()).spawn(move || {
                list.sort_by_key(|p| (p.pts_us, p.track));
                let result = job
                    .clip(list, request.start_us, &marks)
                    .map(|text| text.replacen("Видео сохранено", confirmation, 1));
                drop(guard);
                let _ = out.send(result);
            }) {
                self.note(format!("Не удалось запустить сохранение клипа · {error}"));
            }
        }
    }

    fn act(&mut self, cmd: CaptureCommand, t: i64) -> bool {
        match cmd {
            CaptureCommand::Replay => {
                self.status.replay = !self.status.replay;
                if self.status.replay {
                    self.replay_from = t;
                    self.note("Мгновенный повтор включён");
                } else {
                    self.export(true, t);
                    self.ids.clear();
                    self.ring.clear();
                    self.clip_cooldown = ClipCooldown::default();
                    self.note("Повтор выключен");
                }
            }
            CaptureCommand::Clip => self.clip(t),
            CaptureCommand::Record => {
                if self.status.recording {
                    if self.writer.is_none() {
                        self.close_writer();
                        self.note("Запись отменена до первого ключевого кадра");
                    } else if self.status.paused {
                        self.close_writer();
                    } else {
                        self.cut = Some((t, false));
                    }
                } else {
                    self.recording_game = self.target.label(&*self.capture);
                    self.rec_start = t;
                    self.written = 0;
                    self.status.recording = true;
                }
            }
            CaptureCommand::Pause if self.status.recording => {
                if self.status.paused {
                    self.status.paused = false;
                    self.rec_start = t;
                    self.note("Запись продолжится со следующего ключевого кадра");
                } else if self.cut.is_none() {
                    self.cut = Some((t, true));
                }
            }
            CaptureCommand::Mark if self.status.recording && !self.status.paused => {
                if let Some(writer) = &self.writer {
                    if writer.try_send(WriteCommand::Mark(self.written)).is_ok() {
                        self.note("Метка добавлена");
                    } else {
                        self.note("Не удалось поставить метку");
                    }
                }
            }
            CaptureCommand::Stop => return true,
            _ => self.note("Сначала начните запись"),
        }
        !self.status.recording && !self.status.replay
    }

    fn new(
        capture: Box<dyn Capture>,
        settings: Settings,
        source: &Source,
        updates: Sender<Update>,
        out: Results,
        budget: Budget,
    ) -> Self {
        budget.resize(settings.mbps, settings.before);
        let started = capture.now();
        Self {
            capture,
            clock: CaptureClock { started, ..CaptureClock::default() },
            cfg: settings,
            target: Target::from_source(source),
            recording_game: String::new(),
            status: Status { active: true, ..Default::default() },
            tracks: Vec::new(),
            budget,
            updates,
            out,
            ring: VecDeque::new(),
            ids: VecDeque::new(),
            requests: VecDeque::new(),
            clip_origins: VecDeque::new(),
            clip_cooldown: ClipCooldown::default(),
            last: [0; TrackId::COUNT],
            writer: None,
            running_from: None,
            written: 0,
            rec_start: 0,
            cut: None,
            pending_audio: VecDeque::new(),
            jobs: Arc::new(AtomicUsize::new(0)),
            replay_from: 0,
        }
    }

    fn wait_for_video(&mut self, idle: bool) {
        if self.status.waiting {
            return;
        }
        let end = self.last_for(TrackId::Video).max(self.clock.started);
        self.export(!idle, end);
        self.clock.frozen = Some(end);
        // On a live source the mixer holds back 100 ms plus AAC latency.
        // Give it a bounded drain before suspending the clients. A stalled
        // source has already drained its audio for eight seconds.
        if idle {
            self.clock.audio_until = end.saturating_add(self.clock.skipped).saturating_add(300_000);
        } else {
            self.clock.audio_until = 0;
            self.clock.audio_idle.store(true, Ordering::Release);
        }
        self.status.waiting = true;
        self.status.peaks = [0; 3];
        self.pending_audio.clear();
        // WASAPI can run ahead of the last available video sample. Remove
        // precisely that tail before later packets are retimed across the gap.
        self.ring.retain(|p| !p.track.is_audio() || p.pts_us.saturating_add(p.duration_us) <= end);
        for last in &mut self.last {
            *last = (*last).min(end);
        }
        self.publish(Update::Log(if idle {
            "Повтор · ожидание активности после простоя".into()
        } else {
            "Захват · ожидание кадров от выбранного источника".into()
        }));
    }

    fn receive(&mut self, mut packet: Packet) {
        if packet.pts_us < self.clock.earliest {
            return;
        }
        let end = self.last_for(TrackId::Video);
        if self.status.waiting && packet.track.is_audio() {
            packet.pts_us = packet.pts_us.saturating_sub(self.clock.skipped);
            if packet.pts_us.saturating_add(packet.duration_us) <= end {
                self.push(packet);
            }
            return;
        }
        if self.clock.video_idle.load(Ordering::Acquire) {
            return;
        }
        if packet.track == TrackId::Video
            && end != 0
            && self.clock.at(packet.pts_us).saturating_sub(end) >= FRAME_TIMEOUT
        {
            // Windows can suspend the timer itself during sleep.
            self.wait_for_video(false);
        }
        if self.status.waiting {
            if !packet.is_idr() || self.clock.at(packet.pts_us) < end {
                return;
            }
            self.export(true, end);
            self.clock.resume(packet.pts_us);
            self.status.waiting = false;
            self.publish(Update::Log("Захват · кадры снова поступают, история сохранена".into()));
        }
        packet.pts_us = self.clock.at(packet.pts_us);
        self.push(packet);
    }

    fn heartbeat(&mut self, wall: i64, idle_ms: Option<u32>) {
        // Never suspend a recording just because its user is not interacting.
        // The grace period also covers a deliberate launch on an idle desktop.
        // A stalled source may restart on its own. In contrast, a true
        // idle sleep ends only after input, never on a failed Win32 query.
        let inactive = if self.clock.video_idle.load(Ordering::Acquire) {
            idle_ms.is_none_or(|ms| ms >= 5000)
        } else {
            idle_ms.is_some_and(|ms| ms >= IDLE_MS)
        };
        let idle = self.status.replay
            && !self.status.recording
            && (self.clock.diagnostic_idle.load(Ordering::Acquire)
                || (wall.saturating_sub(self.clock.started) >= i64::from(IDLE_MS) * 1000
                    && inactive));
        let last = self.last_for(TrackId::Video).max(self.clock.started);
        if idle || self.clock.at(wall).saturating_sub(last) >= FRAME_TIMEOUT {
            self.wait_for_video(idle);
        }
        self.clock.set_video_idle(idle, wall);
        if self.status.waiting && wall >= self.clock.audio_until {
            self.clock.audio_idle.store(true, Ordering::Release);
        }
        let t = self.clock.at(wall);
        // No more audio will arrive in standby. A pending manual pause or
        // stop must still complete without waiting for the next keyframe.
        if self.status.waiting
            && let Some((cut, _)) = self.cut
        {
            self.finish_cut(cut.saturating_add(US));
        } else {
            self.finish_cut(t);
        }
        self.export(self.clock.audio_idle.load(Ordering::Acquire), t);
        self.sweep();
        self.publish_state(t);
    }

    fn audio_lost(&mut self, channel: usize) {
        if let Some(peak) = self.status.peaks.get_mut(channel) {
            *peak = 0;
        }
        let text = match channel {
            0 => {
                self.status.game_lost = true;
                "Windows не отдала звук игры. Захват продолжается без него."
            }
            1 => {
                self.status.mic_lost = true;
                "Микрофон недоступен. Захват продолжается без голоса."
            }
            _ => "Голосовой чат недоступен. Захват продолжается без него.",
        };
        self.note(text);
    }

    fn dropped(&mut self, count: i32, resize: bool) {
        self.status.drops = self.status.drops.saturating_add(count);
        if resize {
            self.status.resize_drops = self.status.resize_drops.saturating_add(count);
            return;
        }
        let busy = self.status.drops.saturating_sub(self.status.resize_drops);
        if busy == 1 || busy % 60 == 0 {
            self.publish(Update::Log(format!(
                "Заняты все поверхности кодировщика · пропущено за сеанс {busy}"
            )));
        }
    }

    fn run(
        mut self,
        source: Source,
        cmd_rx: &Receiver<(CaptureCommand, i64)>,
        init: CaptureCommand,
        mic_muted: &Arc<AtomicBool>,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(1024);
        self.act(init, self.clock.started);
        let monitor = source.monitor;
        let threads = self.capture.start(CaptureJob {
            source,
            settings: self.cfg.clone(),
            tx,
            stop: Arc::clone(&stop),
            budget: self.budget.clone(),
            video_idle: Arc::clone(&self.clock.video_idle),
            audio_idle: Arc::clone(&self.clock.audio_idle),
            mic_muted: Arc::clone(mic_muted),
        });

        let mut ends = threads.len();
        let mut stopping = false;
        let timer = crossbeam_channel::tick(Duration::from_millis(100));
        let disconnected = crossbeam_channel::never();
        while ends > 0 {
            let commands = if stopping { &disconnected } else { cmd_rx };
            select! {
                recv(commands) -> action => {
                    if let Ok((cmd, t)) = action {
                        stopping = self.act(cmd, self.clock.at(t));
                    } else {
                        stopping = true;
                    }
                },
                recv(rx) -> msg => match msg {
                    Ok(CaptureMsg::Track(track)) => {
                        self.tracks.push(track);
                        self.tracks.sort_by_key(|x| x.id);
                    }
                    Ok(CaptureMsg::Packet(packet)) => self.receive(packet),
                    Ok(CaptureMsg::Event(event)) => match event {
                        CaptureEvent::Fatal(text) | CaptureEvent::SourceClosed(text) => {
                            self.note(text);
                            stopping = true;
                        }
                        CaptureEvent::OverlayFilter(id) if monitor && id >= 0 => {
                            self.status.overlay_filter = id;
                            self.publish_state(self.clock.at(self.capture.now()));
                        }
                        CaptureEvent::EncoderSelected(encoder) => {
                            self.status.encoder = Some(encoder);
                            if self.cfg.encoder == void_core::Encoder::Auto && encoder == void_core::Encoder::Cpu {
                                self.note("Аппаратный кодировщик недоступен. VOID использует процессор. Для снижения нагрузки включите Potato Mode.");
                            }
                            self.publish_state(self.clock.at(self.capture.now()));
                        }
                        CaptureEvent::VideoResize => self.dropped(1, true),
                        CaptureEvent::VideoDrops(count) => self.dropped(count, false),
                        CaptureEvent::AudioPeak { channel, percent } if !self.status.waiting => {
                            if let Some(slot) = self.status.peaks.get_mut(channel) {
                                *slot = percent;
                            }
                        }
                        CaptureEvent::AudioLost { channel } => self.audio_lost(channel),
                        CaptureEvent::Log(text) => {
                            self.publish(Update::Log(text));
                        }
                        _ => {}
                    },
                    Ok(CaptureMsg::End) => {
                        ends = ends.saturating_sub(1);
                        stopping = true;
                    }
                    Err(_) => break,
                },
                recv(timer) -> _ => {
                    if !stopping {
                        self.heartbeat(self.capture.now(), self.capture.idle_ms());
                        stopping = !self.status.recording && !self.status.replay;
                    }
                }
            }
            if stopping {
                stop.store(true, Ordering::Release);
            }
        }
        self.export(true, self.clock.at(self.capture.now()));
        self.close_writer();
        for handle in threads {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod scenarios;

#[cfg(test)]
mod tests {
    use super::*;
    use scenarios::Fake;

    fn replay() -> Controller {
        let source = Source {
            id: "w:1:1".into(),
            pid: 1,
            hwnd: 1,
            monitor: false,
            name: String::new(),
            exe: "fixture.exe".into(),
            path: String::new(),
        };
        let mut ctl = Controller::new(
            Box::new(Fake::silent(US)),
            Settings::default(),
            &source,
            bounded(16).0,
            bounded(1).0,
            Budget::default(),
        );
        assert!(!ctl.act(CaptureCommand::Replay, US));
        ctl
    }

    fn sample(track: TrackId, pts_us: i64, key: bool) -> Packet {
        Packet {
            track,
            pts_us,
            key,
            duration_us: US,
            data: Budget::default().allocate(b"fixture").unwrap(),
        }
    }

    #[test]
    fn identifies_history_saved_during_an_outage_even_if_the_clock_is_frozen() {
        let label = |waiting, key| {
            ClipOrigin {
                game: String::new(),
                history_only: ClipOrigin::history_only(waiting, key, 5 * US),
            }
            .confirmation()
        };
        assert_eq!(label(false, 5 * US + 50_000), "Клип сохранён");
        assert_eq!(label(false, 9 * US), "Клип сохранён · до паузы");
        assert_eq!(label(true, 5 * US), "Клип сохранён · до паузы");
    }

    #[test]
    fn losing_any_input_keeps_the_replay_running() {
        let mut ctl = replay();
        let (tx, rx) = bounded(16);
        ctl.updates = tx;
        ctl.status.peaks = [40; 3];
        for channel in 0..3 {
            ctl.audio_lost(channel);
        }
        assert!(ctl.status.replay && ctl.status.active);
        assert!(ctl.status.game_lost && ctl.status.mic_lost);
        assert_eq!(ctl.status.peaks, [0; 3]);
        assert_eq!(rx.try_iter().filter(|u| matches!(u, Update::Info(_))).count(), 3);
    }

    #[test]
    fn empty_buffer_never_acknowledges_a_saved_clip() {
        let mut ctl = replay();
        let (tx, rx) = bounded(16);
        ctl.updates = tx;
        ctl.clip(2 * US);
        assert!(ctl.requests.is_empty() && ctl.jobs.load(Ordering::Acquire) == 0);
        let messages: Vec<_> = rx
            .try_iter()
            .filter_map(|u| match u {
                Update::Info(line) => Some(line),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["Клип не сохранён · буфер ещё не готов"]);
    }

    #[test]
    fn fullscreen_video_handoffs_preserve_every_audio_clock_in_replay() {
        // Two opens and closes with holds like the 0.79–1.08 s observed
        // in exclusive mode. Video may stop. Each AAC clock runs at 48 kHz.
        let mut ctl = replay();
        let tracks = [TrackId::Mix, TrackId::Game, TrackId::Mic, TrackId::Chat];
        let video_at = |n: i64| US + n * US / 60;
        let audio_at = |n: i64| US + n * 1024 * US / 48_000;
        let mut block = 0;
        for frame in 0..480 {
            let end = video_at(frame + 1);
            if !matches!(frame, 30..=76 | 150..=212 | 270..=331 | 390..=453) {
                let mut video = sample(TrackId::Video, video_at(frame), frame % 120 == 0);
                video.duration_us = end - video.pts_us;
                ctl.receive(video);
            }
            while audio_at(block) < end {
                for track in tracks {
                    let mut packet = sample(track, audio_at(block), true);
                    packet.duration_us = audio_at(block + 1) - packet.pts_us;
                    ctl.receive(packet);
                }
                block += 1;
            }
            ctl.heartbeat(end, Some(0));
            assert!(ctl.status.replay && !ctl.status.waiting);
        }
        assert_eq!(ctl.clock.skipped, 0);
        assert_eq!(block, 375);
        for track in tracks {
            let mut audio = ctl.ring.iter().filter(|packet| packet.track == track);
            for n in 0..block {
                let timing = audio.next().map(|p| (p.pts_us, p.pts_us + p.duration_us));
                assert_eq!(timing, Some((audio_at(n), audio_at(n + 1))), "{track:?} block {n}");
            }
            assert!(audio.next().is_none());
        }
    }

    #[test]
    fn missing_frames_preserve_history_but_never_fill_it_with_idle_audio() {
        let mut ctl = replay();
        ctl.receive(sample(TrackId::Video, US, true));
        ctl.receive(sample(TrackId::Mix, US, true));
        ctl.receive(sample(TrackId::Mix, 2 * US, true));
        ctl.heartbeat(10 * US, Some(0));
        assert!(ctl.status.active && ctl.status.waiting && ctl.status.replay);
        assert!(!ctl.clock.video_idle.load(Ordering::Acquire));
        assert!(ctl.clock.audio_idle.load(Ordering::Acquire));
        assert_eq!(ctl.ring.len(), 2);
        ctl.receive(sample(TrackId::Video, 29 * US, false));
        ctl.receive(sample(TrackId::Mix, 29 * US, true));
        assert!(ctl.status.waiting);
        ctl.receive(sample(TrackId::Video, 30 * US, true));
        ctl.receive(sample(TrackId::Mix, 29 * US, true));
        ctl.receive(sample(TrackId::Mix, 30 * US, true));
        assert!(!ctl.status.waiting);
        assert!(!ctl.clock.audio_idle.load(Ordering::Acquire));
        assert_eq!(ctl.clock.at(27 * US), 2 * US);
        assert_eq!(ctl.ring.iter().map(|p| p.pts_us).collect::<Vec<_>>(), [US, US, 2 * US, 2 * US]);
        assert_eq!(ctl.last_for(TrackId::Video), 3 * US);
        assert_eq!(ctl.last_for(TrackId::Mix), 3 * US);
        ctl.receive(sample(TrackId::Video, 600 * US, true));
        assert_eq!(ctl.last_for(TrackId::Video), 4 * US);
    }

    #[test]
    fn idle_blocks_stale_frames_and_requires_new_video_after_input() {
        let mut ctl = replay();
        ctl.receive(sample(TrackId::Video, 300 * US, true));
        ctl.heartbeat(301 * US, Some(IDLE_MS));
        assert!(ctl.clock.video_idle.load(Ordering::Acquire));
        ctl.receive(sample(TrackId::Video, 310 * US, true));
        ctl.heartbeat(311 * US, None);
        assert!(ctl.clock.video_idle.load(Ordering::Acquire));
        ctl.heartbeat(312 * US, Some(15_000));
        assert!(ctl.clock.video_idle.load(Ordering::Acquire));
        ctl.heartbeat(320 * US, Some(20));
        assert!(!ctl.clock.video_idle.load(Ordering::Acquire));
        ctl.receive(sample(TrackId::Video, 319 * US, true));
        assert!(ctl.status.waiting);
        ctl.receive(sample(TrackId::Video, 320 * US, true));
        assert!(!ctl.status.waiting);
        assert_eq!(ctl.ids.len(), 2);
        ctl.heartbeat(640 * US, Some(IDLE_MS));
        assert!(ctl.act(CaptureCommand::Replay, ctl.clock.at(640 * US)));
        assert!(!ctl.status.replay);
        assert_eq!(ctl.ring.len(), 0);
    }

    #[test]
    fn idle_drains_late_aac_but_discards_the_inactive_interval() {
        let mut ctl = replay();
        ctl.receive(sample(TrackId::Video, 300 * US, true));
        ctl.heartbeat(301 * US, Some(IDLE_MS));
        assert!(!ctl.clock.audio_idle.load(Ordering::Acquire));
        ctl.receive(sample(TrackId::Mix, 300 * US, true));
        ctl.receive(sample(TrackId::Mix, 301 * US, true));
        assert_eq!(ctl.ring.len(), 2);
        ctl.heartbeat(302 * US, Some(IDLE_MS));
        assert!(ctl.clock.audio_idle.load(Ordering::Acquire));
        ctl.heartbeat(350 * US, Some(0));
        assert!(!ctl.clock.audio_idle.load(Ordering::Acquire));
        ctl.receive(sample(TrackId::Mix, 350 * US, true));
        assert_eq!(ctl.ring.len(), 2);
        ctl.receive(sample(TrackId::Video, 351 * US, true));
        ctl.receive(sample(TrackId::Mix, 351 * US, true));
        assert_eq!(ctl.last_for(TrackId::Video), 302 * US);
        assert_eq!(ctl.last_for(TrackId::Mix), 302 * US);
        assert_eq!(ctl.ring.len(), 4);
    }

    #[test]
    fn recording_disables_idle_sleep_and_keeps_manual_pause_across_stalls() {
        let mut ctl = replay();
        assert!(!ctl.act(CaptureCommand::Record, US));
        ctl.receive(sample(TrackId::Video, US, true));
        ctl.heartbeat(2 * US, Some(0));
        ctl.receive(sample(TrackId::Video, 300 * US, true));
        ctl.heartbeat(301 * US, Some(IDLE_MS));
        assert!(ctl.status.recording && !ctl.status.waiting);
        assert!(!ctl.clock.video_idle.load(Ordering::Acquire));
        ctl.heartbeat(310 * US, Some(IDLE_MS));
        assert!(ctl.status.waiting);
        assert!(!ctl.act(CaptureCommand::Pause, ctl.clock.at(310 * US)));
        ctl.heartbeat(311 * US, Some(IDLE_MS));
        assert!(ctl.status.paused);
        ctl.receive(sample(TrackId::Video, 320 * US, true));
        assert!(ctl.status.paused && ctl.status.recording && !ctl.status.waiting);
    }

    #[test]
    fn output_labels_do_not_disclose_titles() {
        let mut source = Source {
            id: "w:1:1".into(),
            pid: 1,
            hwnd: 1,
            monitor: false,
            name: "private document.txt".into(),
            exe: String::new(),
            path: String::new(),
        };
        let capture = Fake::silent(0);
        assert_eq!(Target::from_source(&source).label(&capture), "Приложение");
        source.exe = "editor.exe".into();
        assert_eq!(Target::from_source(&source).label(&capture), "editor.exe");
        source.monitor = true;
        assert_eq!(Target::from_source(&source).label(&capture), "Рабочий стол");
        assert!(matches!(Target::from_source(&source), Target::Monitor(WindowHandle(1))));
    }

    #[test]
    fn recording_survives_a_stalled_disk() {
        for fps in [30, 60, 120] {
            let mut ctl = replay();
            let audio = [TrackId::Mix, TrackId::Game, TrackId::Mic, TrackId::Chat];
            let (tx, rx) = bounded(writer_capacity(fps, audio.len() + 1));
            ctl.writer = Some(tx);
            ctl.running_from = Some(0);
            ctl.status.recording = true;
            for n in 0..i64::from(fps) * 29 {
                ctl.write(&sample(TrackId::Video, n * US / i64::from(fps), n == 0));
            }
            for n in 0..29 * 48_000 / 1024 {
                for track in audio {
                    ctl.write(&sample(track, n * 1024 * US / 48_000, true));
                }
            }
            assert!(ctl.status.recording && ctl.writer.is_some(), "{fps} fps");
            drop(rx);
            ctl.write(&sample(TrackId::Video, 30 * US, false));
            assert!(!ctl.status.recording && ctl.writer.is_none());
        }
    }

    #[test]
    fn burst_does_not_extend_or_duplicate_a_clip() {
        let ids = (0..=100).map(|t| t * US).collect();
        let mut cooldown = ClipCooldown::default();
        let mut requests = Vec::new();
        for ms in [6000, 6150, 6590, 7000, 8000, 8080, 8999, 9000] {
            let t = ms * 1000;
            if cooldown.remaining_ms(t, t) == 0 {
                let clip = Request::mark(&ids, t, 4 * US).unwrap();
                requests.push((clip.start_us, clip.end_us));
                cooldown = ClipCooldown::start(t, 4);
            }
        }
        assert_eq!(requests, [(2 * US, 6 * US), (5 * US, 9 * US)]);
    }

    #[test]
    fn queued_press_and_stalled_video_use_the_slower_clock() {
        let t = 10 * US;
        let cooldown = ClipCooldown::start(t, 90);
        assert_eq!(cooldown.remaining_ms(t, t), 3000);
        assert_eq!(cooldown.remaining_ms(t - 1, t + 5 * US), 3000);
        assert_eq!(cooldown.remaining_ms(t + US, t + 7 * US), 2000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t - 1000), 3000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + US), 2000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + 3 * US - 1), 1);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + 3 * US), 0);
    }

    #[test]
    fn cooldown_never_exceeds_the_selected_duration() {
        for seconds in 1..=90 {
            let cooldown = ClipCooldown::start(US, seconds);
            let duration = seconds.min(3);
            let end = US + duration * US;
            assert_eq!(cooldown.remaining_ms(US, 0), u64::try_from(duration).unwrap() * 1000);
            assert_eq!(cooldown.remaining_ms(end - 1, end), 1);
            assert_eq!(cooldown.remaining_ms(end, end), 0);
        }
    }

    #[test]
    fn session_drop_joins_with_both_channels_full() {
        let (tx, cmd) = bounded(1);
        let (send, rx) = bounded(1);
        tx.try_send((CaptureCommand::Clip, 42)).unwrap();
        send.try_send(Update::State(Status::default())).unwrap();
        let (ended, joined) = bounded(1);
        let worker = thread::spawn(move || {
            assert_eq!(cmd.recv_timeout(Duration::from_secs(1)), Ok((CaptureCommand::Clip, 42)));
            assert_eq!(
                cmd.recv_timeout(Duration::from_secs(1)),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected)
            );
            assert!(send.try_send(Update::Done).is_err());
            ended.send(()).unwrap();
        });
        let mut session = Session {
            tx: Some(tx),
            rx,
            handle: Some(worker),
            diagnostic_idle: Arc::default(),
            mic_muted: Arc::default(),
        };
        session.stop();
        assert!(joined.try_recv().is_ok());
        assert!(!session.send(CaptureCommand::Record, 0));
    }
}
