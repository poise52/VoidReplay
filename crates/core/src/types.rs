// Module: void-core::types
// Purpose: Core newtypes, capture commands/events, track identifiers, and cross-crate DTOs.
// Key items: WindowHandle, ProcessId, HotkeyCode, TrackId, CaptureCommand, CaptureEvent, Source, MicDevice, ClipInfo, Track, US.
// Notes: Shared contract across platform-win, media-ffmpeg, storage, engine, ui, and app with microsecond timestamp constants.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const US: i64 = 1_000_000;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct WindowHandle(pub usize);

#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ProcessId(pub u32);

#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HotkeyCode(pub u32);

impl HotkeyCode {
    #[must_use]
    pub const fn new(modifiers: u32, vk: u32) -> Self {
        Self((modifiers << 16) | (vk & 0xFFFF))
    }

    #[must_use]
    pub const fn modifiers(self) -> u32 {
        self.0 >> 16
    }

    #[must_use]
    pub const fn virtual_key(self) -> u32 {
        self.0 & 0xFFFF
    }

    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("неизвестный идентификатор дорожки: {0}")]
pub struct InvalidTrackIdError(pub i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum TrackId {
    Video = 0,
    Mix = 1,
    Game = 2,
    Mic = 3,
    Chat = 4,
}

impl TrackId {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] =
        [Self::Video, Self::Mix, Self::Game, Self::Mic, Self::Chat];

    #[must_use]
    pub const fn as_raw(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn as_index(self) -> usize {
        match self {
            Self::Video => 0,
            Self::Mix => 1,
            Self::Game => 2,
            Self::Mic => 3,
            Self::Chat => 4,
        }
    }

    #[must_use]
    pub const fn is_audio(self) -> bool {
        !matches!(self, Self::Video)
    }

    #[must_use]
    pub const fn handler_name(self) -> &'static str {
        match self {
            Self::Video => "",
            Self::Mix => "Mix",
            Self::Game => "Game",
            Self::Mic => "Mic",
            Self::Chat => "Chat",
        }
    }
}

impl TryFrom<i32> for TrackId {
    type Error = InvalidTrackIdError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Video),
            1 => Ok(Self::Mix),
            2 => Ok(Self::Game),
            3 => Ok(Self::Mic),
            4 => Ok(Self::Chat),
            other => Err(InvalidTrackIdError(other)),
        }
    }
}

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptureCommand {
    Replay,
    Clip,
    Record,
    Pause,
    Mark,
    Stop,
}

impl CaptureCommand {
    #[must_use]
    pub fn parse(cmd: &str) -> Option<Self> {
        match cmd {
            "replay" => Some(Self::Replay),
            "clip" => Some(Self::Clip),
            "record" => Some(Self::Record),
            "pause" => Some(Self::Pause),
            "mark" => Some(Self::Mark),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    EncoderSelected(crate::Encoder),
    Fatal(String),
    Log(String),
    SourceClosed(String),
    VideoDrops(i32),
    VideoResize,
    OverlayFilter(i32),
    AudioPeak {
        channel: usize,
        percent: i32,
    },
    /// One input failed. Its track continues in silence.
    AudioLost {
        channel: usize,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub id: String,
    pub pid: u32,
    pub name: String,
    pub monitor: bool,
    pub exe: String,
    #[serde(skip)]
    pub path: String,
    #[serde(skip)]
    pub hwnd: usize,
}

impl Source {
    #[must_use]
    pub const fn window_handle(&self) -> WindowHandle {
        WindowHandle(self.hwnd)
    }

    #[must_use]
    pub const fn process_id(&self) -> ProcessId {
        ProcessId(self.pid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MicDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipInfo {
    pub id: String,
    pub name: String,
    pub game: String,
    pub duration: f64,
    pub date: String,
    pub size: u64,
    pub marks: Vec<f64>,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: TrackId,
    pub width_or_rate: i32,
    pub height_or_channels: i32,
    pub extra: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_id_roundtrip() {
        for track in TrackId::ALL {
            assert_eq!(TrackId::try_from(track.as_raw()), Ok(track));
            assert!(track.as_index() < TrackId::COUNT);
        }
        assert!(TrackId::try_from(-1).is_err());
        assert!(TrackId::try_from(5).is_err());
    }

    #[test]
    fn hotkey_code_bit_packing() {
        let code = HotkeyCode::new(0x4, 0x22);
        assert_eq!(code.modifiers(), 0x4);
        assert_eq!(code.virtual_key(), 0x22);
        assert_eq!(code.raw(), 0x4_0022);
    }

    #[test]
    fn capture_command_parse() {
        assert_eq!(CaptureCommand::parse("replay"), Some(CaptureCommand::Replay));
        assert_eq!(CaptureCommand::parse("clip"), Some(CaptureCommand::Clip));
        assert_eq!(CaptureCommand::parse("long"), None);
        assert_eq!(CaptureCommand::parse("record"), Some(CaptureCommand::Record));
        assert_eq!(CaptureCommand::parse("pause"), Some(CaptureCommand::Pause));
        assert_eq!(CaptureCommand::parse("mark"), Some(CaptureCommand::Mark));
        assert_eq!(CaptureCommand::parse("stop"), Some(CaptureCommand::Stop));
        assert_eq!(CaptureCommand::parse("unknown"), None);
    }
}
