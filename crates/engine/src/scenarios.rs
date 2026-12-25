//! Whole sessions against a scripted capture. They run the real threads,
//! channels and export path on any OS, without a desktop or a sound card.
use std::{
    sync::{Mutex, atomic::AtomicI64},
    time::Instant,
};

use super::{
    Arc, AtomicBool, Budget, Capture, CaptureCommand, CaptureEvent, CaptureJob, CaptureMsg,
    Duration, JoinHandle, Ordering, Packet, Receiver, Session, Settings, Source, Status, Track,
    TrackId, US, Update, WindowHandle, bounded, thread,
};
use void_storage::StorageError;

const TIMEOUT: Duration = Duration::from_secs(5);

type Script = Box<dyn FnOnce(&Stage) + Send>;

/// The script owns the clock, so no result depends on the speed of the machine.
#[expect(clippy::redundant_pub_crate, reason = "shared with the unit tests next door")]
pub(super) struct Fake {
    clock: Arc<AtomicI64>,
    script: Mutex<Option<Script>>,
    /// Set once the pipeline has asked the workers to stop.
    released: Arc<AtomicBool>,
}

impl Fake {
    pub(super) fn silent(now: i64) -> Self {
        Self::playing(now, |_| {})
    }

    fn playing(now: i64, script: impl FnOnce(&Stage) + Send + 'static) -> Self {
        Self {
            clock: Arc::new(AtomicI64::new(now)),
            script: Mutex::new(Some(Box::new(script))),
            released: Arc::default(),
        }
    }
}

impl Capture for Fake {
    fn start(&self, job: CaptureJob) -> Vec<JoinHandle<()>> {
        let script = self.script.lock().unwrap().take().unwrap();
        let released = Arc::clone(&self.released);
        let stage = Stage { job, clock: Arc::clone(&self.clock) };
        vec![thread::spawn(move || {
            script(&stage);
            while !stage.job.stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            released.store(true, Ordering::Release);
            stage.send(CaptureMsg::End);
        })]
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::Acquire)
    }

    fn idle_ms(&self) -> Option<u32> {
        Some(0)
    }

    fn application(&self, _monitor: WindowHandle) -> Option<String> {
        None
    }
}

struct Stage {
    job: CaptureJob,
    clock: Arc<AtomicI64>,
}

impl Stage {
    fn send(&self, msg: CaptureMsg) {
        self.job.tx.send(msg).unwrap();
    }

    fn event(&self, event: CaptureEvent) {
        self.send(CaptureMsg::Event(event));
    }

    fn tracks(&self) {
        for id in [TrackId::Video, TrackId::Mix] {
            let extra = Vec::new();
            self.send(CaptureMsg::Track(Track {
                id,
                width_or_rate: 2,
                height_or_channels: 2,
                extra,
            }));
        }
    }

    /// Both tracks at 60 packets per second with a keyframe every second.
    fn play(&self, from: i64, to: i64) {
        for frame in from * 60..to * 60 {
            let (pts_us, end_us) = (frame * US / 60, (frame + 1) * US / 60);
            for track in [TrackId::Video, TrackId::Mix] {
                self.send(CaptureMsg::Packet(Packet {
                    track,
                    pts_us,
                    duration_us: end_us - pts_us,
                    key: track.is_audio() || frame % 60 == 0,
                    data: self.job.budget.allocate(b"fixture").unwrap(),
                }));
            }
            self.clock.store(end_us, Ordering::Release);
        }
    }
}

struct Run {
    session: Session,
    clock: Arc<AtomicI64>,
    released: Arc<AtomicBool>,
    exports: Receiver<Result<String, StorageError>>,
    status: Status,
    said: Vec<String>,
    done: bool,
}

impl Run {
    fn start(monitor: bool, script: impl FnOnce(&Stage) + Send + 'static) -> Self {
        let fake = Fake::playing(US, script);
        let (clock, released) = (Arc::clone(&fake.clock), Arc::clone(&fake.released));
        let source = Source {
            id: if monitor { "m:1" } else { "w:1:1" }.into(),
            pid: 1,
            hwnd: 1,
            monitor,
            name: String::new(),
            exe: "fixture.exe".into(),
            path: String::new(),
        };
        // A folder inside a file cannot exist. Every export answers with an
        // error before it reaches FFmpeg, which is a stub outside Windows.
        let dir = std::env::current_exe().unwrap().join("clips");
        let settings = Settings {
            dir: dir.to_string_lossy().into_owned(),
            separate: false,
            mic: String::new(),
            before: 30,
            ..Settings::default()
        };
        let (out, exports) = bounded(8);
        let session =
            Session::start(fake, settings, source, CaptureCommand::Replay, out, Budget::default());
        Self {
            session,
            clock,
            released,
            exports,
            status: Status::default(),
            said: Vec::new(),
            done: false,
        }
    }

    fn until(&mut self, what: &str, reached: impl Fn(&Self) -> bool) {
        // Status keeps arriving, so silence alone cannot reveal a stuck session.
        let deadline = Instant::now() + TIMEOUT;
        while !reached(self) {
            assert!(Instant::now() < deadline, "{what}: {:?}, said {:?}", self.status, self.said);
            match self.session.rx.recv_timeout(TIMEOUT) {
                Ok(Update::State(status)) => self.status = status,
                Ok(Update::Info(text)) => self.said.push(text),
                Ok(Update::Log(_)) => {}
                Ok(Update::Done) => self.done = true,
                Err(error) => panic!("{what}: {error}, said {:?}", self.said),
            }
        }
    }

    fn heard(&self, text: &str) -> bool {
        self.said.iter().any(|line| line.contains(text))
    }

    fn save_clip(&mut self) {
        let now = self.clock.load(Ordering::Acquire);
        assert!(self.session.send(CaptureCommand::Clip, now));
        self.until("clip request", |run| run.heard("Сохраняю клип"));
    }

    fn export_finished(&self) -> bool {
        self.exports.recv_timeout(TIMEOUT).is_ok()
    }
}

#[test]
fn refused_game_audio_warns_but_the_replay_and_clips_go_on() {
    let (resume, gate) = bounded::<()>(0);
    let mut run = Run::start(false, move |stage| {
        stage.event(CaptureEvent::AudioLost { channel: 0 });
        stage.tracks();
        stage.play(1, 6);
        gate.recv().unwrap();
        stage.play(6, 8);
    });
    run.until("history", |run| run.status.seconds > 4.9);
    assert!(run.status.game_lost && run.status.replay && !run.status.waiting);
    assert!(run.heard("Windows не отдала звук игры"));
    run.save_clip();
    resume.send(()).unwrap();
    assert!(run.export_finished());
    assert!(!run.released.load(Ordering::Acquire), "a lost input must not stop the capture");
    run.session.stop();
}

#[test]
fn a_long_switch_between_capture_sources_keeps_one_history() {
    let (resume, gate) = bounded::<()>(0);
    let mut run = Run::start(true, move |stage| {
        stage.tracks();
        stage.play(1, 6);
        gate.recv().unwrap();
        // The new source reports in only after the pipeline has given up waiting.
        stage.clock.store(20 * US, Ordering::Release);
        gate.recv().unwrap();
        stage.play(20, 25);
    });
    run.until("history", |run| run.status.seconds > 4.9);
    resume.send(()).unwrap();
    run.until("standby", |run| run.status.waiting);
    assert!(run.status.replay);
    resume.send(()).unwrap();
    run.until("resumed history", |run| run.status.seconds > 9.8);
    assert!(!run.status.waiting && run.status.seconds < 10.1, "the gap must not become history");
    run.session.stop();
}

#[test]
fn a_lost_monitor_still_exports_the_requested_clip() {
    let (resume, gate) = bounded::<()>(0);
    let mut run = Run::start(true, move |stage| {
        stage.tracks();
        stage.play(1, 6);
        gate.recv().unwrap();
        stage.event(CaptureEvent::SourceClosed("Выбранный монитор отключён.".into()));
    });
    run.until("history", |run| run.status.seconds > 4.9);
    run.save_clip();
    resume.send(()).unwrap();
    run.until("the end", |run| run.done);
    assert!(run.heard("Выбранный монитор отключён"));
    assert!(run.export_finished());
    assert!(run.released.load(Ordering::Acquire));
}

#[test]
fn a_fatal_error_stops_every_worker_and_ends_the_session_once() {
    let mut run = Run::start(false, |stage| {
        stage.tracks();
        stage.play(1, 2);
        stage.event(CaptureEvent::Fatal("Видеоустройство потеряно.".into()));
    });
    run.until("the end", |run| run.done);
    assert!(run.heard("Видеоустройство потеряно"));
    assert!(run.released.load(Ordering::Acquire));
    assert!(run.session.rx.recv_timeout(TIMEOUT).is_err(), "nothing follows Done");
}
