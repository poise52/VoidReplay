//! Windows' reverse frame step can subtract a nominal duration even on VFR.
//! Read a small packet window only after a step. Keep the PTS (presentation,
//! not decode order) on the player worker and seek to adjacent samples.
use super::{Cmd, Player};
use anyhow::{Context, Result, ensure};
use std::sync::atomic::{AtomicBool, Ordering};
use void_storage::FrameIndex;

#[derive(Default)]
pub(super) struct Timeline {
    index: FrameIndex,
    cursor: Option<f64>,
}

impl Timeline {
    pub(super) fn apply(
        &mut self,
        player: Option<&mut Player>,
        cmd: &Cmd,
        stop: &AtomicBool,
    ) -> Result<()> {
        match cmd {
            Cmd::Open { path, .. } => *self = Self { index: FrameIndex::new(path), cursor: None },
            Cmd::Close => *self = Self::default(),
            Cmd::Pause(false) | Cmd::Seek(_) => self.cursor = None,
            Cmd::Step(delta) if *delta != 0 => {
                let p = player.context("Дождитесь открытия видео")?;
                let state = p.state()?;
                ensure!(state.paused && state.duration > 0., "Поставьте видео на паузу");
                let pos = self.cursor.unwrap_or(state.position);
                let next = match self.index.resolve(pos, *delta, stop) {
                    Err(_) if stop.load(Ordering::Acquire) => return Ok(()),
                    next => next?,
                };
                // Round a microsecond-precision PTS up, never into its predecessor.
                p.seek(next + 0.000_001)?;
                self.cursor = Some(next);
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{path::PathBuf, time::Duration};
    #[cfg(windows)]
    pub(in crate::ui::player) fn frame_step_test() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("VOID_STEP_MEDIA").context("VOID_STEP_MEDIA")?);
        let mut p = Player::open(&path, 0.)?;
        p.mute(true)?;
        let mut t = Timeline::default();
        let stop = AtomicBool::new(false);
        t.apply(None, &Cmd::Open { path, at_secs: 0. }, &stop)?;
        let read = |p: &mut Player| -> Result<_> {
            let at = std::time::Instant::now();
            let mut last = None;
            loop {
                if let Some(mut f) = p.poll(Duration::from_millis(15))? {
                    last = Some(std::mem::take(&mut f.bgra));
                }
                if last.is_some() && at.elapsed() > Duration::from_millis(300) {
                    break;
                }
                ensure!(at.elapsed() < Duration::from_secs(6), "Missing video frame");
            }
            last.context("No image")
        };
        read(&mut p)?;
        p.pause(true)?;
        p.seek(1.)?;
        let start = read(&mut p)?;
        let mut frames = Vec::new();
        for (dir, want) in [(1, 1.016_667), (1, 1.050), (-1, 1.016_667), (-1, 1.)] {
            t.apply(Some(&mut p), &Cmd::Step(dir), &stop)?;
            frames.push(read(&mut p)?);
            let s = p.state()?;
            eprintln!("frame {want:.6} position {:.7}", s.position);
            assert!(s.paused && (s.position - want).abs() < 0.000_01);
        }
        let [first, second, back, home] = frames.as_slice() else {
            anyhow::bail!("4 frames expected")
        };
        assert!(
            start != *first && first != second && first == back && start == *home,
            "unexpected frame order"
        );
        Ok(())
    }
}
