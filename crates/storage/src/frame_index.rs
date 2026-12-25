//! Bounded presentation-time index for stepping and picking cut boundaries.
use super::{INPUT_FORMATS, StorageError, process::run_cancellable, tool};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

#[derive(Debug, Default)]
struct Window {
    times: Vec<f64>,
    origin: f64,
    eof: bool,
    at_start: bool,
}

const LIMIT: usize = 2048;

impl Window {
    fn read(path: &Path, seek: Option<f64>, stop: &AtomicBool) -> Result<Self, StorageError> {
        let start = seek.map_or_else(String::new, |t| format!("{t:.6}"));
        let data = run_cancellable(
            tool("ffprobe")?
                .args([
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file",
                    "-format_whitelist",
                    INPUT_FORMATS,
                    "-select_streams",
                    "V:0",
                    "-read_intervals",
                    &format!("{start}%+#{LIMIT}"),
                    "-show_entries",
                    "packet=pts_time:format=start_time",
                    "-of",
                    "json",
                ])
                .arg(path),
            Duration::from_secs(3),
            stop,
        )?;
        let info: serde_json::Value = serde_json::from_slice(&data)?;
        let seconds =
            |v: &serde_json::Value| v.as_str()?.parse::<f64>().ok().filter(|n| n.is_finite());
        let origin = info.pointer("/format/start_time").and_then(seconds).unwrap_or_default();
        let packets = info
            .get("packets")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| StorageError::msg("Нет видеокадров"))?;
        let mut times: Vec<_> = packets
            .iter()
            .filter_map(|p| p.get("pts_time").and_then(seconds))
            .map(|t| t - origin)
            .filter(|t| *t >= -0.000_001)
            .map(|t| t.max(0.))
            .collect();
        times.sort_unstable_by(f64::total_cmp);
        times.dedup();
        if times.is_empty() {
            return Err(StorageError::msg("В файле нет временных меток кадров"));
        }
        Ok(Self { times, origin, eof: packets.len() < LIMIT, at_start: seek.is_none() })
    }

    fn target(&self, position: f64, delta: i32) -> Option<f64> {
        let first = *self.times.first()?;
        let last = *self.times.last()?;
        // ffprobe rounds to microseconds. The playback clock uses 100 ns units.
        let now = position + 0.000_001;
        if now < first && !self.at_start || now >= last && !self.eof {
            return None;
        }
        let current = self.times.partition_point(|&t| t <= now).saturating_sub(1);
        let target = i64::try_from(current).ok()?.checked_add(i64::from(delta))?;
        if target < 0 {
            return self.at_start.then_some(first);
        }
        let idx = usize::try_from(target).ok()?;
        // At the right boundary of a decode-order packet batch, some B frames
        // may still be missing. Recenter before a jump into this tail.
        if !self.eof && idx.saturating_add(32) >= self.times.len() {
            return None;
        }
        self.times.get(idx).copied().or_else(|| self.eof.then_some(last))
    }
}

/// A bounded, lazily populated presentation-order window for one file.
/// Shared by the playback worker and the explicit MP4 export path.
#[derive(Debug, Default)]
pub struct FrameIndex {
    path: PathBuf,
    window: Window,
}

impl FrameIndex {
    #[must_use]
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_owned(), ..Self::default() }
    }

    /// A delta of zero selects the image visible at a paused clock position.
    pub fn resolve(
        &mut self,
        pos: f64,
        delta: i32,
        stop: &AtomicBool,
    ) -> Result<f64, StorageError> {
        if !pos.is_finite() || pos < 0. {
            return Err(StorageError::msg("Недопустимое время кадра"));
        }
        if self.window.times.is_empty() {
            self.window = Window::read(&self.path, None, stop)?;
        }
        if let Some(t) = self.window.target(pos, delta) {
            return Ok(t);
        }
        // Read from a previous keyframe, including enough predecessors for a burst.
        let begin = (pos > 3.).then_some(pos - 3. + self.window.origin);
        self.window = Window::read(&self.path, begin, stop)?;
        self.window
            .target(pos, delta)
            .ok_or_else(|| StorageError::msg("Не удалось определить время кадра"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vfr_times_clip_at_edges_and_recentre_incomplete_windows() {
        let mut w = Window {
            times: vec![0., 0.016_667, 0.050, 0.066_667],
            origin: 0.,
            at_start: true,
            eof: true,
        };
        assert_eq!(w.target(0.016_666_6, 1), Some(0.050));
        assert_eq!(w.target(0.050, -1), Some(0.016_667));
        assert_eq!(w.target(0.061, -2), Some(0.));
        assert_eq!(w.target(0.061, 0), Some(0.050));
        assert_eq!(w.target(0., -1), Some(0.));
        assert_eq!(w.target(1., 1), Some(0.066_667));
        w.at_start = false;
        w.eof = false;
        assert_eq!(w.target(0., -1), None);
        assert_eq!(w.target(1., 1), None);
    }
}
