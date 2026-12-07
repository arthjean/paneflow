use paneflow_api::methods::browser::{Composition, Presentation};

pub const NOT_OFFERED: &str = "the window has not offered this page to the compositor";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompositionState {
    Subsurface,
    Above { reason: String },
    Window { reason: String },
}

impl Default for CompositionState {
    fn default() -> Self {
        Self::Window {
            reason: NOT_OFFERED.to_string(),
        }
    }
}

impl CompositionState {
    pub fn window(reason: impl Into<String>) -> Self {
        Self::Window {
            reason: reason.into(),
        }
    }

    pub fn above(reason: impl Into<String>) -> Self {
        Self::Above {
            reason: reason.into(),
        }
    }

    pub fn in_subsurface(&self) -> bool {
        matches!(self, Self::Subsurface | Self::Above { .. })
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Subsurface => None,
            Self::Above { reason } | Self::Window { reason } => Some(reason),
        }
    }

    pub fn reported(&self, presented: bool) -> (Composition, Option<String>) {
        match (presented, self) {
            (false, _) => (Composition::None, None),
            (true, Self::Subsurface) => (Composition::Subsurface, None),
            (true, Self::Above { reason }) => (Composition::Subsurface, Some(reason.clone())),
            (true, Self::Window { reason }) => (Composition::Window, Some(reason.clone())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentationPath {
    Gpu,
    CpuBySetting,
    CpuByFallback { reason: String },
}

impl PresentationPath {
    pub fn uses_gpu(&self) -> bool {
        matches!(self, Self::Gpu)
    }

    pub fn fallback_reason(&self) -> Option<&str> {
        match self {
            Self::CpuByFallback { reason } => Some(reason),
            Self::Gpu | Self::CpuBySetting => None,
        }
    }

    pub fn reported(&self, presented: bool) -> Presentation {
        match (presented, self) {
            (false, _) => Presentation::None,
            (true, Self::Gpu) => Presentation::Gpu,
            (true, _) => Presentation::Cpu,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationPolicy {
    gpu_setting: bool,
    session_fallback: Option<String>,
}

impl Default for PresentationPolicy {
    fn default() -> Self {
        Self::new(true)
    }
}

impl PresentationPolicy {
    pub fn new(gpu_setting: bool) -> Self {
        Self {
            gpu_setting,
            session_fallback: None,
        }
    }

    pub fn gpu_setting(&self) -> bool {
        self.gpu_setting
    }

    pub fn last_fallback_reason(&self) -> Option<&str> {
        self.session_fallback.as_deref()
    }

    pub fn initial(&self) -> PresentationPath {
        if !self.gpu_setting {
            return PresentationPath::CpuBySetting;
        }
        match &self.session_fallback {
            Some(reason) => PresentationPath::CpuByFallback {
                reason: reason.clone(),
            },
            None => PresentationPath::Gpu,
        }
    }

    pub fn fall_back(&mut self, path: &mut PresentationPath, reason: &str) -> bool {
        if *path != PresentationPath::Gpu {
            return false;
        }
        self.session_fallback = Some(reason.to_string());
        *path = PresentationPath::CpuByFallback {
            reason: reason.to_string(),
        };
        true
    }

    pub fn set_gpu_setting(&mut self, on: bool) -> bool {
        let changed = self.gpu_setting != on;
        self.gpu_setting = on;
        changed
    }

    pub fn reapply(&self, path: &mut PresentationPath) -> bool {
        let next = match (&*path, self.gpu_setting) {
            (PresentationPath::CpuBySetting, true) => self.initial(),
            (PresentationPath::Gpu | PresentationPath::CpuByFallback { .. }, false) => {
                PresentationPath::CpuBySetting
            }
            (current, _) => current.clone(),
        };
        let changed = next != *path;
        *path = next;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_tab_starts_on_the_gpu_path_when_the_setting_is_on_and_nothing_failed() {
        let policy = PresentationPolicy::new(true);
        assert_eq!(policy.initial(), PresentationPath::Gpu);
        assert_eq!(policy.last_fallback_reason(), None);
    }

    #[test]
    fn a_new_tab_starts_on_the_cpu_path_by_setting_when_the_setting_is_off() {
        let policy = PresentationPolicy::new(false);
        let path = policy.initial();
        assert_eq!(path, PresentationPath::CpuBySetting);
        assert_eq!(path.fallback_reason(), None);
    }

    #[test]
    fn a_gpu_failure_moves_the_tab_to_the_cpu_path_with_its_reason() {
        let mut policy = PresentationPolicy::new(true);
        let mut path = policy.initial();
        assert!(policy.fall_back(&mut path, "modifier 0x1 cannot be imported"));
        assert_eq!(
            path.fallback_reason(),
            Some("modifier 0x1 cannot be imported")
        );
        assert_eq!(
            policy.last_fallback_reason(),
            Some("modifier 0x1 cannot be imported")
        );
    }

    #[test]
    fn after_a_failure_in_the_session_another_tab_starts_on_the_cpu_path() {
        let mut policy = PresentationPolicy::new(true);
        let mut first = policy.initial();
        policy.fall_back(&mut first, "device lost");
        assert_eq!(
            policy.initial(),
            PresentationPath::CpuByFallback {
                reason: "device lost".to_string()
            }
        );
    }

    #[test]
    fn a_failure_on_a_tab_already_on_the_cpu_path_changes_nothing() {
        let mut policy = PresentationPolicy::new(false);
        let mut path = policy.initial();
        assert!(!policy.fall_back(&mut path, "late failure"));
        assert_eq!(path, PresentationPath::CpuBySetting);
        assert_eq!(policy.last_fallback_reason(), None);
        let mut fell = PresentationPath::CpuByFallback {
            reason: "first".to_string(),
        };
        assert!(!policy.fall_back(&mut fell, "second"));
        assert_eq!(fell.fallback_reason(), Some("first"));
    }

    #[test]
    fn turning_the_setting_off_moves_gpu_and_fallback_tabs_to_the_cpu_path_by_setting() {
        let mut policy = PresentationPolicy::new(true);
        let mut gpu = policy.initial();
        let mut fell = policy.initial();
        policy.fall_back(&mut fell, "import failed");
        assert!(policy.set_gpu_setting(false));
        assert!(policy.reapply(&mut gpu));
        assert!(policy.reapply(&mut fell));
        assert_eq!(gpu, PresentationPath::CpuBySetting);
        assert_eq!(fell, PresentationPath::CpuBySetting);
        assert!(!policy.set_gpu_setting(false));
    }

    #[test]
    fn turning_the_setting_on_again_returns_to_the_gpu_path_unless_the_session_failed() {
        let mut policy = PresentationPolicy::new(false);
        let mut path = policy.initial();
        policy.set_gpu_setting(true);
        assert!(policy.reapply(&mut path));
        assert_eq!(path, PresentationPath::Gpu);

        policy.fall_back(&mut path, "import failed");
        policy.set_gpu_setting(false);
        policy.reapply(&mut path);
        policy.set_gpu_setting(true);
        assert!(policy.reapply(&mut path));
        assert_eq!(path.fallback_reason(), Some("import failed"));
        assert!(!policy.reapply(&mut path));
    }

    #[test]
    fn a_tab_is_composed_by_the_window_with_a_reason_until_the_compositor_takes_it() {
        let state = CompositionState::default();
        assert_eq!(
            state.reported(true),
            (Composition::Window, Some(NOT_OFFERED.to_string()))
        );
        assert_eq!(
            CompositionState::Subsurface.reported(true),
            (Composition::Subsurface, None)
        );
        assert_eq!(
            CompositionState::window("the window is an X11 client").reported(false),
            (Composition::None, None)
        );
        assert!(CompositionState::Subsurface.in_subsurface());
        assert_eq!(CompositionState::window("x").reason(), Some("x"));
        let above = CompositionState::above("the window's background is blurred");
        assert!(above.in_subsurface());
        assert_eq!(
            above.reported(true),
            (
                Composition::Subsurface,
                Some("the window's background is blurred".to_string())
            )
        );
    }

    #[test]
    fn the_reported_presentation_is_none_while_the_tab_is_not_shown() {
        assert_eq!(PresentationPath::Gpu.reported(false), Presentation::None);
        assert_eq!(PresentationPath::Gpu.reported(true), Presentation::Gpu);
        assert_eq!(
            PresentationPath::CpuBySetting.reported(true),
            Presentation::Cpu
        );
        assert_eq!(
            PresentationPath::CpuByFallback {
                reason: "x".to_string()
            }
            .reported(true),
            Presentation::Cpu
        );
    }
}
