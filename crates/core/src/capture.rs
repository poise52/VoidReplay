//! Contract between the recording pipeline and whatever produces its frames
//! and sound. The pipeline never calls the operating system directly.
use std::{
    sync::{Arc, atomic::AtomicBool},
    thread::JoinHandle,
};

use crossbeam_channel::Sender;

use crate::{Budget, CaptureEvent, Packet, Settings, Source, Track, WindowHandle};

#[derive(Debug)]
pub enum CaptureMsg {
    Packet(Packet),
    Track(Track),
    Event(CaptureEvent),
    End,
}

/// One session. The flags stay shared with the pipeline while it runs.
#[derive(Debug, Clone)]
pub struct CaptureJob {
    pub source: Source,
    pub settings: Settings,
    pub tx: Sender<CaptureMsg>,
    pub stop: Arc<AtomicBool>,
    pub budget: Budget,
    pub video_idle: Arc<AtomicBool>,
    pub audio_idle: Arc<AtomicBool>,
    pub mic_muted: Arc<AtomicBool>,
}

pub trait Capture: Send {
    /// Every returned worker sends `CaptureMsg::End` exactly once, and soon
    /// after `stop` is set. The pipeline drains the channel until then.
    fn start(&self, job: CaptureJob) -> Vec<JoinHandle<()>>;

    /// Monotonic microseconds, the time base of every packet and command.
    fn now(&self) -> i64;

    /// Time since the last user input, or `None` when it is unknown.
    fn idle_ms(&self) -> Option<u32>;

    /// Foreground application of a recorded monitor. Only used to name clips.
    fn application(&self, monitor: WindowHandle) -> Option<String>;
}
