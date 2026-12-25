// Module: void-core::ring
// Purpose: Shared compressed-packet memory budget, ref-counted Payload accounting, replay Request window math, and GOP-aligned history eviction.
// Key items: encoder_reserve, history_bytes, Budget, Payload, Packet, Request, mark, trim_history.
// Notes: Each Payload returns its bytes to Budget on Drop; Budget::resize fits the selected history plus a stalled export; trim_history keeps packets pinned by active requests while enforcing a fixed encoder allowance and a hard stop at the trigger.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::types::{TrackId, US};

const MIN_LIMIT: usize = 512 * 1024 * 1024;
/// Seconds of new media that fit in memory while the disk does not respond.
pub const STALL_SECONDS: usize = 30;
pub const SWEEP_MARGIN: usize = 4_000_000;

/// Video bitrate plus 2 Mbit/s for every audio track.
fn total_mbps(mbps: i32) -> usize {
    usize::try_from(mbps.clamp(5, 80)).unwrap_or(80) + 2
}

#[must_use]
pub fn encoder_reserve(mbps: i32) -> usize {
    // Reserve two seconds of memory for in-flight frames and the export worker.
    // This allowance never advances the requested end timestamp.
    2 * total_mbps(mbps) * 150_000
}

/// Replay keeps one extra second and drops whole one-second GOPs.
#[must_use]
pub fn history_bytes(mbps: i32, seconds: i64) -> usize {
    let seconds = usize::try_from(seconds.clamp(1, 90)).unwrap_or(90);
    total_mbps(mbps) * 125_000 * (seconds + 2)
}

#[derive(Debug)]
struct Usage {
    used: AtomicUsize,
    limit: AtomicUsize,
}

impl Default for Usage {
    fn default() -> Self {
        Self { used: AtomicUsize::new(0), limit: AtomicUsize::new(MIN_LIMIT) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Budget(Arc<Usage>);

impl Budget {
    #[must_use]
    pub fn used(&self) -> usize {
        self.0.used.load(Ordering::Acquire)
    }

    /// Exports of the previous session may still own memory. Count it on top.
    pub fn resize(&self, mbps: i32, seconds: i64) {
        let limit = history_bytes(mbps, seconds)
            .saturating_add(total_mbps(mbps) * 125_000 * STALL_SECONDS)
            .saturating_add(encoder_reserve(mbps))
            .saturating_add(SWEEP_MARGIN)
            .max(MIN_LIMIT)
            .saturating_add(self.used());
        self.0.limit.store(limit, Ordering::Release);
    }

    #[must_use]
    pub fn fits(&self, bytes: usize) -> bool {
        self.used().saturating_add(bytes) <= self.0.limit.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn allocate(&self, bytes: &[u8]) -> Option<Arc<Payload>> {
        let len = bytes.len();
        let limit = self.0.limit.load(Ordering::Acquire);
        self.0
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(len).filter(|next| *next <= limit)
            })
            .ok()?;
        Some(Arc::new(Payload { bytes: Box::from(bytes), budget: Self(Arc::clone(&self.0)) }))
    }

    #[cfg(test)]
    pub(crate) fn set_used_for_test(&self, value: usize) {
        self.0.used.store(value, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub struct Payload {
    pub bytes: Box<[u8]>,
    budget: Budget,
}

impl Drop for Payload {
    fn drop(&mut self) {
        self.budget.0.used.fetch_sub(self.bytes.len(), Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
pub struct Packet {
    pub track: TrackId,
    pub pts_us: i64,
    pub duration_us: i64,
    pub key: bool,
    pub data: Arc<Payload>,
}

impl Packet {
    #[must_use]
    pub const fn is_idr(&self) -> bool {
        matches!(self.track, TrackId::Video) && self.key
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub start_us: i64,
    pub end_us: i64,
}

impl Request {
    /// Start on the previous keyframe and end at the original hotkey timestamp.
    #[must_use]
    pub fn mark(ids: &VecDeque<i64>, t: i64, history: i64) -> Option<Self> {
        if t < 0 || !(US..=90 * US).contains(&history) {
            return None;
        }
        let start_us = ids
            .iter()
            .rev()
            .find(|&&k| k <= t - history)
            .copied()
            .or_else(|| ids.front().copied())?;
        (start_us >= 0 && start_us < t && t - start_us <= 120 * US)
            .then_some(Self { start_us, end_us: t })
    }

    /// Packets can arrive after the trigger due to encoder latency. Trim the final
    /// video sample and omit any indivisible AAC block spanning the cut.
    #[must_use]
    pub fn packets(&self, ring: &VecDeque<Packet>, video_end: i64) -> Vec<Packet> {
        let until = video_end.min(self.end_us);
        ring.iter()
            .filter(|p| p.pts_us >= self.start_us && p.pts_us < until)
            .filter(|p| !p.track.is_audio() || p.duration_us <= until.saturating_sub(p.pts_us))
            .cloned()
            .map(|mut p| {
                p.duration_us = p.duration_us.min(until.saturating_sub(p.pts_us));
                p
            })
            .collect()
    }
}

pub fn trim_history(
    ids: &mut VecDeque<i64>,
    ring: &mut VecDeque<Packet>,
    requests: &VecDeque<Request>,
    budget: &Budget,
    cutoff: i64,
    reserve: usize,
) {
    let keep = requests.iter().map(|r| r.start_us).min().unwrap_or(i64::MAX);
    while let Some(&second_idr) = ids.get(1) {
        let needs_eviction =
            second_idr <= cutoff || !budget.fits(reserve.saturating_add(SWEEP_MARGIN));
        if second_idr > keep || !needs_eviction {
            break;
        }
        ids.pop_front();
        let Some(&min_pts) = ids.front() else {
            break;
        };
        while ring.front().is_some_and(|p| p.pts_us < min_pts) {
            ring.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> VecDeque<i64> {
        (0..=100).map(|t| t * US).collect()
    }

    #[test]
    fn packet_cut_stops_at_the_hotkey() {
        let budget = Budget::default();
        let (keyframes, packets) = history(&budget);
        let t = 2 * US + US / 2;
        let r = Request::mark(&keyframes, t, US).unwrap();
        let sent = r.packets(&packets, 5 * US);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].pts_us, US);
        assert_eq!(sent[1].pts_us + sent[1].duration_us, t);
        assert_eq!(packets[2].duration_us, US);
        assert_eq!(r.packets(&packets, 2 * US).len(), 1);
        let mut audio = packets[2].clone();
        audio.track = TrackId::Mix;
        assert!(r.packets(&VecDeque::from([audio]), t).is_empty());
    }

    #[test]
    fn incomplete_history_and_invalid_times() {
        let r = Request::mark(&VecDeque::from([88 * US]), 100 * US, 90 * US).unwrap();
        assert_eq!(r.end_us - r.start_us, 12 * US);
        assert!(Request::mark(&VecDeque::new(), US, 30 * US).is_none());
        assert!(Request::mark(&ids(), 0, 30 * US).is_none());
        assert!(Request::mark(&ids(), -1, 30 * US).is_none());
        assert!(Request::mark(&ids(), US, i64::MAX).is_none());
    }

    fn history(budget: &Budget) -> (VecDeque<i64>, VecDeque<Packet>) {
        let idr_list = VecDeque::from([0, US, 2 * US, 3 * US]);
        let packets = idr_list
            .iter()
            .map(|&pts_us| Packet {
                track: TrackId::Video,
                pts_us,
                duration_us: US,
                key: true,
                data: budget.allocate(&[42]).unwrap(),
            })
            .collect();
        (idr_list, packets)
    }

    #[test]
    fn sweep_and_admission_agree() {
        for (rate, expected) in [(25, 8_100_000), (80, 24_600_000)] {
            let reserve = encoder_reserve(rate);
            assert_eq!(reserve, expected);
            let budget = Budget::default();
            budget.set_used_for_test(MIN_LIMIT - reserve - SWEEP_MARGIN - 2);
            let (mut idr_list, mut ring) = history(&budget);
            trim_history(&mut idr_list, &mut ring, &VecDeque::new(), &budget, 0, reserve);
            assert_eq!(idr_list.front(), Some(&(2 * US)));
            assert_eq!(ring.len(), 2);
            assert_eq!(budget.used() + reserve + SWEEP_MARGIN, MIN_LIMIT);
            let req = Request::mark(&idr_list, 3 * US, 30 * US).unwrap();
            assert_eq!(req.start_us, 2 * US);
            assert_eq!(req.end_us, 3 * US);
        }
    }

    #[test]
    fn pending_clips_pin_the_earliest_idr() {
        let reserve = encoder_reserve(80);
        let budget = Budget::default();
        budget.set_used_for_test(MIN_LIMIT - reserve);
        let (mut idr_list, mut ring) = history(&budget);
        let exporting = ring[0].clone();
        let mut pending = VecDeque::from([
            Request::mark(&idr_list, 2 * US, US).unwrap(),
            Request::mark(&idr_list, 3 * US, US).unwrap(),
        ]);
        trim_history(&mut idr_list, &mut ring, &pending, &budget, i64::MAX, reserve);
        assert_eq!(idr_list.front(), Some(&US));
        assert_eq!(ring[0].pts_us, US);
        assert_eq!(budget.used(), MIN_LIMIT - reserve + 4);
        drop(exporting);
        assert_eq!(budget.used(), MIN_LIMIT - reserve + 3);
        pending.pop_front();
        trim_history(&mut idr_list, &mut ring, &pending, &budget, i64::MAX, reserve);
        assert_eq!(ring[0].pts_us, 2 * US);
        assert_eq!(idr_list.front(), Some(&(2 * US)));
    }

    #[test]
    fn stalled_export_never_costs_the_selected_history() {
        for (mbps, seconds) in [(5, 1), (20, 30), (35, 90), (50, 90), (80, 60), (80, 90)] {
            let budget = Budget::default();
            budget.resize(mbps, seconds);
            let reserve = encoder_reserve(mbps);
            let stalled = history_bytes(mbps, seconds) + total_mbps(mbps) * 125_000 * STALL_SECONDS;
            let (mut idr_list, mut ring) = history(&budget);
            budget.set_used_for_test(stalled);
            trim_history(&mut idr_list, &mut ring, &VecDeque::new(), &budget, 0, reserve);
            assert_eq!(ring.len(), 4, "{mbps} Mbit/s, {seconds} s");
            assert!(budget.fits(reserve + SWEEP_MARGIN));
        }
    }

    #[test]
    fn new_session_does_not_inherit_the_memory_of_old_exports() {
        let budget = Budget::default();
        budget.resize(80, 90);
        let old = history_bytes(80, 90);
        budget.set_used_for_test(old);
        budget.resize(20, 30);
        assert!(budget.fits(MIN_LIMIT));
        assert!(!budget.fits(MIN_LIMIT + 1));
        budget.set_used_for_test(0);
        budget.resize(20, 30);
        assert!(!budget.fits(MIN_LIMIT + 1));
    }

    #[test]
    fn unique_payloads() {
        let b = Budget::default();
        let a = b.allocate(&[42; 1024]).unwrap();
        let c = Arc::clone(&a);
        drop(a);
        assert_eq!(b.used(), 1024);
        drop(c);
        assert_eq!(b.used(), 0);
        b.set_used_for_test(MIN_LIMIT);
        assert!(b.allocate(&[0]).is_none());
    }

    #[test]
    fn encoder_reserve_clamps_untrusted_bitrates() {
        assert_eq!(encoder_reserve(-10), 2 * 7 * 150_000);
        assert_eq!(encoder_reserve(i32::MAX), 2 * 82 * 150_000);
    }
}
