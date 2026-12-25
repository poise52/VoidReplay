// Module: void-platform-win::capture
// Purpose: Shared worker-thread sink and the Windows implementation of void_core::Capture.
// Key items: WindowsCapture, WorkerSink, spawn_audio.
// Notes: Uses bounded crossbeam channels and an AtomicBool stop flag so capture threads exit promptly and report errors without panicking.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::{SendTimeoutError, Sender, TrySendError};
use void_core::{
    Budget, Capture, CaptureEvent, CaptureJob, CaptureMsg, Packet, Track, WindowHandle,
};

use crate::{audio, video};

/// Join the Windows multimedia scheduler only for the lifetime of a
/// dedicated capture worker. MMCSS may be disabled on this computer.
#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct MediaTask(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl MediaTask {
    pub(crate) fn register(name: windows::core::PCWSTR) -> Option<Self> {
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let mut index = 0;
        // SAFETY: Both callers pass static, terminated task names. The index
        // is a writable local and zero requests a new multimedia task.
        unsafe { AvSetMmThreadCharacteristicsW(name, &raw mut index) }.ok().map(Self)
    }
}

#[cfg(windows)]
impl Drop for MediaTask {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::AvRevertMmThreadCharacteristics;
        // SAFETY: The guard is local to the registering thread. Its one
        // successful registration must be reverted exactly once on this thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// Query only the elapsed idle interval of this session. The last-input
/// timestamp wraps every 49.7 days, just like `GetTickCount`.
#[cfg(windows)]
#[must_use]
pub fn idle_ms() -> Option<u32> {
    use windows::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut info =
        LASTINPUTINFO { cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).ok()?, dwTime: 0 };
    // SAFETY: local buffer has the exact size requested by USER32.
    if !unsafe { GetLastInputInfo(&raw mut info) }.as_bool() {
        return None;
    }
    // SAFETY: no parameters. Ignore anomalous future input timestamps.
    let elapsed = unsafe { GetTickCount() }.wrapping_sub(info.dwTime);
    (elapsed <= u32::MAX / 2).then_some(elapsed)
}

#[cfg(not(windows))]
#[must_use]
pub const fn idle_ms() -> Option<u32> {
    None
}

pub(crate) struct WorkerSink {
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    overrun: AtomicBool,
    #[cfg_attr(not(windows), allow(dead_code))]
    standby: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(dead_code))]
    budget: Budget,
}

impl WorkerSink {
    const fn new(
        tx: Sender<CaptureMsg>,
        stop: Arc<AtomicBool>,
        budget: Budget,
        standby: Arc<AtomicBool>,
    ) -> Self {
        Self { tx, stop, overrun: AtomicBool::new(false), budget, standby }
    }

    #[cfg(windows)]
    pub(crate) fn for_mic_test(tx: Sender<CaptureMsg>, stop: Arc<AtomicBool>) -> Self {
        Self::new(tx, stop, Budget::default(), Arc::default())
    }

    #[cfg(all(windows, test))]
    pub(crate) fn for_test(tx: Sender<CaptureMsg>, stop: Arc<AtomicBool>) -> Self {
        Self::new(tx, stop, Budget::default(), Arc::default())
    }

    #[cfg(windows)]
    pub(crate) fn in_standby(&self) -> bool {
        self.standby.load(Ordering::Acquire)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn emit(&self, msg: CaptureMsg) {
        if self.overrun.load(Ordering::Relaxed) {
            return;
        }
        // An old level-meter sample or a diagnostic line is expendable. Only a
        // disconnected receiver should stop capture on this path. Keep control
        // events (in particular overlay handshakes) and A/V packets ordered.
        if matches!(msg, CaptureMsg::Event(CaptureEvent::AudioPeak { .. } | CaptureEvent::Log(_))) {
            if matches!(self.tx.try_send(msg), Err(TrySendError::Disconnected(_))) {
                self.stop.store(true, Ordering::Release);
            }
            return;
        }
        if let Err(error) = self.tx.send_timeout(msg, Duration::from_millis(100)) {
            if matches!(error, SendTimeoutError::Timeout(_)) {
                self.overrun.store(true, Ordering::Relaxed);
            }
            self.stop.store(true, Ordering::Release);
        }
    }

    fn finish(self) {
        // The controller drains the channel until End from each worker, before
        // joining either worker. Once a packet timed out, never append dependent
        // packets from this worker as if the video stream were still intact.
        if self.overrun.into_inner() {
            let _ = self.tx.send(CaptureMsg::Event(CaptureEvent::Fatal(
                "Очередь захвата переполнена. Запись остановлена, часть кадров могла потеряться."
                    .into(),
            )));
        }
        let _ = self.tx.send(CaptureMsg::End);
    }

    pub(crate) fn emit_event(&self, event: CaptureEvent) {
        self.emit(CaptureMsg::Event(event));
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn emit_track(&self, track: Track) {
        self.emit(CaptureMsg::Track(track));
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn emit_packet(
        &self,
        track: void_core::TrackId,
        pts_us: i64,
        duration_us: i64,
        key: bool,
        bytes: &[u8],
    ) {
        if bytes.is_empty() || bytes.len() > 32 * 1024 * 1024 {
            return;
        }
        if let Some(data) = self.budget.allocate(bytes) {
            self.emit(CaptureMsg::Packet(Packet {
                track,
                pts_us,
                duration_us: duration_us.max(1),
                key,
                data,
            }));
        } else if !self.stop.swap(true, Ordering::AcqRel) {
            self.emit_event(CaptureEvent::Fatal(
                "Буфер переполнен. Сохранена доступная часть.".into(),
            ));
        }
    }
}

/// Desktop capture and WASAPI behind the pipeline's contract.
#[derive(Debug, Clone, Copy)]
pub struct WindowsCapture;

impl Capture for WindowsCapture {
    fn start(&self, job: CaptureJob) -> Vec<JoinHandle<()>> {
        let sound = (job.settings.audio != "off").then(|| job.clone());
        std::iter::once(spawn_video(job)).chain(sound.map(spawn_audio)).collect()
    }

    fn now(&self) -> i64 {
        crate::now()
    }

    fn idle_ms(&self) -> Option<u32> {
        idle_ms()
    }

    fn application(&self, monitor: WindowHandle) -> Option<String> {
        crate::foreground::application(monitor)
    }
}

fn spawn_video(job: CaptureJob) -> JoinHandle<()> {
    thread::spawn(move || {
        let sink = WorkerSink::new(job.tx, job.stop, job.budget, job.video_idle);
        #[cfg(windows)]
        let _task = MediaTask::register(windows::core::w!("Capture"));
        if let Err(err) = video::run_video(&sink, &job.source, &job.settings) {
            sink.emit_event(CaptureEvent::Fatal(err.to_string()));
        }
        sink.finish();
    })
}

#[must_use]
pub fn spawn_audio(job: CaptureJob) -> JoinHandle<()> {
    thread::spawn(move || {
        let sink = WorkerSink::new(job.tx, job.stop, job.budget, job.audio_idle);
        #[cfg(windows)]
        let _task = MediaTask::register(windows::core::w!("Audio"));
        if let Err(err) = audio::run_audio(&sink, &job.source, &job.settings, &job.mic_muted)
            && !sink.is_stopped()
        {
            sink.emit_event(CaptureEvent::Fatal(err.to_string()));
        }
        sink.finish();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> (WorkerSink, crossbeam_channel::Receiver<CaptureMsg>) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        (WorkerSink::new(tx, Arc::default(), Budget::default(), Arc::default()), rx)
    }

    #[test]
    fn stale_meter_and_logs_cannot_end_a_busy_replay() {
        let (sink, rx) = queue();
        sink.emit_event(CaptureEvent::OverlayFilter(37));
        sink.emit_event(CaptureEvent::AudioPeak { channel: 0, percent: 28 });
        sink.emit_event(CaptureEvent::Log("test".into()));
        assert!(!sink.is_stopped());
        assert!(matches!(rx.try_recv(), Ok(CaptureMsg::Event(CaptureEvent::OverlayFilter(37)))));
        sink.emit_event(CaptureEvent::AudioPeak { channel: 0, percent: 81 });
        assert!(matches!(
            rx.try_recv(),
            Ok(CaptureMsg::Event(CaptureEvent::AudioPeak { percent: 81, .. }))
        ));
        drop(rx);
        sink.emit_event(CaptureEvent::Log("test".into()));
        assert!(sink.is_stopped());
        sink.finish();
    }

    #[test]
    fn packet_timeout_reports_loss_before_end_and_rejects_late_packets() {
        let (sink, rx) = queue();
        sink.emit_event(CaptureEvent::VideoResize);
        sink.emit_packet(void_core::TrackId::Video, 0, 16_667, true, &[1]);
        assert!(sink.is_stopped());
        assert!(matches!(rx.try_recv(), Ok(CaptureMsg::Event(CaptureEvent::VideoResize))));
        sink.emit_packet(void_core::TrackId::Video, 16_667, 16_667, false, &[2]);
        assert!(rx.is_empty());
        let worker = thread::spawn(move || sink.finish());
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(CaptureMsg::Event(CaptureEvent::Fatal(_)))
        ));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(CaptureMsg::End)));
        assert!(worker.join().is_ok());
    }
}
