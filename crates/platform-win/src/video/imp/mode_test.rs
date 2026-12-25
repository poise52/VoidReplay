//! Opt-in GPU test. No files, audio, hooks, user configuration or display changes.
//! Simulate the fullscreen predicate, never the source APIs or encoder.
use super::{Arc, CaptureEvent, Ordering, Settings, WorkerSink, monitor::Presentation, run_with};
use std::time::{Duration, Instant};
use void_core::CaptureMsg;

thread_local! {
    static OLD_WIDTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static REFUSE_WGC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn refuse_wgc() -> bool {
    REFUSE_WGC.get()
}

pub(super) fn count_desktop_read() {
    READS.set(READS.get().saturating_add(1));
}

/// Only present in the explicit hardware test. No pixels or paths are stored.
#[derive(Default)]
pub(super) struct Timings {
    samples: Vec<[i64; 6]>,
}
impl Timings {
    pub(super) fn submit(&mut self, pts: i64, read: i64, ready: i64, converted: i64, sent: i64) {
        self.samples.push([
            pts,
            ready - read,
            ready - pts,
            converted - ready,
            sent - converted,
            sent,
        ]);
    }
}

impl Drop for Timings {
    fn drop(&mut self) {
        if self.samples.len() < 10 {
            return;
        }
        let names = ["interval", "acquire", "age", "convert", "submit", "rest"];
        for (i, label) in names.into_iter().enumerate() {
            let mut values: Vec<_> = self
                .samples
                .array_windows::<2>()
                .map(|[a, b]| match i {
                    0 => b[0] - a[0],
                    5 => b[0] + b[2] - b[1] - a[5],
                    _ => b.get(i).copied().unwrap_or_default(),
                })
                .collect();
            values.sort_unstable();
            let n = values.len();
            let percentile = |p: usize| values.get((n - 1) * p / 100).copied().unwrap_or_default();
            println!(
                "{label} us mean={} p50={} p95={} p99={} max={}",
                values
                    .iter()
                    .sum::<i64>()
                    .checked_div(i64::try_from(n).unwrap_or(1))
                    .unwrap_or_default(),
                percentile(50),
                percentile(95),
                percentile(99),
                percentile(100)
            );
        }
    }
}

// One stale descriptor on the test capture thread, never a real display change.
// Only report a smaller allocation so the actual bounds check rejects it.
pub(super) fn simulate_old_width(desc: &mut super::D3D11_TEXTURE2D_DESC) {
    if OLD_WIDTH.replace(false) {
        desc.Width = desc.Width.saturating_mul(3) / 4;
    }
}

fn duration_seconds() -> u64 {
    std::env::var("VOID_TEST_DXGI_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(6)
        .clamp(6, 60)
}

#[test]
#[ignore = "requires an explicitly chosen, moving SDR display"]
fn switch_monitor_backends() -> Result<(), Box<dyn std::error::Error>> {
    let Ok(chosen) = std::env::var("VOID_TEST_OUTPUT") else { return Ok(()) };
    let monitor = crate::desktop::sources()
        .into_iter()
        .find(|s| s.monitor && s.id == chosen)
        .ok_or("Select a connected monitor by its source ID")?;
    let settings = Settings {
        audio: "off".into(),
        width: 1920,
        height: 1080,
        fps: 60,
        mbps: 20,
        fast_nvenc: false,
        share_overlay: true,
        source: chosen,
        ..Settings::default()
    };
    let (tx, rx) = crossbeam_channel::bounded(64);
    let stop = Arc::default();
    let sink = WorkerSink::for_test(tx, Arc::clone(&stop));
    let benchmark = std::env::var("VOID_TEST_DXGI_BENCH").as_deref() == Ok("1");
    let use_wgc = std::env::var_os("VOID_TEST_FORCE_WGC").is_some();
    let seconds = duration_seconds();
    let worker = std::thread::spawn(move || {
        let _task = crate::capture::MediaTask::register(windows::core::w!("Capture"));
        let mut start = None;
        let mut injected = false;
        let result = run_with(&sink, &monitor, &settings, |_| {
            if benchmark {
                REFUSE_WGC.set(!use_wgc);
                return Presentation::Exclusive;
            }
            let time = start.get_or_insert_with(Instant::now).elapsed().as_millis();
            REFUSE_WGC.set((2_400..3_600).contains(&time));
            if time >= 4250 && !injected {
                OLD_WIDTH.set(true);
                injected = true;
            }
            match time {
                0..800 => Presentation::Desktop,
                1600..3600 => Presentation::Exclusive,
                _ => Presentation::Borderless,
            }
        });
        println!("DXGI reads {}", READS.get());
        result
    });
    let started = Instant::now();
    let mut pts: Option<i64> = None;
    let mut intervals = Vec::new();
    let mut monotonic = true;
    let mut counts = vec![];
    let mut modes = vec![];
    let mut tracks = 0;
    while started.elapsed() < Duration::from_secs(if benchmark { seconds } else { 6 }) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(CaptureMsg::Packet(packet)) => {
                monotonic &= pts.is_none_or(|t| t < packet.pts_us);
                if let Some(last) = pts {
                    intervals.push(packet.pts_us.saturating_sub(last));
                }
                pts = Some(packet.pts_us);
                if let Some(count) = counts.last_mut() {
                    *count += 1;
                }
            }
            Ok(CaptureMsg::Track(_)) => tracks += 1,
            Ok(CaptureMsg::Event(CaptureEvent::Log(log))) => {
                let dxgi = log.starts_with("DXGI · полноэкранный захват");
                if dxgi || log.starts_with("WGC · сеанс") || log.starts_with("WGC · Windows")
                {
                    modes.push(dxgi);
                    counts.push(0);
                }
                println!("{log}");
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    stop.store(true, Ordering::Release);
    worker.join().map_err(|_| "capture thread failed")??;
    println!("video packets per session {counts:?}");
    if benchmark {
        assert_eq!(modes, [!use_wgc]);
        intervals.sort_unstable();
        println!(
            "P99 {:?} us, max {:?} us",
            intervals.get(intervals.len() * 99 / 100),
            intervals.last()
        );
    } else {
        assert_eq!(modes, [false, false, true, false, false]);
    }
    assert!(counts.iter().all(|count| *count >= 3));
    assert!(monotonic);
    assert_eq!(tracks, 1);
    Ok(())
}
