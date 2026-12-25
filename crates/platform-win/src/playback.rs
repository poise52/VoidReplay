//! Windows clip playback on a dedicated single-owner worker thread.
//!
//! WinRT callbacks only signal availability. The worker exclusively owns the
//! playback session, the D3D11 immediate context and the staging texture.
use crossbeam_channel::Sender;
use std::{path::Path, time::Duration};

#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error("{0}")]
    Message(&'static str),
    #[cfg(windows)]
    #[error("Ошибка воспроизведения Windows · {0}")]
    Windows(#[from] windows::core::Error),
}

type Result<T> = std::result::Result<T, PlaybackError>;

#[derive(Debug, Clone, Copy)]
pub struct State {
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub volume: f64,
    pub muted: bool,
    pub tracks: u32,
    pub track: u32,
}

#[derive(Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed BGRA with opaque alpha, first row at the top.
    pub bgra: Vec<u8>,
    recycle: Sender<Vec<u8>>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        // The output of a closed clip or another size no longer takes buffers.
        let _ = self.recycle.try_send(std::mem::take(&mut self.bgra));
    }
}

/// Copy one row of BGRA pixels and drop the undefined alpha of the video surface.
#[cfg_attr(not(windows), allow(dead_code))]
fn opaque(line: &mut [u8], pixels: &[u8]) {
    for (dst, src) in line.as_chunks_mut::<4>().0.iter_mut().zip(pixels.as_chunks::<4>().0) {
        *dst = (u32::from_le_bytes(*src) | 0xff00_0000).to_le_bytes();
    }
}

#[cfg(windows)]
pub use imp::Player;

#[cfg(windows)]
mod imp {
    use super::Sender;
    use super::{Duration, Frame, Path, PlaybackError::Message, Result, State, opaque};
    use crossbeam_channel::{Receiver, bounded};
    use std::{
        marker::PhantomData,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        },
        time::Instant,
    };
    use windows::{
        Foundation::{TimeSpan, TypedEventHandler, Uri},
        Graphics::DirectX::Direct3D11::IDirect3DSurface,
        Media::{
            Core::MediaSource,
            Playback::{
                MediaPlaybackItem, MediaPlaybackSession, MediaPlayer, MediaPlayerFailedEventArgs,
            },
        },
        Win32::{
            Foundation::HMODULE,
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                Direct3D11::{
                    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D,
                },
                Dxgi::{
                    Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                    IDXGISurface,
                },
            },
            System::Com::{CO_MTA_USAGE_COOKIE, CoDecrementMTAUsage, CoIncrementMTAUsage},
            System::WinRT::{
                Direct3D11::CreateDirect3D11SurfaceFromDXGISurface, RO_INIT_MULTITHREADED,
                RoInitialize, RoUninitialize,
            },
        },
        core::{HSTRING, IInspectable, Interface},
    };

    fn seconds(time: TimeSpan) -> f64 {
        let ticks = u64::try_from(time.Duration).unwrap_or_default();
        Duration::from_nanos(ticks.saturating_mul(100)).as_secs_f64()
    }
    const OPENED: u8 = 1;
    const FAILED: u8 = 2;
    const ENDED: u8 = 4;
    const FRAME: u8 = 8;

    struct MediaRuntime(CO_MTA_USAGE_COOKIE);

    impl Drop for MediaRuntime {
        fn drop(&mut self) {
            // SAFETY: this unique guard owns one successful increment. Drop
            // runs when the UI loop returns, before process shutdown.
            let _ = unsafe { CoDecrementMTAUsage(self.0) };
        }
    }

    #[derive(Debug)]
    struct Apartment(PhantomData<Rc<()>>);
    impl Apartment {
        fn new() -> Result<Self> {
            // SAFETY: initialize this worker thread. PhantomData keeps the
            // matching uninitialize on this same thread, including error paths.
            unsafe {
                RoInitialize(RO_INIT_MULTITHREADED)?;
            }
            Ok(Self(PhantomData))
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: exactly one successful RoInitialize for this guard.
            unsafe {
                RoUninitialize();
            }
        }
    }

    #[derive(Debug)]
    struct Output {
        ctx: ID3D11DeviceContext,
        render: ID3D11Texture2D,
        readback: ID3D11Texture2D,
        surface: IDirect3DSurface,
        width: u32,
        height: u32,
        recycle: Sender<Vec<u8>>,
        spare: Receiver<Vec<u8>>,
    }
    fn fit(width: u32, height: u32, fullscreen: bool) -> (u32, u32) {
        // Use the tighter constraint and round to an even pixel size for 4:2:0 video.
        let (target, source) = if u64::from(width) * 540 >= u64::from(height) * 960 {
            (if fullscreen { 1920 } else { 960 }, width.max(1))
        } else {
            (if fullscreen { 1080 } else { 540 }, height.max(1))
        };
        let side = |n: u32| {
            let scaled = (u64::from(n) * u64::from(target.min(source)) + u64::from(source / 2))
                / u64::from(source);
            (u32::try_from(scaled).unwrap_or(2) & !1).max(2)
        };
        (side(width), side(height))
    }

    struct Mapped<'a>(&'a Output);
    impl Drop for Mapped<'_> {
        fn drop(&mut self) {
            // SAFETY: one successful Map on this resource. No slices outlive the guard.
            unsafe {
                self.0.ctx.Unmap(&self.0.readback, 0);
            }
        }
    }

    impl Output {
        fn new(width: u32, height: u32, fullscreen: bool) -> Result<Self> {
            let (width, height) = fit(width, height, fullscreen);
            let mut device = None;
            let mut ctx = None;
            // SAFETY: default hardware adapter, valid out pointers owned by this thread.
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    Some(&raw mut ctx),
                )?;
            }
            let device = device.ok_or(Message("Нет устройства Direct3D"))?;
            let ctx = ctx.ok_or(Message("Нет контекста Direct3D"))?;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)
                    .0
                    .cast_unsigned(),
                ..Default::default()
            };
            let texture = |description: D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D> {
                let mut out = None;
                // SAFETY: valid single-plane description and output storage.
                unsafe {
                    device.CreateTexture2D(&raw const description, None, Some(&raw mut out))?;
                }
                out.ok_or(Message("Не удалось создать текстуру видео"))
            };
            let render = texture(desc)?;
            let readback = texture(D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            })?;
            let dxgi: IDXGISurface = render.cast()?;
            // SAFETY: single-plane texture and owned COM reference live through the call.
            let surface = unsafe { CreateDirect3D11SurfaceFromDXGISurface(&dxgi) }?.cast()?;
            // One frame waits in the mailbox while the UI uploads another.
            let (recycle, spare) = bounded(2);
            Ok(Self { ctx, render, readback, surface, width, height, recycle, spare })
        }
        fn read(&self, player: &MediaPlayer) -> Result<Frame> {
            player.CopyFrameToVideoSurface(&self.surface)?;
            // SAFETY: both textures are unmapped and on our device with identical size,
            // format, array count and mip levels. The source now holds a video frame.
            unsafe {
                self.ctx.CopyResource(&self.readback, &self.render);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: staging texture has CPU read access. Mapping blocks until copy completes.
            unsafe {
                self.ctx.Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
            }
            let _guard = Mapped(self);
            let row = self.width as usize * 4;
            let rows = self.height as usize;
            let pitch = mapped.RowPitch as usize;
            if mapped.pData.is_null() || pitch < row || pitch > isize::MAX as usize / rows {
                return Err(Message("Неверная ширина строки видео"));
            }
            // fit() limits storage to 1920 × 1080 × 4 bytes, including extreme source sizes.
            let mut bgra = self.spare.try_recv().unwrap_or_default();
            bgra.resize(row * rows, 0);
            for (y, line) in bgra.chunks_exact_mut(row).enumerate() {
                let start = mapped.pData.cast::<u8>().wrapping_add(y * pitch);
                // SAFETY: y is within the texture height. The live read mapping
                // provides at least 'row' initialized bytes from this start,
                // excluding all alignment padding.
                let pixels = unsafe { std::slice::from_raw_parts(start, row) };
                opaque(line, pixels);
            }
            let recycle = self.recycle.clone();
            Ok(Frame { width: self.width, height: self.height, bgra, recycle })
        }
    }

    #[derive(Debug, Clone)]
    struct Notify {
        flags: Arc<AtomicU8>,
        wake: Sender<()>,
    }
    impl Notify {
        fn send(&self, event: u8) {
            self.flags.fetch_or(event, Ordering::Release);
            let _ = self.wake.try_send(());
        }
        fn handler(&self, event: u8) -> TypedEventHandler<MediaPlayer, IInspectable> {
            let notify = self.clone();
            TypedEventHandler::new(move |_, _| {
                notify.send(event);
                Ok(())
            })
        }
    }

    #[derive(Debug)]
    #[expect(
        clippy::struct_excessive_bools,
        reason = "Readiness, transport, end of stream and output size are independent"
    )]
    pub struct Player {
        media: MediaPlayer,
        session: MediaPlaybackSession,
        item: MediaPlaybackItem,
        output: Option<Output>,
        fullscreen: bool,
        flags: Arc<AtomicU8>,
        wake: Receiver<()>,
        opened_token: Option<i64>,
        failed_token: Option<i64>,
        frame_token: Option<i64>,
        ended_token: Option<i64>,
        started: Instant,
        pending_seek: Option<f64>,
        restore_mute: Option<(bool, Instant)>,
        ready: bool,
        paused: bool,
        ended: bool,
        // Field drop order keeps the runtime alive until all COM objects are gone.
        _apartment: Apartment,
    }

    impl Drop for Player {
        fn drop(&mut self) {
            if let Some(t) = self.frame_token.take() {
                let _ = self.media.RemoveVideoFrameAvailable(t);
            }
            if let Some(t) = self.ended_token.take() {
                let _ = self.media.RemoveMediaEnded(t);
            }
            if let Some(t) = self.opened_token.take() {
                let _ = self.media.RemoveMediaOpened(t);
            }
            if let Some(t) = self.failed_token.take() {
                let _ = self.media.RemoveMediaFailed(t);
            }
            let _ = self.media.Close();
        }
    }

    fn file_url(path: &Path) -> Result<Uri> {
        let absolute = std::path::absolute(path).map_err(|_| Message("Неверный путь к клипу"))?;
        let text = absolute.to_str().ok_or(Message("Неверное имя клипа"))?;
        let file = text.strip_prefix(r"\\?\").unwrap_or(text).replace('\\', "/");
        let escaped = file.replace('%', "%25").replace('#', "%23").replace(' ', "%20");
        let url = escaped
            .strip_prefix("UNC/")
            .or_else(|| escaped.strip_prefix("//"))
            .map_or_else(|| format!("file:///{escaped}"), |rest| format!("file://{rest}"));
        Ok(Uri::CreateUri(&HSTRING::from(url))?)
    }

    impl Player {
        /// Hold once around the UI loop. WinRT factories cached by windows-rs
        /// must remain valid across playback worker restarts. This neither
        /// retains a decoder nor forces the window thread into an explicit MTA.
        pub fn ui_runtime() -> Result<impl Drop> {
            // SAFETY: called outside DLL initialization. The returned guard
            // balances the increment on every exit from the frontend.
            Ok(MediaRuntime(unsafe { CoIncrementMTAUsage() }?))
        }

        /// Keep WinRT alive across clip changes on the playback thread.
        /// Drop the guard on this thread after releasing the last player.
        pub fn worker_runtime() -> Result<impl Drop> {
            Apartment::new()
        }

        pub fn open(path: &Path, at_secs: f64) -> Result<Self> {
            if !path.is_file() {
                return Err(Message("Файл клипа не найден"));
            }
            let apartment = Apartment::new()?;
            let item = MediaPlaybackItem::Create(&MediaSource::CreateFromUri(&file_url(path)?)?)?;
            let player = MediaPlayer::new()?;
            let session = player.PlaybackSession()?;
            let (wake_tx, wake) = bounded(1);
            let notify = Notify { flags: Arc::default(), wake: wake_tx };
            let mut active = Self {
                media: player,
                session,
                item,
                output: None,
                fullscreen: false,
                flags: Arc::clone(&notify.flags),
                wake,
                opened_token: None,
                failed_token: None,
                frame_token: None,
                ended_token: None,
                started: Instant::now(),
                restore_mute: None,
                pending_seek: (at_secs.is_finite() && at_secs > 0.).then_some(at_secs),
                ready: false,
                paused: false,
                ended: false,
                _apartment: apartment,
            };
            let p = &active.media;
            p.CommandManager()?.SetIsEnabled(false)?;
            p.SetAutoPlay(false)?;
            p.SetIsMuted(false)?;
            p.SetIsVideoFrameServerEnabled(true)?;
            active.frame_token = Some(p.VideoFrameAvailable(&notify.handler(FRAME))?);
            active.opened_token = Some(p.MediaOpened(&notify.handler(OPENED))?);
            active.ended_token = Some(p.MediaEnded(&notify.handler(ENDED))?);
            active.failed_token = Some(p.MediaFailed(&TypedEventHandler::<
                MediaPlayer,
                MediaPlayerFailedEventArgs,
            >::new(move |_, _| {
                notify.send(FAILED);
                Ok(())
            }))?);
            p.SetSource(&active.item)?;
            Ok(active)
        }

        pub fn pause(&mut self, paused: bool) -> Result<()> {
            if self.ready {
                if paused {
                    self.media.Pause()?;
                } else {
                    if self.ended {
                        self.seek(0.)?;
                    }
                    self.media.Play()?;
                }
            }
            if self.paused && !paused && self.output.is_none() && self.ready {
                self.started = Instant::now();
            }
            self.paused = paused;
            Ok(())
        }
        pub fn seek(&mut self, at_secs: f64) -> Result<()> {
            if !at_secs.is_finite() {
                return Err(Message("Неверная позиция видео"));
            }
            if !self.ready {
                self.pending_seek = Some(at_secs.max(0.));
                return Ok(());
            }
            let last = self.session.NaturalDuration()?.Duration.saturating_sub(1).max(0);
            let time = Duration::try_from_secs_f64(at_secs.max(0.))
                .map_err(|_| Message("Неверная позиция видео"))?;
            let ticks = i64::try_from(time.as_nanos() / 100).unwrap_or(last).min(last);
            self.session.SetPosition(TimeSpan { Duration: ticks })?;
            self.pending_seek = None;
            self.flags.fetch_and(!ENDED, Ordering::AcqRel);
            self.ended = false;
            Ok(())
        }
        pub fn volume(&mut self, value: f64) -> Result<()> {
            if !value.is_finite() {
                return Err(Message("Неверная громкость"));
            }
            Ok(self.media.SetVolume(value.clamp(0., 1.))?)
        }
        pub fn mute(&mut self, muted: bool) -> Result<()> {
            if let Some((wanted, _)) = &mut self.restore_mute {
                *wanted = muted;
                return Ok(());
            }
            Ok(self.media.SetIsMuted(muted)?)
        }
        pub fn track(&mut self, index: u32) -> Result<()> {
            let tracks = self.item.AudioTracks()?;
            let invalid = Message("Дорожка недоступна");
            if index >= tracks.Size()? {
                return Err(invalid);
            }
            Ok(tracks.SetSelectedIndex(i32::try_from(index).map_err(|_| invalid)?)?)
        }
        pub fn state(&self) -> Result<State> {
            let (duration, position, tracks, track) = if self.ready {
                let tracks = self.item.AudioTracks()?;
                (
                    seconds(self.session.NaturalDuration()?),
                    seconds(self.session.Position()?),
                    tracks.Size()?,
                    u32::try_from(tracks.SelectedIndex()?).unwrap_or_default(),
                )
            } else {
                (0., self.pending_seek.unwrap_or_default(), 0, 0)
            };
            Ok(State {
                duration,
                position: if self.ended { duration } else { position },
                tracks,
                track,
                volume: self.media.Volume()?,
                muted: self.restore_mute.map_or(self.media.IsMuted()?, |(value, _)| value),
                paused: self.paused,
                ended: self.ended,
            })
        }
        /// On failure the current picture size stays in use until the next switch.
        pub fn set_fullscreen(&mut self, fullscreen: bool) -> Result<()> {
            if self.fullscreen == fullscreen {
                return Ok(());
            }
            self.fullscreen = fullscreen;
            if let Some(current) = &self.output {
                let width = self.session.NaturalVideoWidth()?;
                let height = self.session.NaturalVideoHeight()?;
                if fit(width, height, fullscreen) != (current.width, current.height) {
                    self.output = Some(Output::new(width, height, fullscreen)?);
                    // A paused decoder won't emit another callback until playback resumes.
                    self.flags.fetch_or(FRAME, Ordering::Release);
                }
            }
            Ok(())
        }
        pub fn poll(&mut self, timeout: Duration) -> Result<Option<Frame>> {
            let _ = self.wake.recv_timeout(timeout);
            let events = self.flags.swap(0, Ordering::AcqRel);
            if events & FAILED != 0 {
                return Err(Message(
                    "Windows не смогла воспроизвести клип. Попробуйте внешний плеер.",
                ));
            }
            if events & OPENED != 0 {
                self.ready = true;
                // VOID always muxes the stereo mix first. Windows may choose a
                // later AAC stream based on its language or channel metadata.
                let tracks = self.item.AudioTracks()?;
                if tracks.Size()? > 0 && tracks.SelectedIndex()? != 0 {
                    if self.pending_seek.is_some() {
                        self.restore_mute = Some((self.media.IsMuted()?, Instant::now()));
                        self.media.SetIsMuted(true)?;
                    }
                    tracks.SetSelectedIndex(0)?;
                } else if let Some(t) = self.pending_seek.take() {
                    self.seek(t)?;
                }
                if !self.paused {
                    self.media.Play()?;
                }
            }
            if events & ENDED != 0 {
                self.ended = true;
                self.paused = true;
            }
            // Pausing, or seeking to the end, need not produce another video frame.
            if let Some((muted, since)) = self.restore_mute
                && self.pending_seek.is_none()
                && (self.paused || since.elapsed() >= Duration::from_millis(600))
            {
                self.media.SetIsMuted(muted)?;
                self.restore_mute = None;
            }
            if self.output.is_none()
                && !(self.ready && self.paused)
                && self.started.elapsed() > Duration::from_secs(8)
            {
                return Err(Message("Плеер не получил видеокадр за 8 секунд"));
            }
            // A frame coalesced with OPENED predates the track change above.
            // It must not release a pending seek for the new audio stream.
            if !self.ready
                || events & FRAME == 0
                || (events & OPENED != 0 && self.pending_seek.is_some())
            {
                return Ok(None);
            }
            // Switching the initial audio stream flushes any concurrent seek.
            // Wait for a frame from the new stream before applying the mark.
            if let Some(t) = self.pending_seek.take() {
                self.seek(t)?;
                return Ok(None);
            }
            if let Some((muted, _)) = self.restore_mute.take() {
                self.media.SetIsMuted(muted)?;
            }
            if self.output.is_none() {
                let width = self.session.NaturalVideoWidth()?;
                let height = self.session.NaturalVideoHeight()?;
                if width == 0 || height == 0 {
                    return Ok(None);
                }
                self.output = Some(Output::new(width, height, self.fullscreen)?);
            }
            self.output.as_ref().map(|output| output.read(&self.media)).transpose()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn fits_frame_without_enlarging_small_videos() {
            assert_eq!(fit(1920, 1080, false), (960, 540));
            assert_eq!(fit(640, 480, true), (640, 480));
            assert_eq!(fit(1080, 1920, false), (304, 540));
            assert_eq!(fit(3840, 2160, true), (1920, 1080));
            assert_eq!(fit(3840, 1080, false), (960, 270));
        }

        fn pump(player: &mut Player, millis: u64) -> Result<u32> {
            let deadline = Instant::now() + Duration::from_millis(millis);
            let mut count = 0;
            while Instant::now() < deadline {
                if let Some(frame) = player.poll(Duration::from_millis(20))? {
                    if count == 0 {
                        assert!(frame.width <= 960 && frame.height <= 540);
                        assert_eq!(
                            frame.bgra.len(),
                            frame.width as usize * frame.height as usize * 4
                        );
                        assert!(frame.bgra.iter().skip(3).step_by(4).all(|&a| a == 255));
                    }
                    count += 1;
                }
            }
            eprintln!("{count} frames, {:?}", player.state()?);
            Ok(count)
        }

        #[test]
        #[ignore = "requires Windows MediaPlayer, D3D11 and VOID_TEST_MEDIA with two audio tracks"]
        fn muted_seek_pause_switch_and_replay() -> Result<()> {
            let path = std::env::var_os("VOID_TEST_MEDIA").ok_or(Message("Нет VOID_TEST_MEDIA"))?;
            let mut p = Player::open(Path::new(&path), 1.)?;
            p.mute(true)?;
            p.volume(0.35)?;
            assert!(pump(&mut p, 1300)? > 0);
            let s = p.state()?;
            assert!(s.position >= 1. && s.muted && s.tracks >= 2 && (s.volume - 0.35).abs() < 0.01);
            p.pause(true)?;
            p.seek(3.)?;
            assert!(pump(&mut p, 500)? > 0);
            let s = p.state()?;
            assert!(s.paused && (s.position - 3.).abs() < 0.3);
            p.track(1)?;
            assert!(p.track(u32::MAX).is_err());
            p.seek(s.duration - 0.45)?;
            p.pause(false)?;
            pump(&mut p, 1200)?;
            let s = p.state()?;
            assert!(s.paused && s.ended && s.track == 1);
            p.pause(false)?;
            assert!(pump(&mut p, 600)? > 0);
            let s = p.state()?;
            assert!(!s.paused && !s.ended && s.position < 1.5);
            Ok(())
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
pub struct Player;

#[cfg(not(windows))]
impl Player {
    pub fn open(_: &Path, _: f64) -> Result<Self> {
        Self::unsupported()
    }
    pub fn set_fullscreen(&mut self, _: bool) -> Result<()> {
        Self::unsupported()
    }
    pub fn poll(&mut self, _: Duration) -> Result<Option<Frame>> {
        Self::unsupported()
    }
    pub fn state(&self) -> Result<State> {
        Self::unsupported()
    }
    pub fn pause(&mut self, _: bool) -> Result<()> {
        Self::unsupported()
    }
    pub fn seek(&mut self, _: f64) -> Result<()> {
        Self::unsupported()
    }
    pub fn volume(&mut self, _: f64) -> Result<()> {
        Self::unsupported()
    }
    pub fn mute(&mut self, _: bool) -> Result<()> {
        Self::unsupported()
    }
    pub fn track(&mut self, _: u32) -> Result<()> {
        Self::unsupported()
    }
    fn unsupported<T>() -> Result<T> {
        Err(PlaybackError::Message("Плеер доступен только на Windows"))
    }
}

#[cfg(test)]
mod frame_tests {
    use super::{Frame, opaque};

    #[test]
    fn rows_keep_their_colour_and_become_opaque() {
        let mut line = [0; 8];
        opaque(&mut line, &[1, 2, 3, 0, 4, 5, 6, 128]);
        assert_eq!(line, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn shown_frames_return_their_buffer_only_to_a_live_output() {
        let (recycle, spare) = crossbeam_channel::bounded(2);
        let frame =
            |byte| Frame { width: 1, height: 1, bgra: vec![byte; 4], recycle: recycle.clone() };
        let late = frame(9);
        for byte in 0..3 {
            drop(frame(byte));
        }
        assert_eq!(spare.try_iter().collect::<Vec<_>>(), [vec![0; 4], vec![1; 4]]);
        drop(spare);
        drop(late);
    }
}
