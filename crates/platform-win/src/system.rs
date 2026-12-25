//! Facts about this PC that decide which Windows APIs VOID can rely on.
use std::sync::LazyLock;

use void_core::WindowsBuild;

/// Read once from the kernel. `GetVersionEx` reports a compatibility version
/// to executables without a matching manifest.
#[must_use]
pub fn windows_build() -> WindowsBuild {
    static BUILD: LazyLock<WindowsBuild> = LazyLock::new(read_build);
    *BUILD
}

#[cfg(windows)]
fn read_build() -> WindowsBuild {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };

    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>()).unwrap_or_default(),
        ..Default::default()
    };
    // SAFETY: info is writable and carries its own size, as the call requires.
    if unsafe { RtlGetVersion(&raw mut info) }.is_ok() {
        WindowsBuild(info.dwBuildNumber)
    } else {
        WindowsBuild::default()
    }
}

#[cfg(not(windows))]
fn read_build() -> WindowsBuild {
    WindowsBuild::default()
}

/// Hardware adapters with driver versions. Empty when only the software
/// renderer is left.
#[must_use]
pub fn graphics_cards() -> Vec<String> {
    #[cfg(windows)]
    {
        crate::video::graphics_cards()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn kernel_reports_a_real_build() {
        assert!(windows_build() >= WindowsBuild(10_240));
    }
}
