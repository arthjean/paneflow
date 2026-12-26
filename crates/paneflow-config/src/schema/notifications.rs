use serde::{Deserialize, Serialize};

use super::config::lenient_value_or_default;
use super::{NotifyWhenAgentWaiting, PaneFlowConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSound {
    None,
    Attention,
    Warning,
    Error,
    Success,
    Ready,
    Loading,
    Tap,
}

impl NotificationSound {
    pub const ALL: [Self; 8] = [
        Self::None,
        Self::Attention,
        Self::Warning,
        Self::Error,
        Self::Success,
        Self::Ready,
        Self::Loading,
        Self::Tap,
    ];

    pub fn wire_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Attention => "attention",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Success => "success",
            Self::Ready => "ready",
            Self::Loading => "loading",
            Self::Tap => "tap",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Attention => "Attention",
            Self::Warning => "Warning",
            Self::Error => "Error",
            Self::Success => "Success",
            Self::Ready => "Ready",
            Self::Loading => "Loading",
            Self::Tap => "Tap",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub mute_all: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub volume: Option<f64>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub terminal_bell: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub status_working: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub status_blocked: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub status_error: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub status_done: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub sound_working: Option<NotificationSound>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub sound_blocked: Option<NotificationSound>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub sound_error: Option<NotificationSound>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub sound_done: Option<NotificationSound>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub tab_activity: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub idle_in_activity: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub animate_blocked_tabs: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub system_notifications: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub taskbar_badge: Option<bool>,
    #[serde(default, deserialize_with = "lenient_value_or_default")]
    pub terminal_notifications: Option<bool>,
}

impl NotificationsConfig {
    pub fn volume(&self) -> f32 {
        self.volume
            .filter(|volume| volume.is_finite())
            .map_or(1., |volume| volume.clamp(0., 1.) as f32)
    }

    pub fn audible_volume(&self) -> f32 {
        if self.mute_all.unwrap_or(false) {
            0.
        } else {
            self.volume()
        }
    }

    pub fn terminal_bell_enabled(&self) -> bool {
        self.terminal_bell.unwrap_or(true)
    }

    pub fn working_enabled(&self) -> bool {
        self.status_working.unwrap_or(true)
    }

    pub fn blocked_enabled(&self) -> bool {
        self.status_blocked.unwrap_or(true)
    }

    pub fn error_enabled(&self) -> bool {
        self.status_error.unwrap_or(true)
    }

    pub fn done_enabled(&self) -> bool {
        self.status_done.unwrap_or(true)
    }

    pub fn working_sound(&self) -> NotificationSound {
        self.sound_working.unwrap_or(NotificationSound::Loading)
    }

    pub fn blocked_sound(&self) -> NotificationSound {
        self.sound_blocked.unwrap_or(NotificationSound::Attention)
    }

    pub fn error_sound(&self) -> NotificationSound {
        self.sound_error.unwrap_or(NotificationSound::Error)
    }

    pub fn done_sound(&self) -> NotificationSound {
        self.sound_done.unwrap_or(NotificationSound::Success)
    }

    pub fn tab_activity_enabled(&self) -> bool {
        self.tab_activity.unwrap_or(true)
    }

    pub fn idle_in_activity_enabled(&self) -> bool {
        self.idle_in_activity.unwrap_or(true)
    }

    pub fn animate_blocked_tabs_enabled(&self) -> bool {
        self.animate_blocked_tabs.unwrap_or(true)
    }

    pub fn taskbar_badge_enabled(&self) -> bool {
        self.taskbar_badge.unwrap_or(true)
    }

    pub fn terminal_notifications_enabled(&self) -> bool {
        self.terminal_notifications.unwrap_or(true)
    }
}

impl PaneFlowConfig {
    pub fn system_notifications_enabled(&self) -> bool {
        self.notifications.system_notifications.unwrap_or_else(|| {
            self.agent_panel
                .as_ref()
                .and_then(|panel| panel.notify_when_agent_waiting)
                != Some(NotifyWhenAgentWaiting::Never)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: serde_json::Value) -> PaneFlowConfig {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn an_empty_block_turns_everything_on_with_the_default_sounds() {
        let notifications = NotificationsConfig::default();
        assert!(notifications.terminal_bell_enabled());
        assert!(notifications.idle_in_activity_enabled());
        assert!(notifications.taskbar_badge_enabled());
        assert_eq!(notifications.audible_volume(), 1.);
        assert_eq!(
            [
                notifications.working_sound(),
                notifications.blocked_sound(),
                notifications.error_sound(),
                notifications.done_sound(),
            ],
            [
                NotificationSound::Loading,
                NotificationSound::Attention,
                NotificationSound::Error,
                NotificationSound::Success,
            ]
        );
    }

    #[test]
    fn one_bad_value_keeps_the_rest_of_the_block() {
        let notifications = config(serde_json::json!({
            "notifications": {"sound_done": "trumpet", "volume": 0.5, "mute_all": "yes"}
        }))
        .notifications;
        assert_eq!(notifications.done_sound(), NotificationSound::Success);
        assert_eq!(notifications.audible_volume(), 0.5);
    }

    #[test]
    fn the_volume_stays_between_zero_and_one_and_muting_silences_it() {
        let volume = |volume| NotificationsConfig {
            volume: Some(volume),
            ..NotificationsConfig::default()
        };
        assert_eq!(volume(3.).volume(), 1.);
        assert_eq!(volume(-1.).volume(), 0.);
        assert_eq!(volume(f64::NAN).volume(), 1.);
        let muted = NotificationsConfig {
            mute_all: Some(true),
            ..volume(0.5)
        };
        assert_eq!(muted.audible_volume(), 0.);
        assert_eq!(muted.volume(), 0.5);
    }

    #[test]
    fn system_notifications_follow_the_retired_switch_until_the_new_one_is_set() {
        for (json, expected) in [
            (serde_json::json!({}), true),
            (serde_json::json!({"agent_panel": {}}), true),
            (
                serde_json::json!({"agent_panel": {"notify_when_agent_waiting": "Never"}}),
                false,
            ),
            (
                serde_json::json!({"agent_panel": {"notify_when_agent_waiting": "PrimaryScreen"}}),
                true,
            ),
            (
                serde_json::json!({
                    "agent_panel": {"notify_when_agent_waiting": "Never"},
                    "notifications": {"system_notifications": true}
                }),
                true,
            ),
        ] {
            assert_eq!(
                config(json.clone()).system_notifications_enabled(),
                expected,
                "{json}"
            );
        }
    }

    #[test]
    fn every_sound_is_written_under_its_wire_name() {
        for sound in NotificationSound::ALL {
            assert_eq!(serde_json::to_value(sound).unwrap(), sound.wire_str());
        }
    }
}
