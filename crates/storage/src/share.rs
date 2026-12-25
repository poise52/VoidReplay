//! Local MP4 exports. Only explicitly selected streams enter the output.
//! No calls to Discord, network access or automatic clipboard replacement.
use super::{
    CopyOutput, INPUT_FORMATS, Results, StorageError, check, check_clip_path, embed_verified,
    free_space, fs, move_file_no_replace, run_command, tmp, tool,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use void_core::export::{Edit, Soundtrack};

static BUSY: AtomicBool = AtomicBool::new(false);
struct Reservation;
impl Drop for Reservation {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Share {
    pub start: f64,
    pub end: f64,
    pub edit: Edit,
}

fn mix_filter(levels: [u8; 4]) -> String {
    use std::fmt::Write as _;
    let mut filters = String::new();
    let mut labels = String::new();
    let mut count = 0;
    for (i, percent) in levels.into_iter().enumerate().filter(|&(_, v)| v != 0) {
        // Keep the stream offset, even when one microphone started slightly later.
        // Zero-gain inputs are never referenced. Never use ffmpeg's implicit track.
        let _ = write!(
            filters,
            "[0:a:{i}]aresample=48000:async=1:first_pts=0,\
            aformat=sample_fmts=fltp:channel_layouts=stereo,volume={percent}/100[a{i}];"
        );
        let _ = write!(labels, "[a{i}]");
        count += 1;
    }
    format!(
        "{filters}{labels}amix=inputs={count}:duration=longest:normalize=0,\
        alimiter=limit=0.95:level=0:latency=1[out]"
    )
}

fn audio_map(cmd: &mut Command, edit: Edit) {
    match edit.audio {
        Soundtrack::Silent => {
            cmd.arg("-an");
            return;
        }
        Soundtrack::Track(idx) => {
            cmd.args(["-map", &format!("0:a:{idx}")]);
        }
        Soundtrack::Mix(levels) => {
            cmd.args([
                "-filter_complex_threads",
                "1",
                "-filter_complex",
                &mix_filter(levels),
                "-map",
                "[out]",
            ]);
        }
    }
    let rate = if edit.limit_mb.is_some() { "128k" } else { "256k" };
    cmd.args(["-c:a", "aac", "-ac", "2", "-ar", "48000", "-b:a", rate]);
}

fn picture_filter(rate: u32, portrait: Option<u8>) -> String {
    let (long, short) = match rate {
        0..=999 => (640, 360),
        1000..=2899 => (960, 540),
        2900..=5999 => (1280, 720),
        _ => (1920, 1080),
    };
    if let Some(pos) = portrait {
        // Crop before scaling. This bounds the intermediate even on ultrawide inputs.
        // Keep the preview and the file in display, not encoded, coordinates.
        return format!(
            "crop=w='max(2,trunc(min(iw,ih*9/16/sar)/2)*2)':\
             h='max(2,trunc(min(ih,iw*16/9*sar)/2)*2)':\
             x='(iw-ow)*{pos}/100':y='(ih-oh)*{pos}/100',\
             scale={short}:{long},setsar=1,format=yuv420p"
        );
    }
    format!(
        "scale=w='min(iw,{long})':h='min(ih,{short})':force_original_aspect_ratio=decrease:\
         force_divisible_by=2:reset_sar=1,format=yuv420p"
    )
}

impl Share {
    fn bitrate(self) -> Result<u32, StorageError> {
        if !self.start.is_finite()
            || !self.end.is_finite()
            || self.start < 0.
            || self.end <= self.start
            || !self.edit.valid()
        {
            return Err(StorageError::msg("Проверьте границы фрагмента и размер файла"));
        }
        let Some(limit) = self.edit.limit_mb else { return Ok(24_000) };
        // Decimal MB, including 12% safety margin for the container, metadata and encoder drift.
        let audio = if self.edit.audio == Soundtrack::Silent { 0. } else { 128. };
        let rate = f64::from(limit) * 7040. / (self.end - self.start) - audio;
        if rate < 180. {
            return Err(StorageError::msg("Укоротите фрагмент или увеличьте лимит размера"));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // Positive number clamped to at most 18 Mbit/s.
        Ok(rate.min(18_000.) as u32)
    }

    /// Reserve before starting the worker so repeated clicks cannot queue transcodes.
    pub fn spawn(self, root: PathBuf, path: PathBuf, tx: Results) -> Result<(), StorageError> {
        self.bitrate()?;
        check_clip_path(&root, &path)?;
        if BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return Err(StorageError::msg("Дождитесь завершения экспорта MP4"));
        }
        let guard = Reservation;
        std::thread::Builder::new().name("void-mp4-export".into()).spawn(move || {
            let _reservation = guard;
            let saved = self
                .save(&root, &path)
                .map(|_| "Фрагмент MP4 сохранён рядом с оригиналом".to_string());
            let _ = tx.send(saved);
        })?;
        Ok(())
    }

    fn encode(self, src: &Path, dest: &Path, rate: u32) -> Result<(), StorageError> {
        let duration = self.end - self.start;
        let mut cmd = tool("ffmpeg")?;
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            INPUT_FORMATS,
            "-filter_threads",
            "1",
            "-threads",
            "2",
            "-ss",
            // A paused frame seek rounds a PTS upwards by one microsecond.
            // Include that sample at the beginning of a selected interval.
            &format!("{:.6}", (self.start - 0.000_002).max(0.)),
            "-i",
        ])
        .arg(src)
        .args([
            "-t",
            &format!("{duration:.6}"),
            "-map",
            "0:V:0",
            "-map_metadata",
            "-1",
            "-map_metadata:s",
            "-1",
            "-map_chapters",
            "-1",
            "-sn",
            "-dn",
        ]);
        audio_map(&mut cmd, self.edit);
        let filter = picture_filter(rate, self.edit.portrait);
        if let Some(mb) = self.edit.limit_mb {
            let fps = if rate >= 4500 { "60" } else { "30" };
            cmd.args(["-fpsmax:v", fps, "-fs", &(u64::from(mb) * 1_000_000).to_string()]);
        } else {
            cmd.args(["-fps_mode:v", "vfr", "-enc_time_base:v", "1:60000"]);
        }
        let timeout = Duration::from_secs_f64(duration.mul_add(12., 60.).clamp(60., 1800.));
        run_command(
            cmd.args([
                "-vf",
                &filter,
                "-c:v",
                "libopenh264",
                "-b:v",
                &format!("{rate}k"),
                "-threads:v",
                "2",
                "-movflags",
                "+faststart",
            ])
            .arg(dest),
            timeout,
        )?;
        Ok(())
    }

    fn save(mut self, root: &Path, src: &Path) -> Result<PathBuf, StorageError> {
        self.bitrate()?;
        check_clip_path(root, src)?;
        // A paused playback clock can be between two presentations. Resolve only
        // the explicitly marked frame bounds, preserving manually typed times.
        if self.edit.at_frames != [false; 2] {
            let mut index = super::FrameIndex::new(src);
            let stop = AtomicBool::new(false);
            if self.edit.at_frames[0] {
                self.start = index.resolve(self.start, 0, &stop)?;
            }
            if self.edit.at_frames[1] {
                self.end = index.resolve(self.end, 0, &stop)?;
            }
        }
        let mut rate = self.bitrate()?;
        let parent = src.parent().ok_or_else(|| StorageError::msg("Нет каталога"))?;
        let size_cap = self.edit.limit_mb.map(|mb| u64::from(mb) * 1_000_000);
        let duration = Duration::try_from_secs_f64(self.end - self.start)
            .map_err(|_| StorageError::msg("Недопустимая длина фрагмента"))?;
        // Allow for AAC, the container and bitrate variance above 24 Mbit/s.
        let reserve = size_cap
            .unwrap_or_else(|| duration.as_secs().saturating_add(1).saturating_mul(3_500_000));
        if free_space(parent).is_some_and(|bytes| bytes < reserve.saturating_add(2_000_000)) {
            return Err(StorageError::msg("Недостаточно места для экспорта"));
        }
        let tag = if size_cap.is_some() { "Discord" } else { "Export" };
        let mut out = CopyOutput { path: tmp(parent, tag)?, pending: true };
        let stem = out
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".partial"))
            .ok_or_else(|| StorageError::msg("Проверьте путь к клипу"))?;
        let name = format!("{stem}.mp4");
        let dest = parent.join(&name);
        for _ in 0..3 {
            self.encode(src, &out.path, rate)?;
            let bytes = fs::metadata(&out.path)?.len();
            if size_cap.is_none_or(|cap| bytes.saturating_add(4096) < cap) {
                let has_audio = self.edit.audio != Soundtrack::Silent;
                let seconds = check(&out.path, Some(usize::from(has_audio) + 1))?;
                if (self.end - self.start - seconds).abs() > 0.25 {
                    return Err(StorageError::msg("Неполный фрагмент. Проверьте границы экспорта"));
                }
                let game = if size_cap.is_some() { "Discord" } else { "Фрагмент" };
                let meta = serde_json::json!({"game":game,"date":chrono::Local::now().to_rfc3339(),"name":name,"marks":[],"duration":seconds});
                embed_verified(&out.path, &serde_json::to_vec(&meta)?)?;
                let file = fs::File::options().write(true).open(&out.path)?;
                let actual = file.metadata()?.len();
                if size_cap.is_none_or(|cap| actual <= cap) {
                    file.sync_all()?;
                    drop(file);
                    move_file_no_replace(&out.path, &dest)?;
                    out.pending = false;
                    return Ok(dest);
                }
            }
            rate = rate * 2 / 3;
            if rate < 150 {
                break;
            }
        }
        Err(StorageError::msg(
            "Не удалось уложиться в лимит. Укоротите фрагмент или увеличьте размер.",
        ))
    }
}

#[cfg(test)]
mod tests;
