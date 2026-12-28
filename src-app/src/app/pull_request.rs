use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Context, Hsla, Rgba};

use crate::PaneFlowApp;

const TTL: Duration = Duration::from_secs(300);
const DEADLINE: Duration = Duration::from_secs(15);
const STDOUT_CAP: u64 = 256 * 1024;
const GH_RETRY_AFTER: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrState {
    Draft,
    Open,
    Merged,
    Closed,
}

impl PrState {
    pub(crate) fn wire_str(self) -> &'static str {
        match self {
            PrState::Draft => "draft",
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "draft" => Some(PrState::Draft),
            "open" => Some(PrState::Open),
            "merged" => Some(PrState::Merged),
            "closed" => Some(PrState::Closed),
            _ => None,
        }
    }

    pub(crate) fn rank(self) -> u8 {
        match self {
            PrState::Open => 3,
            PrState::Draft => 2,
            PrState::Merged => 1,
            PrState::Closed => 0,
        }
    }

    pub(crate) fn color(self, ui: crate::theme::ColorPalette) -> Hsla {
        let light = ui.surface_color.l > 0.5;
        let hex = match (self, light) {
            (PrState::Open, true) => 0x1a7f37,
            (PrState::Open, false) => 0x3fb950,
            (PrState::Draft, true) => 0x59636e,
            (PrState::Draft, false) => 0x9198a1,
            (PrState::Merged, true) => 0x8250df,
            (PrState::Merged, false) => 0xab7df8,
            (PrState::Closed, true) => 0xcf222e,
            (PrState::Closed, false) => 0xf85149,
        };
        Hsla::from(Rgba {
            r: ((hex >> 16) & 0xFF) as f32 / 255.0,
            g: ((hex >> 8) & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a: 1.0,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub number: u64,
    pub state: PrState,
}

struct Cached {
    value: Option<PullRequest>,
    at: Instant,
    seeded: bool,
}

struct GhBackoff {
    since: Instant,
    branches: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct PrStates {
    entries: HashMap<(String, String), Cached>,
    inflight: HashSet<(String, String)>,
    unavailable: HashMap<String, GhBackoff>,
    refusals: HashMap<String, String>,
}

impl PrStates {
    fn key(repo_root: &str, branch: &str) -> (String, String) {
        (repo_root.to_string(), branch.to_string())
    }

    pub(crate) fn get(&self, repo_root: &str, branch: &str) -> Option<PullRequest> {
        self.entries
            .get(&Self::key(repo_root, branch))
            .and_then(|cached| cached.value)
    }

    fn is_stale(&self, repo_root: &str, branch: &str) -> bool {
        self.is_stale_at(repo_root, branch, Instant::now())
    }

    fn is_stale_at(&self, repo_root: &str, branch: &str, now: Instant) -> bool {
        if self.unavailable.get(repo_root).is_some_and(|backoff| {
            now.duration_since(backoff.since) < GH_RETRY_AFTER && backoff.branches.contains(branch)
        }) {
            return false;
        }
        let key = Self::key(repo_root, branch);
        if self.inflight.contains(&key) {
            return false;
        }
        self.entries
            .get(&key)
            .is_none_or(|cached| cached.seeded || cached.at.elapsed() > TTL)
    }

    pub(crate) fn seed(&mut self, repo_root: &str, branch: &str, value: PullRequest) {
        let key = Self::key(repo_root, branch);
        if self.entries.contains_key(&key) {
            return;
        }
        self.entries.insert(
            key,
            Cached {
                value: Some(value),
                at: Instant::now(),
                seeded: true,
            },
        );
    }

    fn store(&mut self, repo_root: &str, branch: &str, value: Option<PullRequest>) -> bool {
        let key = Self::key(repo_root, branch);
        self.inflight.remove(&key);
        self.unavailable.remove(repo_root);
        self.refusals.remove(repo_root);
        let changed = self.entries.get(&key).map(|c| c.value) != Some(value);
        self.entries.insert(
            key,
            Cached {
                value,
                at: Instant::now(),
                seeded: false,
            },
        );
        changed
    }

    fn is_a_new_refusal(&mut self, repo_root: &str, why: &str) -> bool {
        let told = self.refusals.insert(repo_root.to_string(), why.to_string());
        told.as_deref() != Some(why)
    }

    fn mark_unavailable(&mut self, repo_root: &str, branch: &str) {
        self.mark_unavailable_at(repo_root, branch, Instant::now());
    }

    fn mark_unavailable_at(&mut self, repo_root: &str, branch: &str, now: Instant) {
        self.inflight.remove(&Self::key(repo_root, branch));
        let backoff = self
            .unavailable
            .entry(repo_root.to_string())
            .or_insert_with(|| GhBackoff {
                since: now,
                branches: HashSet::new(),
            });
        if now.duration_since(backoff.since) >= GH_RETRY_AFTER {
            backoff.since = now;
            backoff.branches.clear();
        }
        backoff.branches.insert(branch.to_string());
    }
}

#[derive(Debug, PartialEq, Eq)]
enum NoAnswer {
    Refused(String),
    Failed,
}

type ProbeTarget = (std::path::PathBuf, String, Vec<(String, String)>);

fn lookup(
    repo_root: &std::path::Path,
    branch: &str,
    space_env: &[(String, String)],
) -> Result<Option<PullRequest>, NoAnswer> {
    let cmd = pr_list_command(repo_root, branch, space_env);
    let (cmd, _kept) = paneflow_git::command::launch_where_a_pane_may_write(cmd, repo_root)
        .map_err(|error| {
            log::warn!("pull requests of {}: {error}", repo_root.display());
            NoAnswer::Refused(error)
        })?;
    let out = paneflow_process::run_with_timeout(cmd, DEADLINE, STDOUT_CAP)
        .map_err(|_| NoAnswer::Failed)?;
    if !out.status.success() {
        log::debug!(
            "gh pr list failed in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return Err(NoAnswer::Failed);
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|_| NoAnswer::Failed)?;
    Ok(pick(parsed.as_array().map_or(&[], Vec::as_slice)))
}

fn pr_list_command(
    repo_root: &std::path::Path,
    branch: &str,
    space_env: &[(String, String)],
) -> std::process::Command {
    let mut cmd = std::process::Command::new("gh");
    cmd.current_dir(repo_root)
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "all",
            "--json",
            "number,state,isDraft",
            "--limit",
            "10",
        ])
        .env("GH_PAGER", "")
        .env("NO_COLOR", "1")
        .envs(space_env.iter().map(|(key, value)| (key, value)));
    cmd
}

fn pick(rows: &[serde_json::Value]) -> Option<PullRequest> {
    rows.iter()
        .filter_map(|row| {
            let number = row.get("number")?.as_u64()?;
            let draft = row.get("isDraft").and_then(serde_json::Value::as_bool) == Some(true);
            let state = match row.get("state")?.as_str()? {
                "OPEN" if draft => PrState::Draft,
                "OPEN" => PrState::Open,
                "MERGED" => PrState::Merged,
                "CLOSED" => PrState::Closed,
                _ => return None,
            };
            Some(PullRequest { number, state })
        })
        .max_by_key(|pr| (pr.state.rank(), pr.number))
}

fn refusal_shown(repo_root: &std::path::Path, why: &str) -> String {
    let name = repo_root.file_name().unwrap_or(repo_root.as_os_str());
    format!(
        "Pull requests of {} are not shown. {why}",
        name.to_string_lossy()
    )
}

impl PaneFlowApp {
    pub(crate) fn pull_request_for(
        &self,
        repo_root: &std::path::Path,
        branch: &str,
    ) -> Option<PullRequest> {
        self.pr_states.get(&repo_root.to_string_lossy(), branch)
    }

    fn pr_probe_targets(&self) -> Vec<ProbeTarget> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for ws in &self.workspaces {
            let Some(repo_root) = ws.repo_root.clone() else {
                continue;
            };
            let space_env =
                crate::space_env::subprocess_env(&self.cached_config, ws.space.as_ref());
            let mut push = |branch: &str, out: &mut Vec<_>| {
                if branch.is_empty() {
                    return;
                }
                if seen.insert((repo_root.clone(), branch.to_string())) {
                    out.push((repo_root.clone(), branch.to_string(), space_env.clone()));
                }
            };
            if ws.is_git_repo {
                push(&ws.git_branch, &mut out);
            }
            for tab in ws.tabs() {
                if let Some(git) = self.tab_checkout_git(tab) {
                    push(&git.branch.clone(), &mut out);
                }
            }
        }
        out
    }

    pub(crate) fn refresh_pull_requests(&mut self, cx: &mut Context<Self>) {
        if !self.cached_config.sidebar_show.pr_enabled() {
            return;
        }
        let stale: Vec<ProbeTarget> = self
            .pr_probe_targets()
            .into_iter()
            .filter(|(repo_root, branch, _)| {
                self.pr_states
                    .is_stale(&repo_root.to_string_lossy(), branch)
            })
            .collect();
        for (repo_root, branch, space_env) in stale {
            self.pr_states
                .inflight
                .insert(PrStates::key(&repo_root.to_string_lossy(), &branch));
            cx.spawn(
                async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                    let read = smol::unblock({
                        let repo_root = repo_root.clone();
                        let branch = branch.clone();
                        move || lookup(&repo_root, &branch, &space_env)
                    })
                    .await;
                    let _ = cx.update(|cx| {
                        this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                            let key = repo_root.to_string_lossy();
                            match read {
                                Ok(value) => {
                                    if app.pr_states.store(&key, &branch, value) {
                                        cx.notify();
                                    }
                                }
                                Err(no_answer) => {
                                    app.pr_states.mark_unavailable(&key, &branch);
                                    if let NoAnswer::Refused(why) = no_answer
                                        && app.pr_states.is_a_new_refusal(&key, &why)
                                    {
                                        app.push_toast(
                                            refusal_shown(&repo_root, &why),
                                            Vec::new(),
                                            crate::app::constants::NOTICE_HOLD_MS * 2,
                                            cx,
                                        );
                                    }
                                }
                            }
                        })
                    });
                },
            )
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PrState, pick};

    fn command_env(command: &std::process::Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn the_pr_lookup_runs_gh_under_the_workspace_space_allowlist() {
        const GH_DIR: &str = if cfg!(windows) {
            r"C:\work\gh"
        } else {
            "/work/gh"
        };
        let mut config = paneflow_config::schema::PaneFlowConfig::default();
        let work = paneflow_config::schema::SpaceId::new();
        config.spaces.push(paneflow_config::schema::SpaceConfig {
            id: work.clone(),
            name: "Work".to_string(),
            color: None,
            avatar: None,
            env: [("GH_CONFIG_DIR", GH_DIR), ("NOT_ALLOWLISTED", "leak")]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        });
        let space_env = crate::space_env::subprocess_env(&config, Some(&work));
        let env = command_env(&super::pr_list_command(
            std::path::Path::new("/repo"),
            "main",
            &space_env,
        ));
        assert!(env.contains(&("GH_CONFIG_DIR".to_string(), Some(GH_DIR.to_string()))));
        assert!(env.iter().all(|(key, _)| key != "NOT_ALLOWLISTED"));

        let default_env = command_env(&super::pr_list_command(
            std::path::Path::new("/repo"),
            "main",
            &crate::space_env::subprocess_env(&config, None),
        ));
        assert_eq!(
            default_env,
            vec![
                ("GH_PAGER".to_string(), Some(String::new())),
                ("NO_COLOR".to_string(), Some("1".to_string())),
            ],
            "the default space runs gh with exactly today's env"
        );
    }

    fn row(number: u64, state: &str, draft: bool) -> serde_json::Value {
        serde_json::json!({ "number": number, "state": state, "isDraft": draft })
    }

    #[test]
    fn a_seeded_entry_answers_at_once_and_is_refreshed_on_the_first_pass() {
        let mut states = super::PrStates::default();
        let seeded = super::PullRequest {
            number: 46,
            state: PrState::Open,
        };
        states.seed("/repo", "feat/parser", seeded);
        assert_eq!(states.get("/repo", "feat/parser"), Some(seeded));
        assert!(
            states.is_stale("/repo", "feat/parser"),
            "a value restored from the session file is shown, then re-read"
        );
        states.store("/repo", "feat/parser", None);
        assert_eq!(states.get("/repo", "feat/parser"), None);
        assert!(!states.is_stale("/repo", "feat/parser"));

        states.seed("/repo", "feat/parser", seeded);
        assert_eq!(
            states.get("/repo", "feat/parser"),
            None,
            "a seed never overwrites a live answer"
        );
        assert_eq!(
            PrState::from_wire(PrState::Merged.wire_str()),
            Some(PrState::Merged)
        );
        assert_eq!(PrState::from_wire("weird"), None);
    }

    #[test]
    fn a_gh_failure_backs_off_ten_minutes_instead_of_until_restart() {
        let mut states = super::PrStates::default();
        let failed = std::time::Instant::now();
        states.mark_unavailable_at("/repo", "main", failed);
        assert!(!states.is_stale_at("/repo", "main", failed));
        assert!(!states.is_stale_at(
            "/repo",
            "main",
            failed + std::time::Duration::from_secs(599)
        ));
        assert!(
            states.is_stale_at("/repo", "main", failed + super::GH_RETRY_AFTER),
            "the repository is probed again once the backoff ends"
        );
        assert!(
            states.is_stale_at("/repo", "feat/new", failed),
            "a branch change lifts the backoff"
        );
        states.store("/repo", "feat/new", None);
        assert!(
            states.is_stale_at("/repo", "other", failed),
            "a success lifts the backoff for the whole repository"
        );
        states.entries.clear();
        assert!(states.is_stale_at("/repo", "main", failed));
    }

    #[test]
    fn a_refusal_is_shown_once_until_an_answer_comes() {
        let mut states = super::PrStates::default();
        assert!(states.is_a_new_refusal("/repo", "a pane"));
        assert!(!states.is_a_new_refusal("/repo", "a pane"));
        assert!(states.is_a_new_refusal("/repo", "another pane"));
        states.store("/repo", "main", None);
        assert!(states.is_a_new_refusal("/repo", "another pane"));
        assert_eq!(
            super::refusal_shown(std::path::Path::new("/work/repo"), "Why."),
            "Pull requests of repo are not shown. Why."
        );
    }

    #[test]
    fn an_open_pull_request_outranks_a_closed_attempt() {
        let picked = pick(&[row(12, "OPEN", false), row(40, "CLOSED", false)]).unwrap();
        assert_eq!(picked.number, 12);
        assert_eq!(picked.state, PrState::Open);
    }

    #[test]
    fn a_draft_is_its_own_state_and_the_newest_wins_a_tie() {
        assert_eq!(pick(&[row(3, "OPEN", true)]).unwrap().state, PrState::Draft);
        let picked = pick(&[row(7, "MERGED", false), row(9, "MERGED", false)]).unwrap();
        assert_eq!(picked.number, 9, "the most recent of equals is the answer");
    }

    #[test]
    fn no_rows_is_an_answer_and_junk_is_not_a_crash() {
        assert!(pick(&[]).is_none());
        assert!(pick(&[serde_json::json!({ "number": 1 })]).is_none());
        assert!(pick(&[row(1, "SOMETHING_NEW", false)]).is_none());
    }
}
