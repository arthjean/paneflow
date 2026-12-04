#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    LinuxWayland,
    LinuxX11,
    MacOs,
    Windows,
    Other,
}

impl Platform {
    pub const ALL: [Self; 5] = [
        Self::LinuxWayland,
        Self::LinuxX11,
        Self::MacOs,
        Self::Windows,
        Self::Other,
    ];

    pub fn detect(os: &str, wayland_session: bool) -> Self {
        match os {
            "linux" | "freebsd" | "openbsd" | "netbsd" | "dragonfly" if wayland_session => {
                Self::LinuxWayland
            }
            "linux" | "freebsd" | "openbsd" | "netbsd" | "dragonfly" => Self::LinuxX11,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputKind {
    Notch,
    Precise,
}

impl InputKind {
    pub const ALL: [Self; 2] = [Self::Notch, Self::Precise];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlingSource {
    Paneflow,
    System,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Behavior {
    ForwardToProgram,
    Instant,
    Glide,
    Resample(FlingSource),
    Direct,
}

impl Behavior {
    pub fn animates(self) -> bool {
        matches!(self, Self::Glide | Self::Resample(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Situation {
    pub platform: Platform,
    pub kind: InputKind,
    pub reduce_motion: bool,
    pub program_reads_wheel: bool,
}

pub fn behavior(situation: Situation) -> Behavior {
    let Situation {
        platform,
        kind,
        reduce_motion,
        program_reads_wheel,
    } = situation;
    if program_reads_wheel {
        return Behavior::ForwardToProgram;
    }
    match (reduce_motion, platform, kind) {
        (true, _, InputKind::Notch) => Behavior::Instant,
        (true, _, InputKind::Precise) => Behavior::Direct,
        (false, Platform::LinuxWayland, InputKind::Notch) => Behavior::Glide,
        (false, Platform::LinuxWayland, InputKind::Precise) => {
            Behavior::Resample(FlingSource::Paneflow)
        }
        (false, Platform::LinuxX11, _) => Behavior::Glide,
        (false, Platform::MacOs, InputKind::Notch) => Behavior::Instant,
        (false, Platform::MacOs, InputKind::Precise) => Behavior::Resample(FlingSource::System),
        (false, Platform::Windows, InputKind::Notch) => Behavior::Glide,
        (false, Platform::Windows, InputKind::Precise) => Behavior::Resample(FlingSource::System),
        (false, Platform::Other, InputKind::Notch) => Behavior::Instant,
        (false, Platform::Other, InputKind::Precise) => Behavior::Direct,
    }
}
