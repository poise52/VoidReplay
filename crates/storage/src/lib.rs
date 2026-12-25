// Module: void-storage
// Purpose: Disk export jobs, embedded metadata, media verification, gallery and preview decoding.
// Key items: WriteCommand, Results, Job, tmp, metadata, remux_in_library, gallery, extract_preview_frame.
// Notes: Writes *.partial.mp4 first, verifies streams/duration via ffprobe in a child process with timeout, atomically renames without overwriting, and never uses unsafe code.

// Keep pub(super) explicit on the internal file APIs, even if a module
// is later made public. This also satisfies Rust's unreachable_pub lint.
#[allow(clippy::redundant_pub_crate)]
mod embedded;
pub mod error;
#[allow(clippy::redundant_pub_crate)]
mod folders;
#[allow(clippy::redundant_pub_crate)]
mod formats;
mod frame_index;
pub use frame_index::FrameIndex;
pub mod library;
mod migrate;
pub mod process;
mod share;
pub use share::Share;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Local};
use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};
use void_core::{ClipInfo, Packet, Track, US, mp4::readable_prefix};
use void_media::MuxWriter;
use void_platform_win::{free_space, move_file_no_replace};

pub use error::StorageError;
pub use migrate::migrate_metadata;
use process::run_command;

static SEQ: AtomicUsize = AtomicUsize::new(0);
static VERIFY: Mutex<()> = Mutex::new(());

/// Restrict probes and decoding to media demuxers. In particular a renamed
/// playlist or concat script may not cause FFmpeg to open additional files.
pub const INPUT_FORMATS: &str =
    "mov,mp4,m4a,3gp,3g2,mj2,webm,matroska,avi,mpegts,mpeg,asf,flv,ogg,h264,hevc,mpegvideo,mxf";

#[derive(Debug)]
pub enum WriteCommand {
    Data(Packet, i64),
    Mark(i64),
    Finish,
}

pub type Results = Sender<Result<String, StorageError>>;

#[derive(Debug, Clone)]
pub struct Job {
    pub dir: PathBuf,
    pub game: String,
    pub format: String,
    pub fps: i32,
    pub tracks: Vec<Track>,
}

impl Job {
    fn start(&self, tag: &str) -> Result<(MuxWriter, PathBuf), StorageError> {
        let dir = folders::for_capture(&self.dir, &self.game)?;
        let path = tmp(&dir, tag)?;
        let writer = MuxWriter::new(&path, &self.tracks, self.fps, false)?;
        Ok((writer, path))
    }

    pub fn clip(
        &self,
        packets: Vec<Packet>,
        start_us: i64,
        marks: &[i64],
    ) -> Result<String, StorageError> {
        let expected: u64 =
            packets.iter().map(|p| u64::try_from(p.data.bytes.len()).unwrap_or(0)).sum();
        if let Some(free) = free_space(&self.dir)
            && free <= expected.saturating_add(2_000_000)
        {
            return Err(StorageError::msg("Недостаточно места в папке записей"));
        }
        if !packets.iter().any(Packet::is_idr) {
            return Err(StorageError::msg("Нет доступного ключевого кадра"));
        }
        let (mut writer, path) = self.start("Clip")?;
        for packet in packets {
            writer.write_packet(&packet, packet.pts_us.saturating_sub(start_us))?;
        }
        writer.close()?;
        publish(&path, marks, &self.game, Some(self.tracks.len()), &self.format)
    }

    pub fn record(&self, rx: &Receiver<WriteCommand>) -> Result<String, StorageError> {
        const HEADROOM: u64 = 64 * 1024 * 1024;
        if free_space(&self.dir).is_some_and(|bytes| bytes <= HEADROOM) {
            return Err(StorageError::msg("Недостаточно места для начала записи"));
        }
        let (mut writer, path) = self.start("Session")?;
        let mut marks = Vec::new();
        let mut finished = false;
        for msg in rx {
            match msg {
                WriteCommand::Data(packet, rel_us) => {
                    if packet.is_idr()
                        && rel_us > 0
                        && free_space(&self.dir).is_some_and(|bytes| bytes < HEADROOM)
                    {
                        writer.close()?;
                        let ok =
                            publish(&path, &marks, &self.game, Some(self.tracks.len()), "mp4")?;
                        return Ok(format!("Мало места · {ok}"));
                    }
                    writer.write_packet(&packet, rel_us)?;
                }
                WriteCommand::Mark(rel_us) => marks.push(rel_us),
                WriteCommand::Finish => {
                    finished = true;
                    break;
                }
            }
        }
        writer.close()?;
        if !finished {
            return Err(StorageError::msg(
                "Очередь записи переполнена. Частичный файл оставлен для восстановления",
            ));
        }
        publish(&path, &marks, &self.game, Some(self.tracks.len()), &self.format)
    }
}

pub fn tmp(dir: &Path, tag: &str) -> Result<PathBuf, StorageError> {
    tmp_container(dir, tag, "mp4")
}

fn tmp_container(dir: &Path, tag: &str, extension: &str) -> Result<PathBuf, StorageError> {
    if tag.is_empty() || !tag.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(StorageError::msg("Некорректное имя записи"));
    }
    fs::create_dir_all(dir)?;
    folders::check_dir(dir)?;
    let name = format!(
        "VOID_{}_{}_{:03}.partial.{extension}",
        Local::now().format("%Y-%m-%d_%H-%M-%S-%3f"),
        tag,
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    fs::File::create_new(&path)
        .map_err(|e| StorageError::msg(format!("Не удалось создать временный файл: {e}")))?;
    Ok(path)
}

/// Only bundled media tools or the explicitly configured developer build.
pub fn tool(name: &str) -> Result<Command, StorageError> {
    if !matches!(name, "ffmpeg" | "ffprobe") {
        return Err(StorageError::msg("Неизвестный инструмент обработки видео"));
    }
    let local = std::env::current_exe()?.with_file_name(format!("{name}.exe"));
    let bin = if local.is_file() {
        local
    } else {
        let dir = std::env::var_os("FFMPEG_DIR").ok_or_else(|| {
            StorageError::msg("Положите ffmpeg.exe и ffprobe.exe рядом с VoidReplay.exe")
        })?;
        PathBuf::from(dir).join("bin").join(format!("{name}.exe"))
    };
    if !bin.is_file() {
        return Err(StorageError::msg(format!("Нет файла {}", bin.display())));
    }
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    Ok(cmd)
}

/// Called for visible or opened items only. A scan never starts an external process.
#[must_use]
pub fn probe_duration(path: &Path) -> Option<f64> {
    folders::check_file(path).ok()?;
    let data = run_command(
        tool("ffprobe")
            .ok()?
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1:nk=1",
            ])
            .arg(path),
        Duration::from_secs(8),
    )
    .ok()?;
    std::str::from_utf8(&data)
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.)
}

fn check(path: &Path, streams: Option<usize>) -> Result<f64, StorageError> {
    let _guard = VERIFY.lock().unwrap_or_else(PoisonError::into_inner);
    let data = run_command(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-show_entries",
                "format=duration:stream=codec_type",
                "-of",
                "json",
            ])
            .arg(path),
        Duration::from_secs(10),
    )?;
    let info: Value = serde_json::from_slice(&data)?;
    let len = info
        .get("format")
        .and_then(|v| v.get("duration"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .parse::<f64>()?;
    let list = info
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| StorageError::msg("Нет потоков"))?;
    let has_video =
        list.iter().any(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"));
    if !(len > 0.0 && len.is_finite() && has_video) {
        return Err(StorageError::msg("Видеопоток пуст"));
    }
    if let Some(expected_count) = streams {
        let audio_count = list
            .iter()
            .filter(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"))
            .count();
        if audio_count + 1 != expected_count {
            return Err(StorageError::msg("Не все аудиодорожки сохранились"));
        }
    }
    for start in [0.0, (len - 1.0).max(0.0)] {
        run_command(
            tool("ffmpeg")?
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-xerror",
                    "-protocol_whitelist",
                    "file",
                    "-format_whitelist",
                    INPUT_FORMATS,
                    "-threads",
                    "2",
                    "-ss",
                    &format!("{start:.6}"),
                    "-i",
                ])
                .arg(path)
                .args([
                    "-t",
                    "1",
                    "-map",
                    "0:v:0",
                    "-map",
                    "0:a?",
                    "-fps_mode",
                    "passthrough",
                    "-enc_time_base:v",
                    "demux",
                    "-f",
                    "null",
                    "-",
                ]),
            Duration::from_secs(15),
        )?;
        if len <= 1.0 {
            break;
        }
    }
    Ok(len)
}

fn legacy_bytes(path: &Path) -> Result<Vec<u8>, StorageError> {
    use std::io::Read;
    let size = folders::check_file(path)?.len();
    if size == 0 || size > embedded::MAX_JSON as u64 {
        return Err(StorageError::msg("Неверный размер файла меток"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(size + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(StorageError::msg("Файл меток изменился при чтении"));
    }
    Ok(bytes)
}

fn parse_meta(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Value>(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .ok()
        .filter(Value::is_object)
}

/// Prefer the movie itself. Older libraries remain readable without a write on scan.
#[must_use]
pub fn metadata(path: &Path) -> Value {
    let data = match folders::extension(path).as_str() {
        "mkv" | "webm" => formats::tag(path),
        "mp4" | "mov" | "m4v" => embedded::read(path).ok().flatten(),
        _ => None,
    };
    data.and_then(|bytes| parse_meta(&bytes))
        .or_else(|| {
            if !folders::legacy_movie(path) {
                return None;
            }
            legacy_bytes(&path.with_extension("json")).ok().and_then(|b| parse_meta(&b))
        })
        .unwrap_or(Value::Null)
}

fn embed_verified(path: &Path, payload: &[u8]) -> Result<(), StorageError> {
    embedded::append(path, payload)?;
    if embedded::read(path)?.as_deref() != Some(payload) {
        return Err(StorageError::msg("Проверка встроенных метаданных MP4 не прошла"));
    }
    Ok(())
}

fn publish(
    partial_path: &Path,
    marks: &[i64],
    game: &str,
    streams: Option<usize>,
    format: &str,
) -> Result<String, StorageError> {
    folders::check_file(partial_path)?;
    let len = check(partial_path, streams)?;
    let stem = partial_path
        .file_stem()
        .and_then(|n| n.to_str())
        .and_then(|s| s.strip_suffix(".partial"))
        .ok_or_else(|| StorageError::msg("Некорректный путь к файлу"))?;
    let partial_name = format!("{stem}.mp4");
    let final_path = partial_path.with_file_name(&partial_name);
    #[allow(clippy::cast_precision_loss)]
    let us_f64 = US as f64;
    let mark_secs: Vec<f64> = marks
        .iter()
        .map(|&t| {
            #[allow(clippy::cast_precision_loss)]
            let secs = t as f64 / us_f64;
            secs.clamp(0.0, (len - 0.001).max(0.0))
        })
        .collect();
    let meta = json!({
        "name": partial_name,
        "duration": len,
        "marks": mark_secs,
        "game": game,
        "date": Local::now().to_rfc3339()
    });
    formats::publish(partial_path, &final_path, format, meta, streams, len)
}

/// Accept only a finished clip from the currently selected library.
pub fn check_clip_path(root: &Path, path: &Path) -> Result<(), StorageError> {
    folders::library_file(root, path, false)
}

/// Own only the new remux output. A failed operation must never remove the
/// input, including a partial recording that may still be recoverable.
struct CopyOutput {
    path: PathBuf,
    pending: bool,
}

impl Drop for CopyOutput {
    fn drop(&mut self) {
        if self.pending {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn remux_in_library(
    root: &Path,
    src: &Path,
    trim: Option<(f64, f64)>,
) -> Result<String, StorageError> {
    folders::library_file(root, src, trim.is_none())?;
    let game_folder =
        src.parent().filter(|dir| *dir != root).and_then(Path::file_name).and_then(|s| s.to_str());
    remux_copy(src, trim, game_folder)
}

fn trim_offset(src: &Path, start: f64) -> Result<f64, StorageError> {
    // At zero, keep the full input including any audio priming packets.
    // The first video PTS may be nonzero even when no media was trimmed.
    if start == 0. {
        return Ok(0.);
    }
    let data = run_command(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-select_streams",
                "v:0",
                "-read_intervals",
                &format!("{start:.6}%+#1"),
                "-show_entries",
                "packet=pts_time,flags:format=start_time",
                "-of",
                "json",
            ])
            .arg(src),
        Duration::from_secs(10),
    )?;
    let info: Value = serde_json::from_slice(&data)?;
    let first = info.get("packets").and_then(Value::as_array).and_then(|a| a.first());
    let value = |v: Option<&Value>| {
        v.and_then(Value::as_str).and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite())
    };
    let Some(pts) = value(first.and_then(|p| p.get("pts_time"))) else {
        return Ok(0.);
    };
    // ffprobe packet PTS uses stream time, whereas ffmpeg -ss takes a
    // position relative to the container start (notably MPEG-TS).
    let origin = value(info.get("format").and_then(|v| v.get("start_time"))).unwrap_or(0.);
    Ok((pts - origin).max(0.))
}

fn remux_copy(
    src: &Path,
    trim: Option<(f64, f64)>,
    game_folder: Option<&str>,
) -> Result<String, StorageError> {
    let meta = metadata(src);
    let parent = src.parent().ok_or_else(|| StorageError::msg("Нет каталога"))?;
    let mut cmd = tool("ffmpeg")?;
    let allowed = if trim.is_some() { "file" } else { "file,subfile" };
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-y",
        "-protocol_whitelist",
        allowed,
        "-format_whitelist",
        INPUT_FORMATS,
    ]);
    let mut offset = 0.0_f64;
    if let Some((start_s, end_s)) = trim {
        if !(start_s.is_finite() && end_s.is_finite() && start_s >= 0.0 && end_s > start_s) {
            return Err(StorageError::msg("Неверный интервал"));
        }
        offset = trim_offset(src, start_s)?;
        if !offset.is_finite() || offset >= end_s {
            return Err(StorageError::msg("Нет ключевого кадра до конца фрагмента"));
        }
        if offset > 0. {
            cmd.args(["-ss", &format!("{offset:.6}")]);
        }
        cmd.arg("-i").arg(src).args(["-t", &format!("{:.6}", end_s - offset)]);
    } else {
        let mut reader = fs::File::open(src)?;
        let file_len = reader.metadata()?.len();
        if let Some(end) = readable_prefix(&mut reader, file_len)? {
            cmd.arg("-i").arg(format!("subfile,,start,0,end,{end},,:{}", src.display()));
        } else {
            cmd.arg("-i").arg(src);
        }
    }
    let extension = folders::extension(src);
    let output = match extension.as_str() {
        "mov" => "mov",
        "mp4" | "m4v" | "3gp" | "3g2" | "qt" => "mp4",
        "webm" => "webm",
        _ => "mkv",
    };
    let matroska = matches!(output, "mkv" | "webm");
    let mut dst = CopyOutput {
        path: tmp_container(
            parent,
            if trim.is_some() { "Copy" } else { "Recovered" },
            if matroska { "mkv" } else { "mp4" },
        )?,
        pending: true,
    };
    cmd.args(["-map", "0:v:0", "-map", "0:a?", "-c", "copy", "-map_metadata", "-1"]);
    if !matroska {
        cmd.args(["-movflags", "+faststart"]);
    }
    run_command(cmd.arg(&dst.path), Duration::from_secs(600))?;
    #[allow(clippy::cast_precision_loss)]
    let us_f64 = US as f64;
    let marks: Vec<i64> = meta
        .get("marks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .filter(|&t| t >= offset && trim.is_none_or(|(_, end_s)| t < end_s))
        .map(|t| {
            #[allow(clippy::cast_possible_truncation)]
            let micros = ((t - offset) * us_f64).round() as i64;
            micros
        })
        .collect();
    let game = meta
        .get("game")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "VOID")
        .or(game_folder)
        .unwrap_or("VOID");
    let saved = publish(&dst.path, &marks, game, None, output)?;
    dst.pending = false;
    Ok(saved)
}

pub fn extract_preview_frame(
    path: &Path,
    at_secs: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, StorageError> {
    let expected = frame_bytes(width, height);
    if !at_secs.is_finite() || at_secs < 0.0 || expected.is_none() {
        return Err(StorageError::msg("Некорректные параметры предпросмотра"));
    }
    folders::check_file(path)?;
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:black"
    );
    let rgba = run_command(
        tool("ffmpeg")?
            .args([
                "-nostdin",
                "-v",
                "error",
                "-filter_threads",
                "1",
                "-threads",
                "2",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-ss",
                &format!("{at_secs:.3}"),
                "-i",
            ])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-threads:v",
                "1",
                "-vf",
                &filter,
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ]),
        Duration::from_secs(10),
    )?;
    if Some(rgba.len()) != expected {
        return Err(StorageError::msg("Не удалось получить кадр предпросмотра"));
    }
    Ok(rgba)
}

fn frame_bytes(width: u32, height: u32) -> Option<usize> {
    let bytes = width.checked_mul(height)?.checked_mul(4)?;
    if bytes == 0 || u64::from(bytes) > process::MAX_STDOUT_BYTES {
        return None;
    }
    usize::try_from(bytes).ok()
}

#[must_use]
pub fn gallery(dir: &Path) -> (Vec<ClipInfo>, Vec<PathBuf>) {
    let (paths, partials) = folders::scan(dir);
    let clips = paths
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path;
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            let id = path.strip_prefix(dir).ok()?.to_string_lossy().into_owned();
            // Foreign libraries can contain thousands of files. Leave their
            // media content alone until the user previews or opens an item.
            let meta = if file_name.starts_with("VOID_") { metadata(&path) } else { Value::Null };
            let date = meta
                .get("date")
                .and_then(Value::as_str)
                .filter(|s| DateTime::parse_from_rfc3339(s).is_ok())
                .map(str::to_owned)
                .or_else(|| entry.modified.map(|v| DateTime::<Local>::from(v).to_rfc3339()))
                .unwrap_or_default();
            let size = entry.size;
            let game = meta
                .get("game")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "VOID")
                .or_else(|| path.parent().filter(|p| *p != dir)?.file_name()?.to_str())
                .unwrap_or("VOID")
                .to_owned();
            let duration = meta.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            let marks = meta
                .get("marks")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |arr| arr.iter().filter_map(Value::as_f64).collect());
            Some(ClipInfo { id, name: file_name, game, duration, date, size, marks, path })
        })
        .collect();
    (clips, partials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_exports_keep_only_the_originals() -> Result<(), StorageError> {
        let root = std::env::temp_dir().join(format!(
            "void-bad-export-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&root)?;
        let clip = root.join("VOID_Original.mp4");
        let partial = root.join("VOID_Original.partial.mp4");
        for file in [&clip, &partial] {
            fs::write(file, b"invalid movie")?;
        }
        assert!(remux_in_library(&root, &clip, Some((4., 2.))).is_err());
        assert!(remux_in_library(&root, &clip, Some((f64::NAN, 2.))).is_err());
        assert!(remux_in_library(&root, &partial, None).is_err());
        let staged = CopyOutput { path: tmp(&root, "Copy")?, pending: true };
        fs::write(&staged.path, b"incomplete")?;
        drop(staged);
        assert_eq!(gallery(&root).1.as_slice(), std::slice::from_ref(&partial));
        for file in [clip, partial] {
            assert_eq!(fs::read(&file)?, b"invalid movie");
            fs::remove_file(file)?;
        }
        fs::remove_dir(root)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg with libvpx-vp9, libopus and the two-track VOID_TEST_MEDIA fixture"]
    fn export_formats_and_trim_imports() -> Result<(), StorageError> {
        let fixture = std::env::var_os("VOID_TEST_MEDIA")
            .ok_or_else(|| StorageError::msg("Нет видео для теста"))?;
        let root = std::env::temp_dir().join(format!(
            "void-export-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&root)?;
        let sample = root.join("тест, 01.MP4");
        run_command(
            tool("ffmpeg")?
                .args(["-nostdin", "-v", "error", "-n", "-i"])
                .arg(fixture)
                .args(["-t", "1.2", "-map", "0:v:0", "-map", "0:a?", "-c", "copy"])
                .arg(&sample),
            Duration::from_secs(30),
        )?;
        let bytes = fs::read(&sample)?;
        let json = sample.with_extension("json");
        fs::write(&json, b"foreign")?;
        let duration =
            probe_duration(&sample).ok_or_else(|| StorageError::msg("Нет длительности"))?;
        assert!(duration > 0.9);
        for format in ["mp4", "mkv", "mov", "webm"] {
            let dir = folders::for_capture(&root, format)?;
            let staging = dir.join("VOID_Original.partial.mp4");
            let dest = dir.join(format!("VOID_Original.{format}"));
            fs::write(&staging, &bytes)?;
            let msg = publish(&staging, &[200_000], "Игра", Some(3), format)?;
            assert!(dest.is_file(), "{msg}");
            assert!(!staging.exists() && !dest.with_extension("json").exists());
            assert_eq!(metadata(&dest)["name"], format!("VOID_Original.{format}"));
            assert_eq!(metadata(&dest)["game"], "Игра");
            assert_eq!(metadata(&dest)["marks"], json!([0.2]));
            assert_eq!(gallery(&dir).0.len(), 1);
            let original = fs::read(&dest)?;
            remux_in_library(&root, &dest, Some((0., 0.8)))?;
            assert_eq!(original, fs::read(&dest)?);
            let (clips, partials) = gallery(&dir);
            assert_eq!(partials.len(), 0);
            assert_eq!(clips.len(), 2);
            for clip in clips {
                assert_eq!(folders::extension(&clip.path), format);
                assert_eq!(clip.marks, vec![0.2]);
                fs::remove_file(clip.path)?;
            }
            fs::remove_dir(&dir)?;
        }
        remux_in_library(&root, &sample, Some((0., 0.8)))?;
        assert_eq!(fs::read(&sample)?, bytes);
        assert_eq!(fs::read(&json)?, b"foreign");
        let occupied = root.join("VOID_Test.mkv");
        fs::write(&occupied, b"keep")?;
        let temp = root.join("VOID_Test.partial.mp4");
        fs::write(&temp, &bytes)?;
        let result = publish(&temp, &[100_000], "Игра", Some(3), "mkv")?;
        assert!(result.contains("MP4 вместо mkv"));
        assert_eq!(fs::read(&occupied)?, b"keep");
        assert!(occupied.with_extension("mp4").is_file());
        for entry in fs::read_dir(&root)? {
            fs::remove_file(entry?.path())?;
        }
        fs::remove_dir(root)?;
        Ok(())
    }

    #[test]
    fn checked_preview_buffer_sizes() {
        assert_eq!(frame_bytes(224, 126), Some(112_896));
        assert_eq!(frame_bytes(0, 126), None);
        assert_eq!(frame_bytes(u32::MAX, u32::MAX), None);
        assert_eq!(frame_bytes(4096, 4096), None);
    }

    #[test]
    fn reject_empty_recording() {
        assert!(check(Path::new("missing-test-nofile.mp4"), Some(2)).is_err());
    }

    #[test]
    #[ignore = "requires an H264/AAC fixture in VOID_TEST_MEDIA"]
    fn copy_recover_collisions() -> Result<(), StorageError> {
        let src = PathBuf::from(
            std::env::var("VOID_TEST_MEDIA")
                .map_err(|_| StorageError::msg("VOID_TEST_MEDIA not set"))?,
        );
        let dir = src.parent().unwrap().join(format!("checks-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let game = folders::for_capture(&dir, "fixture.exe")?;
        let stem = game.join("VOID_Original.mp4");
        fs::copy(&src, &stem)?;
        assert_eq!(extract_preview_frame(&stem, 0.2, 224, 126)?.len(), 112_896);
        fs::write(stem.with_extension("json"), br#"{"marks":[0.05,2.4,6.7]}"#)?;
        let original = fs::read(&stem)?;
        assert!(remux_in_library(&dir, &stem, Some((4., 2.))).is_err());
        assert_eq!(gallery(&dir).1.len(), 0);
        remux_in_library(&dir, &stem, Some((1.45, 3.8)))?;
        let copy = gallery(&dir).0.into_iter().map(|c| c.path).find(|f| *f != stem).unwrap();
        let length = check(&copy, Some(3))?;
        assert!((2.3..=3.9).contains(&length));
        assert!(!copy.with_extension("json").exists());
        assert_eq!(metadata(&copy)["marks"].as_array().unwrap().len(), 1);
        assert_eq!(original, fs::read(&stem)?);
        assert_eq!(copy.parent(), Some(game.as_path()));
        let partial = game.join("VOID_Original.partial.mp4");
        fs::copy(&copy, &partial)?;
        assert!(publish(&partial, &[], "test", Some(3), "mp4").is_err());
        assert_eq!(original, fs::read(&stem)?);
        let damaged = game.join("VOID_Damaged.partial.mp4");
        run_command(
            tool("ffmpeg")?
                .arg("-i")
                .arg(&stem)
                .args(["-map", "0", "-c", "copy", "-movflags", "frag_keyframe+empty_moov"])
                .arg(&damaged),
            Duration::from_secs(30),
        )?;
        let n = fs::metadata(&damaged)?.len();
        fs::OpenOptions::new().write(true).open(&damaged)?.set_len(n - n / 5)?;
        remux_in_library(&dir, &damaged, None)?;
        assert_eq!(fs::metadata(&damaged)?.len(), n - n / 5);
        let (clips, partials) = gallery(&dir);
        assert_eq!(clips.len(), 3);
        assert!(clips.iter().all(|clip| clip.path.parent() == Some(game.as_path())));
        assert!(partials.contains(&damaged));
        for clip in clips.iter().filter(|clip| clip.path != stem) {
            assert!(embedded::read(&clip.path)?.is_some());
            assert!(!clip.path.with_extension("json").exists());
            assert!(clip.duration > 0.);
            assert_eq!(metadata(&clip.path)["game"], "fixture");
        }
        Ok(())
    }
}
