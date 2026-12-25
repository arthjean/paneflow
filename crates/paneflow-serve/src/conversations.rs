use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use paneflow_agent_config::{
    Runtime, RuntimeHookAdapter, SESSION_ID_PLACEHOLDER, runtime_by_id, runtime_resume,
};
use paneflow_config::schema::{AgentSessionRef, PaneFlowConfig};
use paneflow_layout::State;

const LONGEST_ID: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub surface: u64,
    pub command: String,
    pub folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotOpened {
    Waits(String),
    GivenUp(String),
}

impl From<String> for NotOpened {
    fn from(cause: String) -> Self {
        Self::Waits(cause)
    }
}

pub(crate) fn left_by_an_older_version(
    state: &State,
    config: &PaneFlowConfig,
) -> Vec<Conversation> {
    plan(state, config, Runtime::supports_current_platform)
}

pub(crate) fn may_start(config: &PaneFlowConfig) -> bool {
    config
        .agents
        .as_ref()
        .is_none_or(|agents| agents.resolved_restore_conversations())
}

fn plan(
    state: &State,
    config: &PaneFlowConfig,
    runs_here: impl Fn(&Runtime) -> bool,
) -> Vec<Conversation> {
    if !may_start(config) {
        return Vec::new();
    }
    let recorded: Vec<(u64, &AgentSessionRef, String)> = state
        .surfaces()
        .filter(|surface| surface.is_terminal())
        .filter_map(|surface| {
            let recorded = surface.definition.agent_session.as_ref()?;
            let command = command_of(recorded, config, &runs_here)?;
            Some((surface.id.get(), recorded, command))
        })
        .collect();
    let mut continued: HashMap<(&str, Option<&str>), usize> = HashMap::new();
    for (_, recorded, _) in &recorded {
        if recorded.continues_latest() {
            *continued
                .entry((&recorded.runtime, recorded.cwd.as_deref()))
                .or_default() += 1;
        }
    }
    let mut named = HashSet::new();
    recorded
        .iter()
        .filter(|(_, recorded, _)| {
            if recorded.continues_latest() {
                continued[&(recorded.runtime.as_str(), recorded.cwd.as_deref())] == 1
            } else {
                named.insert((recorded.runtime.as_str(), recorded.id.as_str()))
            }
        })
        .map(|(surface, recorded, command)| Conversation {
            surface: *surface,
            command: command.clone(),
            folder: recorded.cwd.clone(),
        })
        .collect()
}

fn command_of(
    recorded: &AgentSessionRef,
    config: &PaneFlowConfig,
    runs_here: impl Fn(&Runtime) -> bool,
) -> Option<String> {
    let runtime = runtime_by_id(&recorded.runtime).filter(|runtime| runs_here(runtime))?;
    let resume = runtime_resume(runtime.id)?;
    let argv = if recorded.continues_latest() {
        (runtime.integration.hook_adapter == RuntimeHookAdapter::None)
            .then_some(resume.continue_argv)
            .flatten()?
    } else {
        if !is_a_plain_id(&recorded.id)
            || !regex::Regex::new(resume.session_id_pattern)
                .is_ok_and(|pattern| pattern.is_match(&recorded.id))
        {
            log::warn!(
                "paneflow-serve: a saved conversation of {} is not opened again: its id is not valid",
                runtime.id
            );
            return None;
        }
        resume.session_argv
    };
    let words: Vec<&str> = argv
        .iter()
        .map(|word| match *word {
            SESSION_ID_PLACEHOLDER => recorded.id.as_str(),
            word => word,
        })
        .chain(config.agent_launch_flags(runtime.id))
        .collect();
    Some(words.join(" "))
}

fn is_a_plain_id(id: &str) -> bool {
    id.len() <= LONGEST_ID
        && id.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

#[derive(Clone, Default)]
pub(crate) struct Waiting(Arc<Mutex<BTreeMap<u64, Conversation>>>);

impl Waiting {
    pub(crate) fn of(conversations: Vec<Conversation>) -> Self {
        Self(Arc::new(Mutex::new(
            conversations
                .into_iter()
                .map(|conversation| (conversation.surface, conversation))
                .collect(),
        )))
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, Conversation>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn folder_for(&self, surface: u64) -> Option<String> {
        self.lock().get(&surface)?.folder.clone()
    }

    pub(crate) fn take(&self, surface: u64) -> Option<Conversation> {
        self.lock().remove(&surface)
    }

    pub(crate) fn put_back(&self, conversation: Conversation) {
        self.lock().insert(conversation.surface, conversation);
    }

    pub(crate) fn drop_all_but(&self, kept: &HashSet<u64>) -> Vec<u64> {
        let mut waiting = self.lock();
        let gone: Vec<u64> = waiting
            .keys()
            .filter(|surface| !kept.contains(surface))
            .copied()
            .collect();
        waiting.retain(|surface, _| kept.contains(surface));
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const CLAUDE: &str = "com.anthropic.claude-code";
    const CODEX: &str = "com.openai.codex";
    const FX: &str = "sh.fx.cli";
    const ONE: &str = "1570bc62-1832-49e2-b3aa-391808fc2081";
    const TWO: &str = "2570bc62-1832-49e2-b3aa-391808fc2082";

    fn planned(recorded: &[(&str, &str, &str)], config: Value) -> Vec<(String, Option<String>)> {
        let surfaces: Vec<Value> = recorded
            .iter()
            .map(|(runtime, id, folder)| {
                json!({"surface_type": "terminal", "agent_session": {"runtime": runtime, "id": id, "cwd": folder}})
            })
            .collect();
        let saved = serde_json::from_value(json!({
            "version": 2,
            "active_workspace": 0,
            "workspaces": [{"title": "one", "cwd": "/work", "tabs": [
                {"title": "tab", "layout": {"type": "pane", "surfaces": surfaces}}
            ]}],
        }))
        .unwrap();
        let config = serde_json::from_value(config).unwrap();
        plan(paneflow_layout::load(&saved).model.state(), &config, |_| {
            true
        })
        .into_iter()
        .map(|conversation| (conversation.command, conversation.folder))
        .collect()
    }

    fn commands(recorded: &[(&str, &str, &str)]) -> Vec<String> {
        planned(recorded, json!({}))
            .into_iter()
            .map(|(command, _)| command)
            .collect()
    }

    #[test]
    fn each_agent_comes_back_with_its_own_command_and_folder() {
        assert_eq!(
            planned(
                &[(CLAUDE, ONE, "/a"), (CODEX, TWO, "/b"), (FX, "", "/c")],
                json!({"claude_code_bypass_permissions": true})
            ),
            [
                (
                    format!("claude --resume {ONE} --permission-mode bypassPermissions"),
                    Some("/a".into())
                ),
                (
                    format!("codex -c check_for_update_on_startup=false resume {TWO}"),
                    Some("/b".into())
                ),
                ("fx --continue".into(), Some("/c".into())),
            ]
        );
    }

    #[test]
    fn nothing_comes_back_when_the_setting_is_off() {
        assert!(
            planned(
                &[(CLAUDE, ONE, "/a"), (FX, "", "/c")],
                json!({"agents": {"restore_conversations": false}})
            )
            .is_empty()
        );
    }

    #[test]
    fn an_id_that_is_not_the_one_of_the_agent_is_never_typed() {
        for id in [
            "",
            "last",
            "--last",
            "1570bc62-1832-49e2-b3aa-391808fc2081; rm -rf ~",
            "1570bc62-1832-49e2-b3aa-391808fc2081\n",
            "../1570bc62",
        ] {
            assert!(commands(&[(CLAUDE, id, "/a")]).is_empty(), "{id:?}");
        }
        assert!(commands(&[("com.example.unknown", ONE, "/a")]).is_empty());
    }

    #[test]
    fn a_conversation_two_panes_would_share_comes_back_at_most_once() {
        assert!(commands(&[(FX, "", "/same"), (FX, "", "/same")]).is_empty());
        assert_eq!(
            commands(&[(FX, "", "/one"), (FX, "", "/two")]),
            ["fx --continue", "fx --continue"]
        );
        assert_eq!(
            commands(&[
                (CLAUDE, ONE, "/a"),
                (CLAUDE, ONE, "/b"),
                (CLAUDE, TWO, "/a")
            ]),
            [
                format!("claude --resume {ONE}"),
                format!("claude --resume {TWO}")
            ]
        );
    }
}
