// Module: void-core
// Purpose: Pure cross-platform domain crate root with unsafe_code forbidden.
// Key items: audio_dsp, frame_clock, hotkeys, mp4, nal, ring, settings, types.
// Notes: Zero OS or async dependencies; contains reusable capture math, validation, ring-buffer budgeting, and shared DTOs.

pub mod encoder;
pub use encoder::Encoder;
pub mod audio_dsp;
pub mod capture;
pub mod compat;
pub mod export;
pub mod frame_clock;
pub mod games;
pub mod hotkeys;
pub mod library;
pub mod locale;
pub mod microphone;
pub mod mp4;
pub mod nal;
pub mod ring;
pub mod settings;
pub mod types;
pub mod updates;

pub use audio_dsp::{
    AUDIO_BLOCK_FRAMES, AUDIO_SAMPLE_RATE, PcmAlignmentWindow, StereoFrame, StereoLookaheadLimiter,
};
pub use capture::{Capture, CaptureJob, CaptureMsg};
pub use compat::WindowsBuild;
pub use frame_clock::FrameClock;
pub use hotkeys::{HotkeyError, parse_key, validate_keys};
pub use mp4::{Mp4PrefixError, readable_prefix};
pub use nal::has_nal;
pub use ring::{
    Budget, Packet, Payload, Request, STALL_SECONDS, SWEEP_MARGIN, encoder_reserve, history_bytes,
    trim_history,
};
pub use settings::{Settings, SettingsError};
pub use types::{
    CaptureCommand, CaptureEvent, ClipInfo, HotkeyCode, MicDevice, ProcessId, Source, Track,
    TrackId, US, WindowHandle,
};
