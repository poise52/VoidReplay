//! Order comes from DXGI's high-performance preference. Keep all physical
//! devices for start-up, even if they map to the same entry in the UI.
use void_core::Encoder;

use crate::error::PlatformError;

pub(super) struct Adapter<D> {
    pub(super) device: D,
    name: String,
    hardware: Option<Encoder>,
}

impl<D> Adapter<D> {
    pub(super) const fn new(device: D, name: String, vendor: u32) -> Self {
        let hardware = match vendor {
            0x10de => Some(Encoder::Nvenc),
            0x1002 | 0x1022 => Some(Encoder::Amf),
            0x8086 => Some(Encoder::Qsv),
            _ => None,
        };
        Self { device, name, hardware }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }
}

pub(super) fn available<D>(
    adapters: &[Adapter<D>],
    present: impl Fn(Encoder) -> bool,
) -> Vec<Encoder> {
    let mut list = vec![Encoder::Auto];
    for encoder in adapters.iter().filter_map(|a| a.hardware).chain([Encoder::Cpu]) {
        if !list.contains(&encoder) && present(encoder) {
            list.push(encoder);
        }
    }
    list
}

/// Perform all retries before the capture session starts. Each attempt owns
/// its partial resources and drops them before the next attempt.
pub(super) fn open<D, T>(
    adapters: &[Adapter<D>],
    requested: Encoder,
    present: impl Fn(Encoder) -> bool,
    mut init: impl FnMut(&D, Encoder) -> Result<T, PlatformError>,
    mut log: impl FnMut(String),
) -> Result<(Encoder, T), PlatformError> {
    let hardware = adapters.iter().filter_map(|a| a.hardware.map(|codec| (a, codec)));
    // Software encoding still needs a working BGRA -> NV12 capture device.
    let software = adapters.iter().map(|a| (a, Encoder::Cpu));
    let mut last = None;
    for (adapter, codec) in hardware.chain(software) {
        if requested != Encoder::Auto && requested != codec {
            continue;
        }
        let label = codec.label();
        let problem = if present(codec) {
            match init(&adapter.device, codec) {
                Ok(pipeline) => {
                    if requested == Encoder::Auto && codec == Encoder::Cpu {
                        log("Авто · аппаратные кодировщики недоступны, выбран CPU. Нагрузка на процессор может возрасти.".into());
                    }
                    log(format!("Кодировщик {label} · адаптер захвата D3D11 · {}", adapter.name));
                    return Ok((codec, pipeline));
                }
                Err(error) => format!("{label} · {} · {error}", adapter.name),
            }
        } else {
            format!("В этой сборке FFmpeg недоступен кодировщик {label}.")
        };
        log(problem.clone());
        last = Some(problem);
    }

    let reason = last.unwrap_or_else(|| {
        if adapters.is_empty() {
            "Не найден графический адаптер для захвата D3D11.".into()
        } else {
            format!(
                "Нет подходящего адаптера для {}. Проверьте драйвер или выберите «Авто».",
                requested.label()
            )
        }
    });
    Err(PlatformError::msg(format!("Не удалось запустить кодирование. {reason}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Encoder::{Amf, Auto, Cpu, Nvenc, Qsv};

    fn adapters() -> [Adapter<u8>; 4] {
        [
            Adapter::new(0, "AMD".into(), 0x1002),
            Adapter::new(1, "NVIDIA".into(), 0x10de),
            Adapter::new(2, "NVIDIA 2".into(), 0x10de),
            Adapter::new(3, "Intel".into(), 0x8086),
        ]
    }

    #[test]
    fn menu_preserves_priority_deduplicates_and_filters_missing_codecs() {
        let cards = adapters();
        assert_eq!(available(&cards, |_| true), [Auto, Amf, Nvenc, Qsv, Cpu]);
        assert_eq!(available(&cards, |codec| codec != Nvenc), [Auto, Amf, Qsv, Cpu]);
        assert_eq!(available(&cards, |_| false), [Auto]);
    }

    #[test]
    fn auto_retries_other_devices_before_cpu_and_stops_at_success() {
        let mut attempts = Vec::new();
        let mut log = Vec::new();
        let selected = open(
            &adapters(),
            Auto,
            |_| true,
            |&id, codec| {
                attempts.push((id, codec));
                if id == 2 { Ok(id) } else { Err(PlatformError::msg("занят")) }
            },
            |msg| log.push(msg),
        )
        .unwrap();
        assert_eq!(selected, (Nvenc, 2));
        assert_eq!(attempts, [(0, Amf), (1, Nvenc), (2, Nvenc)]);
        assert_eq!(log.iter().filter(|s| s.contains("занят")).count(), 2);
    }

    #[test]
    fn auto_can_use_cpu_on_another_capture_adapter() {
        let cards =
            [Adapter::new(0, "Intel".into(), 0x8086), Adapter::new(1, "Other".into(), 0xffff)];
        let mut attempts = Vec::new();
        let mut log = Vec::new();
        let selected = open(
            &cards,
            Auto,
            |_| true,
            |&id, codec| {
                attempts.push((id, codec));
                if id == 1 { Ok(id) } else { Err(PlatformError::msg("D3D11")) }
            },
            |msg| log.push(msg),
        )
        .unwrap();
        assert_eq!(selected, (Cpu, 1));
        assert_eq!(attempts, [(0, Qsv), (0, Cpu), (1, Cpu)]);
        assert!(log.iter().any(|s| s.contains("выбран CPU")));
    }

    #[test]
    fn explicit_choice_never_switches_codec_even_on_driver_error() {
        let mut attempts = Vec::new();
        let error = open(
            &adapters(),
            Nvenc,
            |_| true,
            |&id, codec| {
                attempts.push((id, codec));
                Err::<(), _>(PlatformError::msg("занят"))
            },
            |_| {},
        )
        .unwrap_err()
        .to_string();
        assert_eq!(attempts, [(1, Nvenc), (2, Nvenc)]);
        assert!(error.contains("NVENC") && error.contains("занят"));
        let selected = open(&adapters(), Cpu, |_| true, |&id, _| Ok(id), |_| {}).unwrap();
        assert_eq!(selected, (Cpu, 0));
    }

    #[test]
    fn missing_adapter_and_missing_codec_fail_before_device_creation() {
        let cards = [Adapter::new(0, "Intel".into(), 0x8086)];
        for (requested, reason) in [(Nvenc, "адаптера"), (Qsv, "FFmpeg")] {
            let error =
                open(&cards, requested, |_| false, |_, _| Ok(()), |_| {}).unwrap_err().to_string();
            assert!(error.contains(reason) && error.contains(requested.label()));
        }
        assert!(open::<u8, _>(&[], Auto, |_| true, |_, _| Ok(()), |_| {}).is_err());
    }
}
