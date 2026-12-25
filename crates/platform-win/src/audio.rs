// Module: void-platform-win::audio
// Purpose: WASAPI process loopback, system loopback, and microphone capture with alignment, mixing, lookahead limiting, and AAC-LC encoding.
// Key items: run_audio, mics.
// Notes: Uses #[implement] COM activation handler with shared Arc<Mutex<ActivationState>>, reads packed WAVEFORMATEXTENSIBLE fields unaligned, resamples via SwrResampler, and emits mixed or separate AAC tracks.

use void_core::{MicDevice, Settings, Source};

use crate::{capture::WorkerSink, error::PlatformError};

#[cfg(any(windows, test))]
mod voice;

#[cfg(windows)]
mod imp {
    mod preview;
    use super::voice::Voice;
    pub use preview::MicCheck;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::{
        collections::HashMap,
        ffi::c_void,
        mem::ManuallyDrop,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle as EventHandle},
        ptr, slice,
        sync::{Arc, Mutex, OnceLock},
    };

    use void_core::{
        AUDIO_BLOCK_FRAMES, AUDIO_SAMPLE_RATE, CaptureEvent, MicDevice, PcmAlignmentWindow,
        Settings, Source, StereoLookaheadLimiter, Track, TrackId,
    };
    use void_media::{AacEncoder, InputSampleFormat, SwrResampler, rescale};
    use windows::{
        Win32::{
            Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
            Foundation::{
                CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
            },
            Media::{
                Audio::{
                    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
                    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
                    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
                    DEVICE_STATE_ACTIVE, IActivateAudioInterfaceCompletionHandler,
                    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, IMMEndpoint,
                    MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM, WAVEFORMATEX,
                    WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
                },
                KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
                Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
            },
            System::{
                Com::{
                    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                    CoTaskMemFree, CoUninitialize, STGM_READ,
                    StructuredStorage::{
                        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                    },
                },
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
                Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
                Threading::{CreateEventW, WaitForMultipleObjects, WaitForSingleObject},
                Variant::VT_BLOB,
            },
        },
        core::{HRESULT, Interface, PCWSTR},
    };

    use crate::{capture::WorkerSink, error::PlatformError};

    const HZ_I64: i64 = 48_000;
    const HOLDBACK: i64 = HZ_I64 / 10;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn clock_samples() -> i64 {
        static FREQ: OnceLock<i64> = OnceLock::new();
        let freq = *FREQ.get_or_init(|| {
            let mut f = 1_i64;
            // SAFETY: reads constant monotonic QPC frequency.
            let _ = unsafe { QueryPerformanceFrequency(&raw mut f) };
            f.max(1)
        });
        let mut count = 0_i64;
        // SAFETY: reads monotonic QPC counter.
        let _ = unsafe { QueryPerformanceCounter(&raw mut count) };
        rescale(count, HZ_I64, freq)
    }

    struct ComApartment {
        should_uninit: bool,
    }

    impl ComApartment {
        fn init() -> Result<Self, PlatformError> {
            // SAFETY: initializes COM MTA on this audio worker thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_ok() {
                return Ok(Self { should_uninit: true });
            }
            if hr == RPC_E_CHANGED_MODE {
                return Ok(Self { should_uninit: false });
            }
            Err(PlatformError::msg(format!(
                "Для звука нужен отдельный поток MTA (HRESULT 0x{:08X})",
                hr.0
            )))
        }
    }

    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: balances `CoInitializeEx` on the same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: uniquely owned OS handle.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct CoMemWaveFormat(*mut WAVEFORMATEX);

    impl Drop for CoMemWaveFormat {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: frees buffer allocated by `IAudioClient::GetMixFormat`.
                unsafe { CoTaskMemFree(Some(self.0.cast::<c_void>())) };
            }
        }
    }

    struct SendAudioClient(IAudioClient);
    // SAFETY: Both the WASAPI completion callback and audio capture thread run in the process MTA.
    #[allow(clippy::non_send_fields_in_send_ty)]
    unsafe impl Send for SendAudioClient {}

    struct SendEventHandle(EventHandle);
    impl SendEventHandle {
        fn raw(&self) -> HANDLE {
            HANDLE(self.0.as_raw_handle())
        }
    }

    struct ActivationState {
        status: HRESULT,
        client: Option<SendAudioClient>,
    }

    #[allow(clippy::inline_always, clippy::ref_as_ptr)]
    mod activation {
        use std::sync::{Arc, Mutex};

        use windows::{
            Win32::{
                Media::Audio::{
                    IActivateAudioInterfaceAsyncOperation,
                    IActivateAudioInterfaceCompletionHandler,
                    IActivateAudioInterfaceCompletionHandler_Impl, IAudioClient,
                },
                System::Threading::SetEvent,
            },
            core::{HRESULT, Interface, Ref, Result as WinResult, implement},
        };

        use super::{ActivationState, SendAudioClient, SendEventHandle};

        #[implement(IActivateAudioInterfaceCompletionHandler)]
        pub(super) struct ActivationHandler {
            pub(super) done: Arc<SendEventHandle>,
            pub(super) state: Arc<Mutex<ActivationState>>,
        }

        impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
            fn ActivateCompleted(
                &self,
                op: Ref<IActivateAudioInterfaceAsyncOperation>,
            ) -> WinResult<()> {
                let mut result = HRESULT(-1);
                let mut unknown = None;
                let status = op.as_ref().map_or(HRESULT(-1), |operation| {
                    // SAFETY: reads async WASAPI activation result inside OS completion callback.
                    let call =
                        unsafe { operation.GetActivateResult(&raw mut result, &raw mut unknown) };
                    if call.is_ok() {
                        if result.is_ok() {
                            unknown.and_then(|u| u.cast::<IAudioClient>().ok()).map_or(
                                HRESULT(-1),
                                |client| {
                                    if let Ok(mut guard) = self.state.lock() {
                                        guard.client = Some(SendAudioClient(client));
                                    }
                                    HRESULT(0)
                                },
                            )
                        } else {
                            result
                        }
                    } else {
                        call.err().map_or(HRESULT(-1), |e| e.code())
                    }
                });
                if let Ok(mut guard) = self.state.lock() {
                    guard.status = status;
                }
                // SAFETY: signals completion event held alive until caller exits or drops handler.
                let _ = unsafe { SetEvent(self.done.raw()) };
                Ok(())
            }
        }
    }
    use activation::ActivationHandler;

    fn enumerator() -> Result<IMMDeviceEnumerator, PlatformError> {
        // SAFETY: creates the standard Core Audio device enumerator.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
            PlatformError::Win32 {
                action: "Не удалось получить устройства звука",
                detail: e.to_string(),
            }
        })
    }

    fn process_client(pid: u32, sink: &WorkerSink) -> Result<IAudioClient, PlatformError> {
        // SAFETY: creates manual-reset completion event for async WASAPI loopback activation.
        let done_handle = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| PlatformError::Win32 { action: "CreateEventW", detail: e.to_string() })?;
        // SAFETY: CreateEventW returned a fresh, owned kernel handle. The last
        // Arc releases it, including when completion arrives after a timeout.
        let event = unsafe { EventHandle::from_raw_handle(done_handle.0) };
        let owned_done = Arc::new(SendEventHandle(event));
        let state = Arc::new(Mutex::new(ActivationState { status: HRESULT(-1), client: None }));
        let handler_obj =
            ActivationHandler { done: Arc::clone(&owned_done), state: Arc::clone(&state) };
        let handler: IActivateAudioInterfaceCompletionHandler = handler_obj.into();

        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // This VT_BLOB borrows stack data. windows-rs normally calls PropVariantClear
        // on drop, which would try to CoTaskMemFree the borrowed activation parameters.
        let blob = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: windows::Win32::System::Com::BLOB {
                            cbSize: u32::try_from(size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>())
                                .unwrap_or(0),
                            pBlobData: (&raw mut params).cast::<u8>(),
                        },
                    },
                }),
            },
        });
        // SAFETY: activates process loopback audio client asynchronously; `blob` stays alive until return.
        let _op = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&raw const *blob),
                &handler,
            )
        }
        .map_err(|e| PlatformError::Win32 {
            action: "Захват звука процесса недоступен",
            detail: e.to_string(),
        })?;

        let deadline = clock_samples().saturating_add(5 * HZ_I64);
        loop {
            if sink.is_stopped() {
                return Err(PlatformError::msg("cancelled"));
            }
            // SAFETY: waits up to 50ms for async WASAPI completion.
            let wait = unsafe { WaitForSingleObject(owned_done.raw(), 50) };
            if wait == WAIT_OBJECT_0 {
                break;
            }
            if wait != WAIT_TIMEOUT || clock_samples() >= deadline {
                return Err(PlatformError::msg("WASAPI не ответил при включении звука процесса"));
            }
        }
        let mut guard =
            state.lock().map_err(|_| PlatformError::msg("Блокировка WASAPI повреждена"))?;
        if guard.status.is_err() {
            return Err(PlatformError::msg(format!(
                "Не удалось получить звук процесса (HRESULT 0x{:08X})",
                guard.status.0
            )));
        }
        guard
            .client
            .take()
            .map(|c| c.0)
            .ok_or_else(|| PlatformError::msg("WASAPI не вернул аудиоклиент"))
    }

    fn check_chat_overlap(game_pid: u32, chat_pid: u32) -> Result<(), PlatformError> {
        if chat_pid == 0 {
            return Ok(());
        }
        if game_pid == 0 {
            return Err(PlatformError::msg(
                "В общий звук Windows уже входит чат. Выберите звук игры.",
            ));
        }
        // SAFETY: captures snapshot of active processes.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
            .map_err(|_| PlatformError::msg("Не удалось сверить процессы игры и чата"))?;
        let owned = OwnedHandle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
            ..Default::default()
        };
        let mut parents = HashMap::new();
        // SAFETY: retrieves first process entry.
        if unsafe { Process32FirstW(owned.0, &raw mut entry) }.is_err() {
            return Err(PlatformError::msg("Не удалось сверить процессы игры и чата"));
        }
        loop {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            // SAFETY: advances snapshot iteration.
            if unsafe { Process32NextW(owned.0, &raw mut entry) }.is_err() {
                break;
            }
        }
        if !parents.contains_key(&game_pid) || !parents.contains_key(&chat_pid) {
            return Err(PlatformError::msg(
                "Окно игры или чат уже закрыты. Выберите процессы заново.",
            ));
        }
        let includes = |root: u32, mut node: u32| -> bool {
            for _ in 0..=parents.len() {
                if node == 0 {
                    return false;
                }
                if node == root {
                    return true;
                }
                let Some(&parent) = parents.get(&node) else {
                    return false;
                };
                node = parent;
            }
            false
        };
        if includes(game_pid, chat_pid) || includes(chat_pid, game_pid) {
            return Err(PlatformError::msg(
                "У игры и чата пересекаются процессы. Во избежание эха отключите отдельный чат.",
            ));
        }
        Ok(())
    }

    fn parse_wave_format(
        fmt: &WAVEFORMATEX,
        capacity: u32,
    ) -> Result<(InputSampleFormat, i32, usize, u64), PlatformError> {
        let rate = i32::try_from(fmt.nSamplesPerSec).unwrap_or(0);
        let channels = usize::from(fmt.nChannels);
        if fmt.nBlockAlign != fmt.nChannels.saturating_mul(fmt.wBitsPerSample / 8)
            || capacity > fmt.nSamplesPerSec.saturating_mul(2)
        {
            return Err(PlatformError::msg("Неподдерживаемые параметры устройства звука"));
        }
        let mut tag = u32::from(fmt.wFormatTag);
        let mut mask = 0_u64;
        if tag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
            #[allow(clippy::cast_ptr_alignment)]
            let ext_ptr = ptr::from_ref(fmt).cast::<WAVEFORMATEXTENSIBLE>();
            // SAFETY: `cbSize >= 22` guarantees `WAVEFORMATEX` is the prefix of `WAVEFORMATEXTENSIBLE`.
            let mask_ptr = unsafe { &raw const (*ext_ptr).dwChannelMask };
            // SAFETY: unaligned read of packed `dwChannelMask` field.
            let channel_mask = unsafe { mask_ptr.read_unaligned() };
            // SAFETY: `cbSize >= 22` guarantees `WAVEFORMATEX` is the prefix of `WAVEFORMATEXTENSIBLE`.
            let sub_ptr = unsafe { &raw const (*ext_ptr).SubFormat };
            // SAFETY: unaligned read of packed `SubFormat` field.
            let sub_format = unsafe { sub_ptr.read_unaligned() };
            mask = u64::from(channel_mask);
            if sub_format == KSDATAFORMAT_SUBTYPE_PCM {
                tag = WAVE_FORMAT_PCM;
            } else if sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                tag = WAVE_FORMAT_IEEE_FLOAT;
            }
        }
        let sample_fmt = if tag == WAVE_FORMAT_IEEE_FLOAT && fmt.wBitsPerSample == 32 {
            InputSampleFormat::F32
        } else if tag == WAVE_FORMAT_PCM {
            match fmt.wBitsPerSample {
                16 => InputSampleFormat::S16,
                24 => InputSampleFormat::Packed24,
                32 => InputSampleFormat::S32,
                _ => return Err(PlatformError::msg("Неизвестный формат звука WASAPI")),
            }
        } else {
            return Err(PlatformError::msg("Неизвестный формат звука WASAPI"));
        };
        Ok((sample_fmt, rate, channels, mask))
    }

    struct AudioSource {
        // Release the WASAPI services before closing the event registered with the client.
        capture: IAudioCaptureClient,
        client: IAudioClient,
        ready: OwnedHandle,
        optional: bool,
        window: PcmAlignmentWindow,
        resampler: SwrResampler,
        scratch: Vec<u8>,
        capacity: u32,
        stride: usize,
        next_tick: i64,
        adjust_at: i64,
        gain: f32,
        peak: f32,
        voice: Option<Box<Voice>>,
        overload_until: i64,
        running: bool,
        index: usize,
    }

    impl Drop for AudioSource {
        fn drop(&mut self) {
            if self.running {
                // SAFETY: stops started WASAPI client on worker shutdown.
                let _ = unsafe { self.client.Stop() };
            }
        }
    }

    impl AudioSource {
        #[allow(clippy::too_many_lines)]
        fn init(
            sink: &WorkerSink,
            index: usize,
            pid: u32,
            mic_id: &str,
            volume: i32,
        ) -> Result<Self, PlatformError> {
            // SAFETY: creates auto-reset event signaled when WASAPI delivers samples.
            let ready =
                OwnedHandle(unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
                    PlatformError::Win32 { action: "CreateEventW", detail: e.to_string() }
                })?);
            #[allow(clippy::cast_precision_loss)]
            let gain = volume.clamp(0, 150) as f32 / 100.0;
            let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
            let process_pcm = WAVEFORMATEX {
                wFormatTag: u16::try_from(WAVE_FORMAT_PCM).unwrap_or(1),
                nChannels: 2,
                nSamplesPerSec: u32::try_from(AUDIO_SAMPLE_RATE).unwrap_or(48_000),
                nAvgBytesPerSec: u32::try_from(AUDIO_SAMPLE_RATE * 4).unwrap_or(192_000),
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut mix_fmt = CoMemWaveFormat(ptr::null_mut());
            let client = if pid != 0 {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
                process_client(pid, sink)?
            } else {
                let devices = enumerator()?;
                let device = if mic_id.is_empty() {
                    if index != 0 {
                        return Err(PlatformError::msg("Не задан источник звука"));
                    }
                    flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
                    // SAFETY: opens default render endpoint for explicit system audio loopback.
                    unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|e| {
                        PlatformError::Win32 {
                            action: "Нет устройства вывода Windows",
                            detail: e.to_string(),
                        }
                    })?
                } else {
                    let wide_id = wide(mic_id);
                    // SAFETY: opens chosen microphone endpoint by ID.
                    let dev =
                        unsafe { devices.GetDevice(PCWSTR(wide_id.as_ptr())) }.map_err(|e| {
                            PlatformError::Win32 {
                                action: "Выбранный микрофон недоступен",
                                detail: e.to_string(),
                            }
                        })?;
                    let endpoint: IMMEndpoint = dev.cast().map_err(|e| PlatformError::Win32 {
                        action: "IMMEndpoint",
                        detail: e.to_string(),
                    })?;
                    // SAFETY: verifies endpoint is a capture (input) device.
                    let flow = unsafe { endpoint.GetDataFlow() }.map_err(|e| {
                        PlatformError::Win32 { action: "GetDataFlow", detail: e.to_string() }
                    })?;
                    if flow != eCapture {
                        return Err(PlatformError::msg("Микрофон должен быть устройством ввода"));
                    }
                    dev
                };
                // SAFETY: activates `IAudioClient` on the resolved endpoint.
                let cli: IAudioClient =
                    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| {
                        PlatformError::Win32 {
                            action: "Не удалось включить устройство звука",
                            detail: e.to_string(),
                        }
                    })?;
                // SAFETY: retrieves native mix format freed by `CoMemWaveFormat`.
                mix_fmt.0 = unsafe { cli.GetMixFormat() }.map_err(|e| PlatformError::Win32 {
                    action: "Не удалось определить формат звука",
                    detail: e.to_string(),
                })?;
                cli
            };

            let fmt_ptr = if pid != 0 { &raw const process_pcm } else { mix_fmt.0.cast_const() };
            // SAFETY: initializes shared-mode WASAPI stream with event callback.
            unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, fmt_ptr, None) }
                .map_err(|e| PlatformError::Win32 {
                    action: "Запуск WASAPI",
                    detail: e.to_string(),
                })?;
            // SAFETY: reads allocated buffer capacity in frames.
            let capacity = unsafe { client.GetBufferSize() }.map_err(|e| PlatformError::Win32 {
                action: "GetBufferSize",
                detail: e.to_string(),
            })?;
            // SAFETY: obtains capture client service.
            let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|e| {
                PlatformError::Win32 {
                    action: "Получение аудиопотока", detail: e.to_string()
                }
            })?;
            // SAFETY: registers auto-reset event handle.
            unsafe { client.SetEventHandle(ready.0) }.map_err(|e| PlatformError::Win32 {
                action: "Настройка события WASAPI",
                detail: e.to_string(),
            })?;

            // SAFETY: `fmt_ptr` points to either stack `process_pcm` or live `mix_fmt.0`.
            let fmt_ref = unsafe { &*fmt_ptr };
            let (sample_fmt, rate, channels, mask) = parse_wave_format(fmt_ref, capacity)?;
            let stride = usize::from(fmt_ref.nBlockAlign);
            let resampler = SwrResampler::new(
                sample_fmt,
                rate,
                channels,
                mask,
                usize::try_from(capacity).unwrap_or(0),
            )?;
            let scratch = vec![0_u8; usize::try_from(capacity).unwrap_or(0).saturating_mul(stride)];
            Ok(Self {
                ready,
                optional: optional(index, pid),
                client,
                capture,
                window: PcmAlignmentWindow::new(),
                resampler,
                scratch,
                capacity,
                stride,
                next_tick: -1,
                adjust_at: 0,
                gain,
                peak: 0.0,
                voice: None,
                overload_until: 0,
                running: false,
                index,
            })
        }

        fn suspend(&mut self) -> Result<(), PlatformError> {
            // SAFETY: this worker owns the running client and holds no WASAPI buffer.
            unsafe { self.client.Stop() }.map_err(|e| PlatformError::Win32 {
                action: "Пауза WASAPI",
                detail: e.to_string(),
            })?;
            self.running = false;
            // SAFETY: the client is stopped. Discard frames from before standby.
            unsafe { self.client.Reset() }.map_err(|e| PlatformError::Win32 {
                action: "Очистка буфера WASAPI",
                detail: e.to_string(),
            })?;
            self.resampler.reset()?;
            self.window = PcmAlignmentWindow::new();
            self.next_tick = -1;
            self.peak = 0.0;
            self.overload_until = 0;
            if let Some(voice) = &mut self.voice {
                voice.reset();
            }
            Ok(())
        }

        fn meter(&mut self, now: i64) -> i32 {
            let peak = std::mem::take(&mut self.peak);
            if self.index == 1 && peak >= 0.999 {
                self.overload_until = now.saturating_add(2 * HZ_I64);
            }
            if now < self.overload_until {
                return 100;
            }
            #[allow(clippy::cast_possible_truncation)]
            let percent = (100. * peak.min(1.)).round() as i32;
            if self.index == 1 { percent.min(99) } else { percent }
        }

        fn start(&mut self) -> Result<(), PlatformError> {
            // SAFETY: starts the initialized WASAPI capture client.
            unsafe { self.client.Start() }.map_err(|e| PlatformError::Win32 {
                action: "Устройство звука не запустилось. Проверьте доступ и настройки Windows.",
                detail: e.to_string(),
            })?;
            self.running = true;
            Ok(())
        }

        #[allow(clippy::too_many_lines)]
        fn drain(&mut self, sink: &WorkerSink) -> Result<(), PlatformError> {
            let silent_flag = u32::try_from(AUDCLNT_BUFFERFLAGS_SILENT.0).unwrap_or(0);
            let ts_err_flag = u32::try_from(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0).unwrap_or(0);
            let gap_flag = u32::try_from(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0).unwrap_or(0);

            for _ in 0..32_u32 {
                let mut data_ptr = ptr::null_mut();
                let mut count = 0_u32;
                let mut flags = 0_u32;
                let mut qpc_100ns = 0_u64;
                // SAFETY: acquires next WASAPI capture packet.
                let res = unsafe {
                    self.capture.GetBuffer(
                        &raw mut data_ptr,
                        &raw mut count,
                        &raw mut flags,
                        None,
                        Some(&raw mut qpc_100ns),
                    )
                };
                if let Err(err) = res {
                    if err.code().0 == 0x0889_0001 {
                        break;
                    }
                    let msg = if self.index == 1 {
                        "Микрофон отключён или недоступен. Проверьте вход."
                    } else {
                        "Ошибка захвата звука. Проверьте источник и перезапустите повтор."
                    };
                    return Err(PlatformError::Win32 { action: msg, detail: err.to_string() });
                }
                if count == 0 {
                    break;
                }
                let is_silent = (flags & silent_flag) != 0;
                if count > self.capacity || (data_ptr.is_null() && !is_silent) {
                    // SAFETY: releases invalid packet before returning error.
                    let _ = unsafe { self.capture.ReleaseBuffer(count) };
                    return Err(PlatformError::msg("WASAPI вернул неверный размер аудиобуфера"));
                }
                let byte_len = usize::try_from(count).unwrap_or(0).saturating_mul(self.stride);
                if let Some(dst) = self.scratch.get_mut(..byte_len) {
                    if is_silent {
                        dst.fill(0);
                    } else {
                        // SAFETY: `GetBuffer` guarantees `data_ptr` is readable for `count * stride` bytes.
                        let src = unsafe { slice::from_raw_parts(data_ptr, byte_len) };
                        dst.copy_from_slice(src);
                    }
                }
                // SAFETY: releases packet buffer after copying PCM data into `self.scratch`.
                unsafe { self.capture.ReleaseBuffer(count) }.map_err(|e| PlatformError::Win32 {
                    action: "Ошибка освобождения аудиобуфера",
                    detail: e.to_string(),
                })?;

                let now_tick = clock_samples();
                let stamp = rescale(i64::try_from(qpc_100ns).unwrap_or(0), HZ_I64, 10_000_000);
                let valid = (flags & ts_err_flag) == 0
                    && stamp > now_tick.saturating_sub(HZ_I64)
                    && stamp < now_tick.saturating_add(HZ_I64 / 20);
                let delayed = self.resampler.delay_samples(HZ_I64);
                let anchor = if valid {
                    stamp.saturating_sub(delayed)
                } else {
                    now_tick.saturating_sub(rescale(
                        i64::from(count),
                        HZ_I64,
                        i64::from(self.resampler.input_rate()),
                    ))
                };
                if self.next_tick < 0 {
                    self.next_tick = anchor;
                    self.adjust_at = now_tick.saturating_add(HZ_I64);
                }
                let delta = if valid { anchor.saturating_sub(self.next_tick) } else { 0 };
                let gap = (flags & gap_flag) != 0;
                if delta.abs() > HZ_I64 / 25 || (gap && delta.abs() > HZ_I64 / 500) {
                    self.resampler.reset()?;
                    if let Some(voice) = &mut self.voice {
                        voice.reset();
                    }
                    self.next_tick = stamp;
                    self.adjust_at = now_tick.saturating_add(HZ_I64);
                    sink.emit_event(CaptureEvent::Log(
                        "Обнаружен разрыв в звуке. Временная шкала восстановлена.".into(),
                    ));
                } else if valid && now_tick >= self.adjust_at {
                    if delta.abs() >= HZ_I64 / 500 {
                        let comp = i32::try_from(delta.clamp(-48, 48)).unwrap_or(0);
                        self.resampler
                            .set_compensation(comp, i32::try_from(HZ_I64).unwrap_or(48_000))?;
                    }
                    self.adjust_at = now_tick.saturating_add(HZ_I64);
                }
                let raw_slice = self.scratch.get(..byte_len).unwrap_or(&[]);
                let converted =
                    self.resampler.convert(raw_slice, usize::try_from(count).unwrap_or(0))?;
                for &frame in converted {
                    let left = if frame[0].is_finite() { frame[0] } else { 0.0 };
                    let right = if frame[1].is_finite() { frame[1] } else { 0.0 };
                    self.peak = self.peak.max(left.abs()).max(right.abs());
                    if let Some(voice) = &mut self.voice {
                        voice.push(self.next_tick, [left, right], &mut self.window);
                    } else {
                        self.window.put(self.next_tick, [left, right]);
                    }
                    self.next_tick = self.next_tick.saturating_add(1);
                }
            }
            Ok(())
        }
    }

    fn mix_block(
        sink: &WorkerSink,
        sources: &[Option<AudioSource>; 3],
        encoders: &mut [Option<AacEncoder>; 4],
        limiter: &mut StereoLookaheadLimiter,
        at: i64,
        count: usize,
    ) -> Result<(), PlatformError> {
        let mut current = [[0.0_f32; 2]; AUDIO_BLOCK_FRAMES];
        let mut lookahead = [[0.0_f32; 2]; AUDIO_BLOCK_FRAMES];
        for (idx, dst) in current.iter_mut().take(count).enumerate() {
            let tick = at.saturating_add(i64::try_from(idx).unwrap_or(0));
            let mut sum = [0.0_f32; 2];
            for src in sources.iter().flatten() {
                if src.gain == 0.0 {
                    continue;
                }
                let s = src.window.get(tick);
                sum[0] = s[0].mul_add(src.gain, sum[0]);
                sum[1] = s[1].mul_add(src.gain, sum[1]);
            }
            *dst = sum;
        }
        let look_base = at.saturating_add(i64::try_from(count).unwrap_or(0));
        for (idx, dst) in lookahead.iter_mut().enumerate() {
            let tick = look_base.saturating_add(i64::try_from(idx).unwrap_or(0));
            let mut sum = [0.0_f32; 2];
            for src in sources.iter().flatten() {
                if src.gain == 0.0 {
                    continue;
                }
                let s = src.window.get(tick);
                sum[0] = s[0].mul_add(src.gain, sum[0]);
                sum[1] = s[1].mul_add(src.gain, sum[1]);
            }
            *dst = sum;
        }
        if let Some(slice) = current.get_mut(..count) {
            limiter.process_block(slice, &lookahead);
            if let Some(mix_enc) = encoders.first_mut().and_then(Option::as_mut) {
                mix_enc.write_samples(at, slice, &mut |pkt| {
                    sink.emit_packet(pkt.track, pkt.pts_us, pkt.duration_us, true, pkt.data);
                })?;
            }
        }
        for src_idx in 0..3_usize {
            let src = sources.get(src_idx).and_then(Option::as_ref);
            let Some(enc) = encoders.get_mut(src_idx + 1).and_then(Option::as_mut) else {
                continue;
            };
            for (idx, dst) in current.iter_mut().take(count).enumerate() {
                // Preserve duration and track count if an input disappears.
                *dst = src.map_or([0.; 2], |s| {
                    s.window.get(at.saturating_add(i64::try_from(idx).unwrap_or(0)))
                });
            }
            if let Some(slice) = current.get(..count) {
                enc.write_samples(at, slice, &mut |pkt| {
                    sink.emit_packet(pkt.track, pkt.pts_us, pkt.duration_us, true, pkt.data);
                })?;
            }
        }
        Ok(())
    }

    #[test]
    fn missing_mic_keeps_a_silent_aac_track_aligned_with_the_mix() -> Result<(), PlatformError> {
        let (tx, rx) = crossbeam_channel::bounded(64);
        let sink = WorkerSink::for_test(tx, Arc::default());
        let mut limiter = StereoLookaheadLimiter::new();
        let mut encoders = [
            Some(AacEncoder::new(TrackId::Mix, 128)?),
            None,
            Some(AacEncoder::new(TrackId::Mic, 128)?),
            None,
        ];
        let inputs = [None, None, None];
        for index in 0..8 {
            mix_block(&sink, &inputs, &mut encoders, &mut limiter, index * 1024, 1024)?;
        }
        for enc in encoders.iter_mut().flatten() {
            enc.flush(&mut |pkt| {
                sink.emit_packet(pkt.track, pkt.pts_us, pkt.duration_us, true, pkt.data);
            })?;
        }
        let mut mic = Vec::new();
        let mut mix = Vec::new();
        while let Ok(void_core::CaptureMsg::Packet(pkt)) = rx.try_recv() {
            let track = if pkt.track == TrackId::Mic { &mut mic } else { &mut mix };
            track.push((pkt.pts_us, pkt.duration_us));
        }
        assert!(mic.len() >= 8);
        assert_eq!(mic, mix);
        Ok(())
    }

    /// Capture survives without this input. Windows 10 may refuse the sound of
    /// a single process. Never replace it with the whole system mix: that could
    /// put someone else's conversation into the clip.
    const fn optional(index: usize, pid: u32) -> bool {
        index == 1 || pid != 0
    }

    fn lost(sink: &WorkerSink, channel: usize, error: &PlatformError) {
        let name = match channel {
            0 => "Звук игры",
            1 => "Микрофон",
            _ => "Голосовой чат",
        };
        sink.emit_event(CaptureEvent::Log(format!("{name} отключён · {error}")));
        sink.emit_event(CaptureEvent::AudioLost { channel });
    }

    fn service_input(
        src: &mut AudioSource,
        sink: &WorkerSink,
        suspended: bool,
        stopping: bool,
    ) -> Result<(), PlatformError> {
        if suspended {
            if src.running {
                src.suspend()?;
            }
            return Ok(());
        }
        if !src.running {
            if stopping {
                return Ok(());
            }
            src.start()?;
        }
        src.drain(sink)?;
        if stopping && let Some(voice) = &mut src.voice {
            voice.finish(&mut src.window);
        }
        Ok(())
    }

    fn run_audio_loop(
        sink: &WorkerSink,
        sources: &mut [Option<AudioSource>; 3],
        encoders: &mut [Option<AacEncoder>; 4],
        mic_muted: &AtomicBool,
    ) -> Result<(), PlatformError> {
        let mut cursor = clock_samples();
        let mut meter_at = cursor;
        let mut limiter = StereoLookaheadLimiter::new();
        let mut events = Vec::with_capacity(3);

        let block_i64 = i64::try_from(AUDIO_BLOCK_FRAMES).unwrap_or(1024);
        loop {
            let standby = sink.in_standby();
            let stopping = sink.is_stopped();
            events.clear();
            for slot in &mut *sources {
                let Some(src) = slot else { continue };
                let suspend = standby || (src.index == 1 && mic_muted.load(Ordering::Acquire));
                if let Err(e) = service_input(src, sink, suspend, stopping) {
                    if !src.optional {
                        return Err(e);
                    }
                    lost(sink, src.index, &e);
                    *slot = None;
                } else if src.running {
                    events.push(src.ready.0);
                }
            }
            if standby {
                while sink.in_standby() && !sink.is_stopped() {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
                if sink.is_stopped() {
                    return Ok(());
                }
                cursor = clock_samples();
                meter_at = cursor;
                limiter = StereoLookaheadLimiter::new();
                continue;
            }
            let now_tick = clock_samples();
            if now_tick >= meter_at {
                for src in sources.iter_mut().flatten() {
                    let pct = src.meter(now_tick);
                    sink.emit_event(CaptureEvent::AudioPeak { channel: src.index, percent: pct });
                }
                meter_at = now_tick.saturating_add(HZ_I64 / 10);
            }
            let until = if stopping { now_tick } else { now_tick.saturating_sub(HOLDBACK) };
            if until > cursor.saturating_add(HZ_I64 / 2) {
                cursor = until.saturating_sub(HOLDBACK);
                sink.emit_event(CaptureEvent::Log(
                    "Долгая пауза в захвате звука. Пропущен недоступный участок.".into(),
                ));
            }
            while until.saturating_sub(cursor) >= block_i64 {
                mix_block(sink, sources, encoders, &mut limiter, cursor, AUDIO_BLOCK_FRAMES)?;
                cursor = cursor.saturating_add(block_i64);
            }
            if stopping {
                if until > cursor {
                    let rem = usize::try_from(until - cursor).unwrap_or(0);
                    if rem > 0 {
                        mix_block(sink, sources, encoders, &mut limiter, cursor, rem)?;
                    }
                }
                for enc in encoders.iter_mut().flatten() {
                    enc.flush(&mut |pkt| {
                        sink.emit_packet(pkt.track, pkt.pts_us, pkt.duration_us, true, pkt.data);
                    })?;
                }
                return Ok(());
            }
            if events.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(15));
                continue;
            }
            // SAFETY: waits on live event handles owned by `sources` for up to 15ms.
            if unsafe { WaitForMultipleObjects(&events, false, 15) } == WAIT_FAILED {
                return Err(PlatformError::msg("Сбой ожидания пакетов WASAPI"));
            }
        }
    }

    pub(super) fn run_audio(
        sink: &WorkerSink,
        source: &Source,
        settings: &Settings,
        mic_muted: &AtomicBool,
    ) -> Result<(), PlatformError> {
        let _com = ComApartment::init()?;
        let pid = if settings.audio == "system" { 0 } else { source.pid };
        check_chat_overlap(pid, settings.chat)?;
        if sink.is_stopped() {
            return Ok(());
        }

        let open = |channel: usize, pid: u32, mic: &str| {
            let volume = settings.volumes.get(channel).copied().unwrap_or(100);
            match AudioSource::init(sink, channel, pid, mic, volume) {
                Ok(src) => Ok(Some(src)),
                Err(_) if sink.is_stopped() => Ok(None),
                Err(e) if optional(channel, pid) => {
                    lost(sink, channel, &e);
                    Ok(None)
                }
                Err(e) => Err(PlatformError::msg(format!("Звук Windows. {e}"))),
            }
        };
        let mut sources = [open(0, pid, "")?, None, None];
        if settings.mic_enabled() {
            sources[1] = open(1, 0, &settings.mic)?.map(|mut mic| {
                mic.voice = Voice::new(settings.mic_processing());
                mic
            });
        }
        if settings.chat != 0 {
            sources[2] = open(2, settings.chat, "")?;
        }

        let mut encoders: [Option<AacEncoder>; 4] = [None, None, None, None];
        let init_track = |slot: &mut Option<AacEncoder>,
                          track: TrackId,
                          kbps: i32|
         -> Result<(), PlatformError> {
            let enc = AacEncoder::new(track, kbps)?;
            sink.emit_track(Track {
                id: track,
                width_or_rate: i32::try_from(AUDIO_SAMPLE_RATE).unwrap_or(48_000),
                height_or_channels: 2,
                extra: enc.extradata().to_vec(),
            });
            *slot = Some(enc);
            Ok(())
        };
        init_track(&mut encoders[0], TrackId::Mix, settings.bitrates[0])?;
        if settings.separate {
            init_track(&mut encoders[1], TrackId::Game, settings.bitrates[0])?;
            if settings.mic_enabled() {
                init_track(&mut encoders[2], TrackId::Mic, settings.bitrates[1])?;
            }
            // The exporter waits for every configured track, even a silent one.
            if settings.chat != 0 {
                init_track(&mut encoders[3], TrackId::Chat, settings.bitrates[2])?;
            }
        }
        if sink.is_stopped() {
            return Ok(());
        }
        run_audio_loop(sink, &mut sources, &mut encoders, mic_muted)
    }

    #[must_use]
    pub(super) fn mics() -> Vec<MicDevice> {
        let mut list = Vec::new();
        let Ok(_com) = ComApartment::init() else {
            return list;
        };
        let Ok(devices) = enumerator() else {
            return list;
        };
        // SAFETY: enumerates active capture endpoints.
        let Ok(collection) = (unsafe { devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) })
        else {
            return list;
        };
        // SAFETY: reads endpoint count.
        let Ok(count) = (unsafe { collection.GetCount() }) else {
            return list;
        };
        for idx in 0..count {
            // SAFETY: retrieves endpoint `idx`.
            let Ok(device) = (unsafe { collection.Item(idx) }) else {
                continue;
            };
            // SAFETY: reads endpoint device ID string.
            let Ok(id_pwstr) = (unsafe { device.GetId() }) else {
                continue;
            };
            // SAFETY: copies UTF-16 ID string before freeing with `CoTaskMemFree`.
            let id = unsafe { id_pwstr.to_string() }.unwrap_or_default();
            // SAFETY: frees string allocated by `IMMDevice::GetId`.
            unsafe { CoTaskMemFree(Some(id_pwstr.0.cast::<c_void>())) };
            let mut name = id.clone();
            let friendly_key = PKEY_Device_FriendlyName;
            // SAFETY: opens read-only endpoint property store.
            if let Ok(props) = (unsafe { device.OpenPropertyStore(STGM_READ) })
                // SAFETY: reads friendly device name property.
                && let Ok(val) = (unsafe { props.GetValue(&raw const friendly_key) })
            {
                // SAFETY: `val` is an initialized `PROPVARIANT`.
                let inner = unsafe { &val.Anonymous.Anonymous };
                if inner.vt == windows::Win32::System::Variant::VT_LPWSTR {
                    // SAFETY: `vt == VT_LPWSTR` guarantees `pwszVal` is the active union arm.
                    let ptr = unsafe { inner.Anonymous.pwszVal };
                    if !ptr.0.is_null() {
                        // SAFETY: `pwszVal` is a NUL-terminated UTF-16 string valid until `val` drops.
                        if let Ok(friendly) = unsafe { ptr.to_string() } {
                            name = friendly;
                        }
                    }
                }
            }
            list.push(MicDevice { id, name });
        }
        list
    }
}

#[cfg(not(windows))]
mod imp {
    use void_core::{MicDevice, Settings, Source};

    use crate::{capture::WorkerSink, error::PlatformError};

    #[derive(Debug)]
    pub struct MicCheck;

    impl MicCheck {
        pub const fn start(_cfg: &Settings) -> Result<Self, PlatformError> {
            Err(PlatformError::UnsupportedPlatform)
        }

        #[must_use]
        pub const fn matches(&self, _cfg: &Settings) -> bool {
            false
        }

        #[must_use]
        pub const fn cancel(&self) -> bool {
            true
        }

        #[must_use]
        pub const fn status(&self) -> void_core::microphone::MicTestStatus {
            void_core::microphone::MicTestStatus::Failed(String::new())
        }
    }

    pub(super) const fn run_audio(
        _sink: &WorkerSink,
        _source: &Source,
        _settings: &Settings,
        _mic_muted: &std::sync::atomic::AtomicBool,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedPlatform)
    }

    #[must_use]
    pub(super) const fn mics() -> Vec<MicDevice> {
        Vec::new()
    }
}

pub use imp::MicCheck;

#[allow(clippy::missing_const_for_fn)]
pub(crate) fn run_audio(
    sink: &WorkerSink,
    source: &Source,
    settings: &Settings,
    mic_muted: &std::sync::atomic::AtomicBool,
) -> Result<(), PlatformError> {
    imp::run_audio(sink, source, settings, mic_muted)
}

#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn mics() -> Vec<MicDevice> {
    imp::mics()
}
