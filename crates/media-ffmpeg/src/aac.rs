// Module: void-media::aac
// Purpose: Safe RAII wrappers for libswresample PCM conversion and AAC-LC audio encoding to 48 kHz stereo packets.
// Key items: InputSampleFormat, EncodedAudioPacket, SwrResampler, AacEncoder.
// Notes: Normalizes S16/S32/Packed24/F32 WASAPI buffers into planar/interleaved 48 kHz stereo float and tracks encoder frame timestamps and padding across flush/close.

use std::{
    ptr::{self, NonNull},
    slice,
};

use void_core::{AUDIO_BLOCK_FRAMES, AUDIO_SAMPLE_RATE, StereoFrame, TrackId};

use crate::{
    error::{MediaError, ff_check},
    rescale, sys,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSampleFormat {
    S16,
    S32,
    Packed24,
    F32,
}

impl InputSampleFormat {
    const fn bytes(self) -> usize {
        match self {
            Self::S16 => 2,
            Self::Packed24 => 3,
            Self::S32 | Self::F32 => 4,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EncodedAudioPacket<'a> {
    pub track: TrackId,
    pub pts_us: i64,
    pub duration_us: i64,
    pub data: &'a [u8],
}

#[derive(Debug)]
pub struct SwrResampler {
    swr: Option<NonNull<sys::SwrContext>>,
    input_rate: i32,
    channels: usize,
    frame_bytes: usize,
    packed24: bool,
    unpacked: Vec<i32>,
    converted: Vec<StereoFrame>,
}

/// FFmpeg reads the declared number of frames without knowing the buffer size.
fn holds(raw: &[u8], frames: usize, frame_bytes: usize) -> bool {
    frames.checked_mul(frame_bytes).is_some_and(|bytes| bytes <= raw.len())
}

impl SwrResampler {
    pub fn new(
        format: InputSampleFormat,
        sample_rate: i32,
        channels: usize,
        channel_mask: u64,
        capacity_frames: usize,
    ) -> Result<Self, MediaError> {
        let rate_i64 = i64::from(sample_rate);
        if !(8_000..=768_000).contains(&sample_rate)
            || !(1..=32).contains(&channels)
            || capacity_frames > usize::try_from(rate_i64.saturating_mul(2)).unwrap_or(0)
        {
            return Err(MediaError::InvalidConfig("Неподдерживаемые параметры устройства звука"));
        }

        let av_fmt = match format {
            InputSampleFormat::S16 => sys::AV_SAMPLE_FMT_S16,
            InputSampleFormat::S32 | InputSampleFormat::Packed24 => sys::AV_SAMPLE_FMT_S32,
            InputSampleFormat::F32 => sys::AV_SAMPLE_FMT_FLT,
        };
        let channels_i32 =
            i32::try_from(channels).map_err(|_| MediaError::InvalidConfig("Число каналов"))?;
        let mut in_layout = sys::AVChannelLayout::default();
        if channel_mask != 0 {
            // SAFETY: initializes `in_layout` from a valid WASAPI channel mask.
            let mask_rc =
                unsafe { sys::av_channel_layout_from_mask(&raw mut in_layout, channel_mask) };
            ff_check(mask_rc, "Каналы устройства")?;
        }
        if in_layout.nb_channels != channels_i32 {
            // SAFETY: uninitializes `in_layout` before replacing with default layout.
            unsafe { sys::av_channel_layout_uninit(&raw mut in_layout) };
            // SAFETY: fills `in_layout` with the default layout for `channels_i32`.
            unsafe { sys::av_channel_layout_default(&raw mut in_layout, channels_i32) };
        }
        let mut stereo = sys::AVChannelLayout::default();
        // SAFETY: fills `stereo` with default 2-channel layout.
        unsafe { sys::av_channel_layout_default(&raw mut stereo, 2) };

        let mut swr_ptr: *mut sys::SwrContext = ptr::null_mut();
        let out_rate = i32::try_from(AUDIO_SAMPLE_RATE).unwrap_or(48_000);
        // SAFETY: allocates and configures a new `SwrContext`.
        let rc = unsafe {
            sys::swr_alloc_set_opts2(
                &raw mut swr_ptr,
                &raw const stereo,
                sys::AV_SAMPLE_FMT_FLT,
                out_rate,
                &raw const in_layout,
                av_fmt,
                sample_rate,
                0,
                ptr::null_mut(),
            )
        };
        // SAFETY: `in_layout` is no longer needed after `swr_alloc_set_opts2`.
        unsafe { sys::av_channel_layout_uninit(&raw mut in_layout) };
        // SAFETY: `stereo` is no longer needed after `swr_alloc_set_opts2`.
        unsafe { sys::av_channel_layout_uninit(&raw mut stereo) };
        ff_check(rc, "Преобразование аудиоформата")?;

        let swr = NonNull::new(swr_ptr).ok_or(MediaError::AllocationFailed("SwrContext"))?;
        let mut resampler = Self {
            swr: Some(swr),
            input_rate: sample_rate,
            channels,
            frame_bytes: channels * format.bytes(),
            packed24: matches!(format, InputSampleFormat::Packed24),
            unpacked: if matches!(format, InputSampleFormat::Packed24) {
                vec![0_i32; capacity_frames.saturating_mul(channels)]
            } else {
                Vec::new()
            },
            converted: {
                let cap_i64 = i64::try_from(capacity_frames).unwrap_or(0);
                let out_cap = usize::try_from(rescale(cap_i64, i64::from(out_rate), rate_i64))
                    .unwrap_or(0)
                    .saturating_add(512);
                vec![[0.0_f32; 2]; out_cap]
            },
        };

        if channels == 1 {
            let dual_mono = [1.0_f64, 1.0_f64];
            // SAFETY: sets 1->2 dual-mono downmix matrix on the uninitialized `SwrContext`.
            let mat_rc = unsafe { sys::swr_set_matrix(swr.as_ptr(), dual_mono.as_ptr(), 1) };
            ff_check(mat_rc, "Моно в стерео")?;
        }
        // SAFETY: initializes `SwrContext`.
        ff_check(unsafe { sys::swr_init(swr.as_ptr()) }, "Запуск преобразования аудио")?;
        resampler.unpacked.shrink_to_fit();
        Ok(resampler)
    }

    #[must_use]
    pub const fn input_rate(&self) -> i32 {
        self.input_rate
    }

    #[must_use]
    pub fn delay_samples(&self, base_rate: i64) -> i64 {
        let Some(swr) = self.swr else {
            return 0;
        };
        // SAFETY: `swr` is live and uniquely owned.
        unsafe { sys::swr_get_delay(swr.as_ptr(), base_rate) }
    }

    pub fn reset(&mut self) -> Result<(), MediaError> {
        let Some(swr) = self.swr else {
            return Ok(());
        };
        // SAFETY: clears internal filter state after a capture discontinuity.
        unsafe { sys::swr_close(swr.as_ptr()) };
        // SAFETY: re-initializes with the same options.
        ff_check(unsafe { sys::swr_init(swr.as_ptr()) }, "Восстановление аудио")
    }

    pub fn set_compensation(&mut self, delta: i32, distance: i32) -> Result<(), MediaError> {
        let Some(swr) = self.swr else {
            return Ok(());
        };
        // SAFETY: `swr` is live and initialized.
        ff_check(
            unsafe { sys::swr_set_compensation(swr.as_ptr(), delta, distance) },
            "Коррекция дрейфа аудио",
        )
    }

    pub fn convert(&mut self, raw: &[u8], frames: usize) -> Result<&[StereoFrame], MediaError> {
        let Some(swr) = self.swr else {
            return Ok(&[]);
        };
        if !holds(raw, frames, self.frame_bytes) {
            return Err(MediaError::InvalidConfig("Аудиоблок короче заявленной длины"));
        }
        let input_ptr: *const u8 = if self.packed24 {
            let count = frames.saturating_mul(self.channels);
            if self.unpacked.len() < count {
                self.unpacked.resize(count, 0);
            }
            let (chunks, _) = raw.as_chunks::<3>();
            for (dst, &[b0, b1, b2]) in self.unpacked.iter_mut().take(count).zip(chunks) {
                let packed = (u32::from(b0) << 8) | (u32::from(b1) << 16) | (u32::from(b2) << 24);
                *dst = i32::from_ne_bytes(packed.to_ne_bytes());
            }
            self.unpacked.as_ptr().cast::<u8>()
        } else {
            raw.as_ptr()
        };

        let out_ptr = self.converted.as_mut_ptr().cast::<u8>();
        let out_count = i32::try_from(self.converted.len()).unwrap_or(0);
        let in_count = i32::try_from(frames).unwrap_or(0);
        let out_planes = [out_ptr];
        let in_planes = [input_ptr];
        // SAFETY: input/output plane buffers remain live for `in_count`/`out_count` frames.
        let produced = unsafe {
            sys::swr_convert(
                swr.as_ptr(),
                out_planes.as_ptr(),
                out_count,
                in_planes.as_ptr(),
                in_count,
            )
        };
        ff_check(produced, "Ошибка пересчёта частоты звука")?;
        let n = usize::try_from(produced).unwrap_or(0).min(self.converted.len());
        Ok(self.converted.get(..n).unwrap_or(&[]))
    }
}

impl Drop for SwrResampler {
    fn drop(&mut self) {
        if let Some(swr) = self.swr.take() {
            let mut raw = swr.as_ptr();
            // SAFETY: `swr` is uniquely owned and freed exactly once.
            unsafe { sys::swr_free(&raw mut raw) };
        }
    }
}

#[derive(Debug)]
pub struct AacEncoder {
    track: TrackId,
    encoder: Option<NonNull<sys::AVCodecContext>>,
    frame: Option<NonNull<sys::AVFrame>>,
    packet: Option<NonNull<sys::AVPacket>>,
}

impl AacEncoder {
    pub fn new(track: TrackId, kbps: i32) -> Result<Self, MediaError> {
        // SAFETY: static NUL-terminated codec name.
        let codec = unsafe { sys::avcodec_find_encoder_by_name(c"aac".as_ptr()) };
        if codec.is_null() {
            return Err(MediaError::InvalidConfig("В FFmpeg нет кодировщика AAC"));
        }
        // SAFETY: `codec` is non-null.
        let enc_raw = unsafe { sys::avcodec_alloc_context3(codec) };
        let enc = NonNull::new(enc_raw).ok_or(MediaError::AllocationFailed("AVCodecContext"))?;
        // SAFETY: allocates an owned `AVFrame`.
        let frame_raw = unsafe { sys::av_frame_alloc() };
        let frame = NonNull::new(frame_raw).ok_or_else(|| {
            let mut e = enc.as_ptr();
            // SAFETY: free previously allocated encoder on error path.
            unsafe { sys::avcodec_free_context(&raw mut e) };
            MediaError::AllocationFailed("AVFrame")
        })?;
        // SAFETY: allocates an owned `AVPacket`.
        let pkt_raw = unsafe { sys::av_packet_alloc() };
        let Some(packet) = NonNull::new(pkt_raw) else {
            let mut f = frame.as_ptr();
            // SAFETY: clean up `frame` on error path.
            unsafe { sys::av_frame_free(&raw mut f) };
            let mut e = enc.as_ptr();
            // SAFETY: clean up `enc` on error path.
            unsafe { sys::avcodec_free_context(&raw mut e) };
            return Err(MediaError::AllocationFailed("AVPacket"));
        };

        let (mut enc, mut frame) = (enc, frame);
        let this = Self { track, encoder: Some(enc), frame: Some(frame), packet: Some(packet) };
        let hz = i32::try_from(AUDIO_SAMPLE_RATE).unwrap_or(48_000);
        let block = i32::try_from(AUDIO_BLOCK_FRAMES).unwrap_or(1024);

        {
            // SAFETY: `enc` is uniquely owned before `avcodec_open2`.
            let ctx = unsafe { enc.as_mut() };
            ctx.profile = sys::AV_PROFILE_AAC_LOW;
            ctx.sample_rate = hz;
            ctx.sample_fmt = sys::AV_SAMPLE_FMT_FLTP;
            ctx.bit_rate = i64::from(kbps.clamp(32, 512)) * 1000;
            ctx.time_base = sys::AVRational { num: 1, den: hz };
            ctx.flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER;
            // SAFETY: sets default stereo layout on `ctx.ch_layout`.
            unsafe { sys::av_channel_layout_default(&raw mut ctx.ch_layout, 2) };
        }

        // SAFETY: opens the AAC-LC encoder.
        let open_rc = unsafe { sys::avcodec_open2(enc.as_ptr(), codec, ptr::null_mut()) };
        ff_check(open_rc, "Запуск кодировщика AAC")?;
        let (frame_size, extra_len) = {
            // SAFETY: `enc` is initialized after `avcodec_open2`.
            let ctx = unsafe { enc.as_ref() };
            (ctx.frame_size, ctx.extradata_size)
        };
        if frame_size != block || extra_len <= 0 {
            return Err(MediaError::InvalidConfig("Неверная конфигурация AAC-LC"));
        }

        {
            // SAFETY: `frame` is uniquely owned and `enc` is initialized.
            let frame_ref = unsafe { frame.as_mut() };
            frame_ref.format = sys::AV_SAMPLE_FMT_FLTP;
            frame_ref.sample_rate = hz;
            frame_ref.nb_samples = block;
            // SAFETY: `enc` is initialized and not mutated while copying its channel layout.
            let src_layout = unsafe { &raw const (*enc.as_ptr()).ch_layout };
            // SAFETY: copies stereo channel layout into `frame_ref.ch_layout`.
            let copy_rc =
                unsafe { sys::av_channel_layout_copy(&raw mut frame_ref.ch_layout, src_layout) };
            ff_check(copy_rc, "Каналы AAC")?;
        }
        // SAFETY: allocate sample buffers for `frame`.
        ff_check(unsafe { sys::av_frame_get_buffer(frame.as_ptr(), 0) }, "Выделение аудиобуфера")?;
        Ok(this)
    }

    #[must_use]
    pub const fn track(&self) -> TrackId {
        self.track
    }

    #[must_use]
    pub fn extradata(&self) -> &[u8] {
        let Some(enc) = self.encoder else {
            return &[];
        };
        // SAFETY: encoder is open and initialized.
        let ctx = unsafe { enc.as_ref() };
        let (ptr, size) = (ctx.extradata, ctx.extradata_size);
        if ptr.is_null() || size <= 0 {
            return &[];
        }
        let Ok(len) = usize::try_from(size) else {
            return &[];
        };
        // SAFETY: FFmpeg guarantees `extradata` is valid for `extradata_size` bytes.
        unsafe { slice::from_raw_parts(ptr, len) }
    }

    pub fn write_samples(
        &mut self,
        pts_samples: i64,
        samples: &[StereoFrame],
        on_packet: &mut impl FnMut(EncodedAudioPacket<'_>),
    ) -> Result<(), MediaError> {
        let (Some(enc), Some(mut frame)) = (self.encoder, self.frame) else {
            return Ok(());
        };
        let count = samples.len().min(AUDIO_BLOCK_FRAMES);
        let count_i32 = i32::try_from(count).unwrap_or(0);
        // SAFETY: ensures `frame` buffers are writable before copying PCM samples.
        ff_check(unsafe { sys::av_frame_make_writable(frame.as_ptr()) }, "Подготовка кадров AAC")?;
        {
            // SAFETY: `frame` is uniquely owned and writable after `av_frame_make_writable`.
            let frame_ref = unsafe { frame.as_mut() };
            frame_ref.pts = pts_samples;
            frame_ref.nb_samples = count_i32;
            for ch in 0..2_usize {
                #[allow(clippy::cast_ptr_alignment)]
                let plane =
                    frame_ref.data.get(ch).copied().unwrap_or(ptr::null_mut()).cast::<f32>();
                if plane.is_null() {
                    return Err(MediaError::AllocationFailed("AAC plane"));
                }
                // SAFETY: `plane` holds at least `AUDIO_BLOCK_FRAMES` f32 samples.
                let dst = unsafe { slice::from_raw_parts_mut(plane, count) };
                for (out, sample) in dst.iter_mut().zip(samples.iter().take(count)) {
                    *out = sample.get(ch).copied().unwrap_or(0.0);
                }
            }
        }
        self.submit_raw(enc, frame.as_ptr(), on_packet)
    }

    pub fn flush(
        &mut self,
        on_packet: &mut impl FnMut(EncodedAudioPacket<'_>),
    ) -> Result<(), MediaError> {
        let Some(enc) = self.encoder else {
            return Ok(());
        };
        self.submit_raw(enc, ptr::null(), on_packet)
    }

    fn submit_raw(
        &self,
        enc: NonNull<sys::AVCodecContext>,
        input: *const sys::AVFrame,
        on_packet: &mut impl FnMut(EncodedAudioPacket<'_>),
    ) -> Result<(), MediaError> {
        let Some(packet) = self.packet else {
            return Ok(());
        };
        // SAFETY: submits planar float PCM frame (or null for drain) to AAC encoder.
        ff_check(unsafe { sys::avcodec_send_frame(enc.as_ptr(), input) }, "Кодирование AAC")?;
        let hz = i64::try_from(AUDIO_SAMPLE_RATE).unwrap_or(48_000);
        loop {
            // SAFETY: receives next encoded AAC packet.
            let rc = unsafe { sys::avcodec_receive_packet(enc.as_ptr(), packet.as_ptr()) };
            if rc == sys::VR_AVERROR_EAGAIN || rc == sys::VR_AVERROR_EOF {
                return Ok(());
            }
            ff_check(rc, "Получение пакета AAC")?;
            let (pts, duration, data_ptr, size) = {
                // SAFETY: packet fields are initialized after `avcodec_receive_packet` succeeds.
                let pkt = unsafe { packet.as_ref() };
                (pkt.pts, pkt.duration, pkt.data, pkt.size)
            };
            let start = rescale(pts, 1_000_000, hz);
            let end = rescale(pts.saturating_add(duration), 1_000_000, hz);
            let len = usize::try_from(size).unwrap_or(0);
            let data = if data_ptr.is_null() || len == 0 {
                &[]
            } else {
                // SAFETY: `data_ptr` is readable for `size` bytes until `av_packet_unref`.
                unsafe { slice::from_raw_parts(data_ptr, len) }
            };
            on_packet(EncodedAudioPacket {
                track: self.track,
                pts_us: start,
                duration_us: end.saturating_sub(start).max(1),
                data,
            });
            // SAFETY: releases packet buffer after callback returns.
            unsafe { sys::av_packet_unref(packet.as_ptr()) };
        }
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        if let Some(pkt) = self.packet.take() {
            let mut raw = pkt.as_ptr();
            // SAFETY: uniquely owned `AVPacket`.
            unsafe { sys::av_packet_free(&raw mut raw) };
        }
        if let Some(frame) = self.frame.take() {
            let mut raw = frame.as_ptr();
            // SAFETY: uniquely owned `AVFrame`.
            unsafe { sys::av_frame_free(&raw mut raw) };
        }
        if let Some(enc) = self.encoder.take() {
            let mut raw = enc.as_ptr();
            // SAFETY: uniquely owned `AVCodecContext`.
            unsafe { sys::avcodec_free_context(&raw mut raw) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_never_reads_past_a_short_block() {
        for (format, stereo) in [
            (InputSampleFormat::S16, 4),
            (InputSampleFormat::Packed24, 6),
            (InputSampleFormat::S32, 8),
            (InputSampleFormat::F32, 8),
        ] {
            let frame = 2 * format.bytes();
            assert_eq!(frame, stereo);
            let raw = vec![0; 480 * frame];
            assert!(holds(&raw, 480, frame));
            assert!(!holds(&raw, 481, frame));
            assert!(!holds(&raw, usize::MAX, frame));
        }
        assert!(holds(&[], 0, 8));
        assert!(!holds(&[], 1, 8));
    }
}
