//! What a given Windows build can do. Pure rules, no system calls.
use std::fmt;

/// `dwBuildNumber` as reported by the kernel. Zero means it is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct WindowsBuild(pub u32);

impl WindowsBuild {
    /// Windows 10 2004, the first build that can exclude a window from capture.
    pub const MINIMUM: Self = Self(19_041);

    /// An unknown build is allowed to try. Each API still reports its own failure.
    const fn has(self, since: u32) -> bool {
        self.0 == 0 || self.0 >= since
    }

    #[must_use]
    pub const fn supported(self) -> bool {
        self.has(Self::MINIMUM.0)
    }

    /// WGC can hide its yellow border. No Windows 10 client build can.
    #[must_use]
    pub const fn borderless_capture(self) -> bool {
        self.has(20_348)
    }

    /// DWM draws a system backdrop behind a window. Windows 11 22H2.
    #[must_use]
    pub const fn system_backdrop(self) -> bool {
        self.has(22_621)
    }

    /// Record a monitor through DXGI from the first frame, because WGC would
    /// draw its border over the game. The desktop stays on WGC, which also
    /// delivers the pointer.
    #[must_use]
    pub const fn duplicates_monitor(self, fullscreen: bool) -> bool {
        fullscreen && !self.borderless_capture()
    }
}

impl fmt::Display for WindowsBuild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_build_gets_the_expected_plan() {
        // build, supported, borderless, backdrop, DXGI for a fullscreen game
        for (build, plan) in [
            (18_362, [false, false, false, true]),
            (18_363, [false, false, false, true]),
            (19_041, [true, false, false, true]),
            (19_045, [true, false, false, true]),
            (20_348, [true, true, false, false]),
            (22_000, [true, true, false, false]),
            (22_621, [true, true, true, false]),
            (26_100, [true, true, true, false]),
            (0, [true, true, true, false]),
        ] {
            let windows = WindowsBuild(build);
            let actual = [
                windows.supported(),
                windows.borderless_capture(),
                windows.system_backdrop(),
                windows.duplicates_monitor(true),
            ];
            assert_eq!(actual, plan, "{build}");
            assert!(!windows.duplicates_monitor(false), "{build}");
        }
    }
}
