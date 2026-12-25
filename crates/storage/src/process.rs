// Module: void-storage::process
// Purpose: Bounded-timeout subprocess runner draining stdout concurrently to avoid pipe deadlocks.
// Key items: spawn, run_command, run_cancellable.
// Notes: Reads stdout on a dedicated thread up to a hard 16 MiB cap, polls exit status against the timeout, and kills hung child processes.

use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::error::StorageError;

pub(super) const MAX_STDOUT_BYTES: u64 = 16 * 1024 * 1024;

/// Start a media tool that never outlives this process.
pub fn spawn(cmd: &mut Command) -> Result<Child, StorageError> {
    let child = cmd.spawn()?;
    void_platform_win::job::end_with_parent(&child);
    Ok(child)
}

pub fn run_command(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>, StorageError> {
    run_cancellable(cmd, timeout, &AtomicBool::new(false))
}

/// Abort a local probe when the user closes the file it belongs to.
pub fn run_cancellable(
    cmd: &mut Command,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<Vec<u8>, StorageError> {
    if stop.load(Ordering::Acquire) {
        return Err(StorageError::msg("Проверка отменена"));
    }
    let mut child = spawn(cmd.stdout(Stdio::piped()))?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(StorageError::msg("Не удалось перехватить stdout процесса"));
    };
    let reader = thread::Builder::new()
        .name("void-media-output".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let res = stdout.take(MAX_STDOUT_BYTES + 1).read_to_end(&mut buf);
            res.map(|_| buf)
        })
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;

    let start = Instant::now();
    let status = loop {
        let err = match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) if stop.load(Ordering::Acquire) => {
                Some(StorageError::msg("Проверка отменена"))
            }
            Ok(None) if start.elapsed() > timeout => {
                Some(StorageError::msg("Истекло время проверки файла"))
            }
            Ok(None) => None,
            Err(e) => Some(StorageError::from(e)),
        };
        if let Some(e) = err {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(e);
        }
        thread::sleep(Duration::from_millis(25));
    };

    let output = reader
        .join()
        .map_err(|_| StorageError::msg("Поток чтения stdout завершился с ошибкой"))??;
    if output.len() as u64 > MAX_STDOUT_BYTES {
        return Err(StorageError::msg("Превышен лимит ответа инструмента обработки видео"));
    }
    if !status.success() {
        return Err(StorageError::msg("Не удалось прочитать или обработать медиафайл"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires FFmpeg"]
    fn cancellation_reaps_an_already_running_decoder() -> Result<(), StorageError> {
        let stop = AtomicBool::new(false);
        let mut cmd = crate::tool("ffmpeg")?;
        cmd.args([
            "-v",
            "error",
            "-nostdin",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "color=s=160x90:r=10:d=20",
            "-f",
            "null",
            "-",
        ]);
        let start = Instant::now();
        let result = thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(350));
                stop.store(true, Ordering::Release);
            });
            run_cancellable(&mut cmd, Duration::from_secs(5), &stop)
        });
        assert!(matches!(result, Err(StorageError::Message(ref e)) if e.contains("отменена")));
        assert!(start.elapsed() < Duration::from_secs(3));
        Ok(())
    }
}
