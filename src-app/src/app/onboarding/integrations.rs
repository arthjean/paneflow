use gpui::Context;
use paneflow_agent_integrations::{IntegrationState, IntegrationStatus};

use crate::PaneFlowApp;
use crate::agent_launcher::TerminalAgent;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SkillState {
    Checking,
    NoAgent,
    Missing(Vec<&'static str>),
    Installed,
}

fn found(
    statuses: &[IntegrationStatus],
    installed: impl Fn(&str) -> bool,
) -> Vec<&IntegrationStatus> {
    statuses
        .iter()
        .filter(|status| {
            matches!(
                status.state,
                IntegrationState::Installed | IntegrationState::NotInstalled
            ) && installed(status.id)
        })
        .collect()
}

fn skill_state(
    statuses: Option<&[IntegrationStatus]>,
    installed: impl Fn(&str) -> bool,
) -> SkillState {
    let Some(statuses) = statuses else {
        return SkillState::Checking;
    };
    let found = found(statuses, installed);
    if found.is_empty() {
        return SkillState::NoAgent;
    }
    let missing: Vec<_> = found
        .iter()
        .filter(|status| status.state == IntegrationState::NotInstalled)
        .map(|status| status.slug)
        .collect();
    if missing.is_empty() {
        SkillState::Installed
    } else {
        SkillState::Missing(missing)
    }
}

#[cfg(test)]
thread_local! {
    static PRETENDED: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn on_this_machine(id: &str) -> bool {
    #[cfg(test)]
    if PRETENDED.with_borrow(|agents| !agents.is_empty()) {
        return PRETENDED.with_borrow(|agents| agents.contains(&id));
    }
    TerminalAgent::from_runtime_id(id).is_some_and(TerminalAgent::is_installed)
}

fn agents(count: usize) -> String {
    match count {
        1 => "1 agent".into(),
        _ => format!("{count} agents"),
    }
}

pub(super) fn detail(state: &SkillState, found: usize, installing: bool) -> String {
    match state {
        SkillState::Checking => "Looking for your agents".into(),
        SkillState::NoAgent => "Install one, then add the skill in Settings, Agents.".into(),
        SkillState::Missing(missing) if installing => {
            format!("Installing for {}", agents(missing.len()))
        }
        SkillState::Missing(missing) if missing.len() < found => {
            format!("Missing from {} of {found} agents", missing.len())
        }
        SkillState::Missing(_) => format!("Found {} on this computer", agents(found)),
        SkillState::Installed => format!("Ready in {}", agents(found)),
    }
}

impl PaneFlowApp {
    pub(super) fn onboarding_skill_state(&self) -> SkillState {
        skill_state(self.integration_status.as_deref(), on_this_machine)
    }

    pub(super) fn onboarding_skill_agents(&self) -> Vec<TerminalAgent> {
        found(
            self.integration_status.as_deref().unwrap_or_default(),
            on_this_machine,
        )
        .into_iter()
        .filter_map(|status| TerminalAgent::from_runtime_id(status.id))
        .collect()
    }

    pub(super) fn install_onboarding_skill(&mut self, cx: &mut Context<Self>) {
        let SkillState::Missing(slugs) = self.onboarding_skill_state() else {
            return;
        };
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        if walkthrough.installing {
            return;
        }
        walkthrough.installing = true;
        walkthrough.install_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (failed, statuses) = smol::unblock(move || {
                let failed = slugs
                    .into_iter()
                    .filter_map(|slug| {
                        crate::settings::tabs::agents::install_for(slug)
                            .err()
                            .inspect(|error| log::warn!("onboarding: {slug}: {error}"))
                    })
                    .next();
                (failed, paneflow_agent_integrations::list_integrations())
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.integration_status = Some(statuses);
                if let Some(walkthrough) = &mut this.onboarding.walkthrough {
                    walkthrough.installing = false;
                    walkthrough.install_error = failed;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
impl PaneFlowApp {
    pub(in crate::app) fn show_the_skill_for_test(
        &mut self,
        agents: &[(&'static str, bool)],
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        PRETENDED.set(match agents {
            [] => vec!["none"],
            agents => agents.iter().map(|(id, _)| *id).collect(),
        });
        self.integration_status = Some(
            agents
                .iter()
                .map(|(id, installed)| IntegrationStatus {
                    id,
                    slug: id,
                    label: id,
                    summary: "",
                    post_install_step: None,
                    state: if *installed {
                        IntegrationState::Installed
                    } else {
                        IntegrationState::NotInstalled
                    },
                    notes: Vec::new(),
                })
                .collect(),
        );
        let walkthrough = self.onboarding.walkthrough.as_mut().unwrap();
        walkthrough.install_error = error.map(String::from);
        cx.notify();
    }

    pub(in crate::app) fn skill_demo_is_split_for_test(&self, cx: &gpui::App) -> bool {
        let walkthrough = self.onboarding.walkthrough.as_ref().unwrap();
        walkthrough
            .demo
            .as_ref()
            .unwrap()
            .read(cx)
            .shows_the_split()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(slug: &'static str, state: IntegrationState) -> IntegrationStatus {
        IntegrationStatus {
            id: slug,
            slug,
            label: slug,
            summary: "",
            post_install_step: None,
            state,
            notes: Vec::new(),
        }
    }

    #[test]
    fn the_skill_is_offered_only_to_the_agents_on_this_machine_that_lack_it() {
        let statuses = [
            status("claude", IntegrationState::Installed),
            status("codex", IntegrationState::NotInstalled),
            status("vibe", IntegrationState::NotInstalled),
            status("aider", IntegrationState::DetectionOnly),
        ];
        let state = |found: &[&str]| skill_state(Some(&statuses), |id| found.contains(&id));
        assert_eq!(skill_state(None, |_| true), SkillState::Checking);
        assert_eq!(state(&["aider"]), SkillState::NoAgent);
        assert_eq!(state(&["claude", "aider"]), SkillState::Installed);
        assert_eq!(
            state(&["claude", "codex"]),
            SkillState::Missing(vec!["codex"])
        );
    }

    #[test]
    fn the_detail_counts_the_agents_it_speaks_of() {
        let missing = |count| SkillState::Missing(vec!["codex"; count]);
        for (state, found, installing, text) in [
            (missing(4), 4, false, "Found 4 agents on this computer"),
            (missing(1), 1, false, "Found 1 agent on this computer"),
            (missing(1), 3, false, "Missing from 1 of 3 agents"),
            (missing(1), 3, true, "Installing for 1 agent"),
            (SkillState::Installed, 2, false, "Ready in 2 agents"),
        ] {
            assert_eq!(detail(&state, found, installing), text);
        }
    }
}
