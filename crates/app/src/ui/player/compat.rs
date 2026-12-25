//! Windows gets the original first. Only retry before the first decoded frame.
//! The conversion is local, cancellable, and lives exactly as long as playback.
use super::{Cmd, Mailbox, Player};
use anyhow::{Result, ensure};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};
use void_storage::process::spawn;

const PREFIX: &str = "void-play-";
const FILE: &str = "play.mp4";

pub(super) struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        // MediaPlayer can release the file shortly after Close returns.
        for _ in 0..5 {
            if remove(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        super::super::log("Временная копия видео осталась до следующего запуска");
    }
}
impl Temp {
    fn convert(path: &Path, active: impl Fn() -> bool) -> Result<Self> {
        ensure!(active(), "Открытие отменено");
        let timestamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("{PREFIX}{}-{timestamp}", std::process::id()));
        fs::create_dir(&dir)?;
        let tmp = Self(dir);
        let mut child = spawn(void_storage::tool("ffmpeg")?
            .args(["-nostdin", "-v", "error", "-protocol_whitelist", "file",
                "-format_whitelist", void_storage::INPUT_FORMATS, "-threads", "2", "-i"])
            .arg(path)
            .args(["-map","0:v:0","-map","0:a?", "-vf",
                "scale=w='min(iw,1920)':h='min(ih,1080)':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p",
                "-c:v", "libopenh264", "-b:v", "10M", "-threads", "2",
                "-c:a", "aac", "-ac", "2", "-b:a", "192k", "-n"])
            .arg(tmp.0.join(FILE)))?;
        let started = Instant::now();
        loop {
            let status = child.try_wait();
            if !active() || started.elapsed() > Duration::from_mins(30) || status.is_err() {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("Подготовка видео прервана");
            }
            if let Some(done) = status? {
                ensure!(
                    done.success(),
                    "Нельзя декодировать файл. Проверьте кодек и место для временной копии"
                );
                return Ok(tmp);
            }
            std::thread::sleep(Duration::from_millis(45));
        }
    }
}

/// Delete only what `convert` creates. Unexpected files keep the folder.
fn remove(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => fs::remove_dir(dir),
    }
}

/// The PID of a renderer that crashed or was killed together with its copy.
fn owner(name: &str) -> Option<u32> {
    let (pid, timestamp) = name.strip_prefix(PREFIX)?.split_once('-')?;
    timestamp.parse::<u128>().ok()?;
    pid.parse().ok()
}

/// Windows keeps a copy that is still being written or played.
pub(super) fn sweep(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_str().and_then(owner).is_some_and(|pid| pid != std::process::id())
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = remove(&entry.path());
        }
    }
}

#[derive(Default)]
pub(super) struct Retry {
    pending: Vec<Cmd>,
    temp: Option<Temp>,
}
impl Retry {
    pub(super) fn observe(&mut self, commands: &[Cmd]) {
        for cmd in commands {
            if matches!(cmd, Cmd::Open { .. } | Cmd::Close) {
                self.pending.clear();
                self.temp = None;
            }
            if matches!(cmd, Cmd::Open { .. }) || !self.pending.is_empty() {
                self.pending
                    .retain(|prev| std::mem::discriminant(prev) != std::mem::discriminant(cmd));
                self.pending.push(cmd.clone());
            }
        }
    }
    pub(super) fn decoded(&mut self) {
        self.pending.clear();
    }
    pub(super) fn reopen(
        &mut self,
        shared: &Mutex<Mailbox>,
        serial: u64,
        ctx: &egui::Context,
    ) -> Result<Option<Player>> {
        let commands = std::mem::take(&mut self.pending);
        let Some((Cmd::Open { path, at_secs }, controls)) = commands.split_first() else {
            return Ok(None);
        };
        if let Ok(mut m) = shared.lock()
            && m.serial == serial
        {
            m.warning = Some("Windows не открыла исходник. Готовим временную копию…".into());
            ctx.request_repaint_of(if m.overlay {
                super::super::overlay_id()
            } else {
                egui::ViewportId::ROOT
            });
        }
        let tmp =
            Temp::convert(path, || shared.lock().is_ok_and(|m| !m.quit && serial == m.serial))?;
        let mut player = Some(Player::open(&tmp.0.join(FILE), *at_secs)?);
        self.temp = Some(tmp);
        for cmd in controls {
            super::apply(&mut player, cmd.clone())?;
        }
        if let Ok(mut m) = shared.lock()
            && m.serial == serial
        {
            m.warning = None;
        }
        Ok(player)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sweep_removes_only_abandoned_copies() {
        let own = std::process::id();
        let root = std::env::temp_dir().join(format!("void-sweep-test-{own}"));
        let make = |name: &str, file: &str| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), b"fixture").unwrap();
            dir
        };
        let abandoned = make(&format!("{PREFIX}{}-42", own.wrapping_add(1)), FILE);
        let kept = [
            make(&format!("{PREFIX}{own}-42"), FILE),
            make(&format!("{PREFIX}notes"), FILE),
            make(&format!("{PREFIX}7-backup"), FILE),
            make("holiday", FILE),
            make(&format!("{PREFIX}7-42"), "mine.mp4"),
        ];
        sweep(&root);
        assert!(!abandoned.exists());
        for dir in kept {
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "{}", dir.display());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires FFmpeg and VOID_TEST_MEDIA"]
    fn temp_removed_on_finish_or_cancel() {
        let file = PathBuf::from(std::env::var_os("VOID_TEST_MEDIA").unwrap());
        let tmp = Temp::convert(&file, || true).unwrap();
        let dir = tmp.0.clone();
        assert!(void_storage::probe_duration(&dir.join("play.mp4")).unwrap() > 0.);
        drop(tmp);
        assert!(!dir.exists());
        let first = std::cell::Cell::new(true);
        assert!(Temp::convert(&file, || first.replace(false)).is_err());
    }
}
