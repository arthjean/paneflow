use std::collections::BTreeMap;
use std::path::{MAIN_SEPARATOR, Path};

use paneflow_agent_config::usage::accounts::{
    OriginKind, UsageAccount, UsageAgent, account_dir_key,
};
use paneflow_agent_config::usage::model::{
    UsageLevel, WindowReading, WindowState, clock_text, reset_text,
};
use paneflow_agent_config::usage::status_line::StatusLineState;
use paneflow_serve::usage::plans::{AccountPlan, PlanState};

use crate::settings::private_text::is_private;

pub(crate) const FILTER_MIN_WIDTH: f32 = 120.;
pub(crate) const CAPSULE_FULL_WIDTH: f32 = 75.;
const FOOTER_BUTTON_WIDTH: f32 = crate::app::sidebar_actions_menu::SIDEBAR_FOOTER_HEIGHT;
const FOOTER_GAP: f32 = crate::app::sidebar_actions_menu::SIDEBAR_FOOTER_GAP;
const BUBBLE_LIST_MAX_HEIGHT: f32 = 420.;
const BUBBLE_LIST_MIN_HEIGHT: f32 = 120.;
const BUBBLE_VIEWPORT_RESERVE: f32 = 200.;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InventoryEntry {
    pub(crate) account: UsageAccount,
    pub(crate) status_line: StatusLineState,
}

pub(crate) struct UsageInputs<'a> {
    pub(crate) inventory: &'a [InventoryEntry],
    pub(crate) plans: &'a [AccountPlan],
    pub(crate) agents: Option<&'a [String]>,
    pub(crate) active_space: Option<&'a str>,
    pub(crate) defaults: &'a DefaultAccounts,
    pub(crate) home: Option<&'a Path>,
    pub(crate) now_ms: u64,
    pub(crate) utc_offset_secs: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UsageView {
    pub(crate) capsule: CapsuleView,
    pub(crate) blocks: Vec<AccountBlock>,
    pub(crate) updated: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CapsuleView {
    Binding {
        fraction: f64,
        level: UsageLevel,
        percent: String,
        accessible: String,
        tooltip: String,
    },
    NoData,
}

impl CapsuleView {
    pub(crate) fn accessible_name(&self) -> String {
        match self {
            Self::Binding { accessible, .. } => accessible.clone(),
            Self::NoData => NO_DATA_TOOLTIP.to_string(),
        }
    }

    pub(crate) fn tooltip(&self) -> String {
        match self {
            Self::Binding { tooltip, .. } => tooltip.clone(),
            Self::NoData => NO_DATA_TOOLTIP.to_string(),
        }
    }
}

const NO_DATA_TOOLTIP: &str = "Plan usage: no data yet";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AccountBlock {
    pub(crate) agent: UsageAgent,
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) sibling_name: Option<String>,
    pub(crate) body: BlockBody,
}

impl AccountBlock {
    pub(crate) fn heading(&self) -> String {
        let agent = self.agent.display_name();
        match &self.sibling_name {
            Some(name) => format!("{agent} · {name}"),
            None => agent.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BlockBody {
    Windows(Vec<WindowRow>),
    Message(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WindowRow {
    pub(crate) label: &'static str,
    pub(crate) fraction: f64,
    pub(crate) level: UsageLevel,
    pub(crate) percent: String,
    pub(crate) reset: String,
    pub(crate) resets: Option<String>,
}

struct Row<'a> {
    agent: UsageAgent,
    key: String,
    label: String,
    sibling_name: Option<String>,
    dir: String,
    api_billing: bool,
    status_line: StatusLineState,
    active: bool,
    plan: Option<&'a AccountPlan>,
}

struct Built {
    block: AccountBlock,
    active: bool,
    readings: Vec<WindowReading>,
    observed_at_ms: Option<u64>,
}

pub(crate) type ProbeAttempts = BTreeMap<(UsageAgent, String), u64>;

pub(crate) fn probe_key(account: &UsageAccount) -> (UsageAgent, String) {
    (account.agent, account_dir_key(&account.config_dir))
}

pub(crate) fn agent_shown(agents: Option<&[String]>, agent: UsageAgent) -> bool {
    agent.reports_usage()
        && agents.is_none_or(|agents| agents.iter().any(|slug| slug == agent.runtime_slug()))
}

pub(crate) fn toggled_agents(agents: Option<&[String]>, agent: UsageAgent) -> Option<Vec<String>> {
    let next: Vec<String> = UsageAgent::METERED
        .into_iter()
        .filter(|candidate| agent_shown(agents, *candidate) != (*candidate == agent))
        .map(|candidate| candidate.runtime_slug().to_string())
        .collect();
    (next.len() < UsageAgent::METERED.len()).then_some(next)
}

pub(crate) struct StaleInputs<'a> {
    pub(crate) inventory: &'a [InventoryEntry],
    pub(crate) plans: &'a [AccountPlan],
    pub(crate) agents: Option<&'a [String]>,
    pub(crate) attempts: &'a ProbeAttempts,
    pub(crate) now_ms: u64,
    pub(crate) max_age_ms: u64,
}

pub(crate) fn stale_accounts(inputs: &StaleInputs<'_>) -> Vec<InventoryEntry> {
    inputs
        .inventory
        .iter()
        .filter(|entry| {
            !entry.account.api_billing && agent_shown(inputs.agents, entry.account.agent)
        })
        .filter(|entry| {
            let key = probe_key(&entry.account);
            let observed = inputs
                .plans
                .iter()
                .filter(|plan| {
                    plan.agent == key.0.runtime_slug()
                        && account_dir_key(Path::new(&plan.config_dir)) == key.1
                })
                .map(|plan| plan.received_at_ms.unwrap_or(plan.updated_at_ms))
                .max();
            observed
                .max(inputs.attempts.get(&key).copied())
                .is_none_or(|latest| inputs.now_ms.saturating_sub(latest) >= inputs.max_age_ms)
        })
        .cloned()
        .collect()
}

pub(crate) fn usage_view(inputs: &UsageInputs<'_>) -> Option<UsageView> {
    let rows = ordered_rows(inputs);
    if rows.is_empty() {
        return None;
    }
    let now = inputs.now_ms / 1000;
    let built: Vec<Built> = rows
        .into_iter()
        .map(|row| build(row, now, inputs.utc_offset_secs))
        .collect();
    let capsule = capsule(&built);
    let updated = built
        .iter()
        .filter_map(|built| built.observed_at_ms)
        .min()
        .map(|oldest| format!("Updated {}", age_text(inputs.now_ms.saturating_sub(oldest))));
    Some(UsageView {
        capsule,
        blocks: built.into_iter().map(|built| built.block).collect(),
        updated,
    })
}

fn in_space(space: Option<&str>, account: &UsageAccount) -> bool {
    space.is_some_and(|space| {
        account
            .origins
            .iter()
            .any(|origin| origin.kind == OriginKind::Space && origin.name == space)
    })
}

pub(crate) type DefaultAccounts = [(UsageAgent, String)];

fn in_use(
    space_has_accounts: bool,
    space: Option<&str>,
    defaults: &DefaultAccounts,
    account: &UsageAccount,
) -> bool {
    if space_has_accounts {
        return in_space(space, account);
    }
    match defaults.iter().find(|(agent, _)| *agent == account.agent) {
        Some((_, key)) => account_dir_key(&account.config_dir) == *key,
        None => account
            .origins
            .iter()
            .any(|origin| origin.kind == OriginKind::Default),
    }
}

fn plan_for<'a>(
    plans: &'a [AccountPlan],
    agent: UsageAgent,
    dir: &Path,
) -> Option<&'a AccountPlan> {
    let key = account_dir_key(dir);
    plans.iter().find(|plan| {
        plan.agent == agent.runtime_slug() && account_dir_key(Path::new(&plan.config_dir)) == key
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgentAccountRow {
    pub(crate) key: String,
    pub(crate) dir: std::path::PathBuf,
    pub(crate) profile: Option<String>,
    pub(crate) is_default: bool,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) source: Option<String>,
    pub(crate) in_use: bool,
    pub(crate) needs_sign_in: bool,
    pub(crate) api_billing: bool,
    pub(crate) meters: Vec<AccountMeter>,
    pub(crate) resets: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AccountMeter {
    pub(crate) label: &'static str,
    pub(crate) fraction: f64,
    pub(crate) level: UsageLevel,
    pub(crate) percent: String,
}

pub(crate) struct AgentAccountInputs<'a> {
    pub(crate) inventory: &'a [InventoryEntry],
    pub(crate) plans: &'a [AccountPlan],
    pub(crate) attempts: &'a ProbeAttempts,
    pub(crate) active_space: Option<&'a str>,
    pub(crate) defaults: &'a DefaultAccounts,
    pub(crate) now_ms: u64,
    pub(crate) utc_offset_secs: i32,
}

pub(crate) fn agent_account_rows(
    inputs: &AgentAccountInputs<'_>,
    agent: UsageAgent,
) -> Vec<AgentAccountRow> {
    let accounts: Vec<&UsageAccount> = inputs
        .inventory
        .iter()
        .map(|entry| &entry.account)
        .filter(|account| account.agent == agent)
        .collect();
    let space_has_accounts = accounts
        .iter()
        .any(|account| in_space(inputs.active_space, account));
    let now = inputs.now_ms / 1000;
    let mut rows: Vec<AgentAccountRow> = accounts
        .into_iter()
        .map(|account| {
            let plan = plan_for(inputs.plans, agent, &account.config_dir);
            let email = plan
                .and_then(|plan| plan.email.clone())
                .or_else(|| account.label.contains('@').then(|| account.label.clone()));
            let signed_in = email.is_some() || plan.is_some_and(|plan| plan.plan.is_some());
            let (title, source) = match email {
                Some(email) => {
                    let source = origin_text(account, &email);
                    (email, source)
                }
                None => (origin_names(account), None),
            };
            let checked = inputs.attempts.contains_key(&probe_key(account)) || plan.is_some();
            let detail = if account.api_billing {
                "Billed through an API key".to_string()
            } else if let Some(name) = plan.and_then(|plan| plan.plan.clone()) {
                name
            } else if signed_in {
                "Signed in".to_string()
            } else if checked {
                "Not signed in".to_string()
            } else {
                "Checking the account…".to_string()
            };
            let mut readings: Vec<WindowReading> = plan
                .filter(|_| !account.api_billing)
                .into_iter()
                .flat_map(|plan| plan.primary.iter().chain(plan.secondary.iter()))
                .map(|stored| stored.window().read(now))
                .collect();
            readings.sort_by_key(|reading| reading.label);
            let resets = (!readings.is_empty()).then(|| {
                readings
                    .iter()
                    .map(|reading| {
                        format!(
                            "{} resets {}",
                            reading.label.as_str(),
                            reset_text(reading.resets_at, now, inputs.utc_offset_secs)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            });
            AgentAccountRow {
                key: account_dir_key(&account.config_dir),
                dir: account.config_dir.clone(),
                profile: account
                    .origins
                    .iter()
                    .find(|origin| origin.kind == OriginKind::Profile)
                    .map(|origin| origin.name.clone()),
                is_default: account
                    .origins
                    .iter()
                    .any(|origin| origin.kind == OriginKind::Default),
                title,
                detail,
                source,
                in_use: in_use(
                    space_has_accounts,
                    inputs.active_space,
                    inputs.defaults,
                    account,
                ),
                needs_sign_in: checked && !signed_in && !account.api_billing,
                api_billing: account.api_billing,
                meters: readings
                    .iter()
                    .map(|reading| AccountMeter {
                        label: reading.label.as_str(),
                        fraction: reading.fraction,
                        level: reading.level,
                        percent: percent_text(reading.fraction),
                    })
                    .collect(),
                resets,
            }
        })
        .collect();
    rows.sort_by_key(|row| !row.in_use);
    rows
}

fn origin_text(account: &UsageAccount, title: &str) -> Option<String> {
    let text = account
        .origins
        .iter()
        .filter(|origin| origin.kind == OriginKind::Default || origin.name != title)
        .map(|origin| match origin.kind {
            OriginKind::Default => "Default".to_string(),
            OriginKind::Profile => format!("Profile {}", origin.name),
            OriginKind::Space => format!("Space {}", origin.name),
        })
        .collect::<Vec<_>>()
        .join(", ");
    (!text.is_empty()).then_some(text)
}

fn origin_names(account: &UsageAccount) -> String {
    paneflow_agent_config::usage::accounts::origin_list(
        account.origins.iter().map(|origin| origin.name.as_str()),
    )
}

fn sibling_name(account: &UsageAccount, dir: &str) -> Option<String> {
    let public: Vec<&str> = account
        .origins
        .iter()
        .map(|origin| origin.name.as_str())
        .filter(|name| !is_private(name))
        .collect();
    if public.is_empty() {
        return (!is_private(dir)).then(|| dir.to_string());
    }
    Some(paneflow_agent_config::usage::accounts::origin_list(public))
}

fn ordered_rows<'a>(inputs: &UsageInputs<'a>) -> Vec<Row<'a>> {
    let shown = |agent: UsageAgent| agent_shown(inputs.agents, agent);
    let space_has_accounts = inputs
        .inventory
        .iter()
        .any(|entry| shown(entry.account.agent) && in_space(inputs.active_space, &entry.account));
    let active = |account: &UsageAccount| {
        in_use(
            space_has_accounts,
            inputs.active_space,
            inputs.defaults,
            account,
        )
    };
    let plan_for = |agent: UsageAgent, dir: &Path| plan_for(inputs.plans, agent, dir);
    let mut rows: Vec<Row<'a>> = inputs
        .inventory
        .iter()
        .filter(|entry| shown(entry.account.agent))
        .map(|entry| {
            let dir = display_dir(&entry.account.config_dir, inputs.home);
            Row {
                agent: entry.account.agent,
                key: account_dir_key(&entry.account.config_dir),
                label: entry.account.label.clone(),
                sibling_name: sibling_name(&entry.account, &dir),
                dir,
                api_billing: entry.account.api_billing,
                status_line: entry.status_line,
                active: active(&entry.account),
                plan: plan_for(entry.account.agent, &entry.account.config_dir),
            }
        })
        .collect();
    for plan in inputs.plans {
        let Some(agent) = UsageAgent::for_runtime_slug(&plan.agent).filter(|agent| shown(*agent))
        else {
            continue;
        };
        let dir = Path::new(&plan.config_dir);
        let known = inputs.inventory.iter().any(|entry| {
            entry.account.agent == agent
                && account_dir_key(&entry.account.config_dir) == account_dir_key(dir)
        });
        if !known {
            let shown = display_dir(dir, inputs.home);
            rows.push(Row {
                agent,
                key: account_dir_key(dir),
                label: shown.clone(),
                sibling_name: (!is_private(&shown)).then(|| shown.clone()),
                dir: shown,
                api_billing: false,
                status_line: StatusLineState::Missing,
                active: false,
                plan: Some(plan),
            });
        }
    }
    let (mut ordered, others): (Vec<Row<'a>>, Vec<Row<'a>>) =
        rows.into_iter().partition(|row| row.active);
    ordered.extend(others);
    let agents: Vec<UsageAgent> = ordered.iter().map(|row| row.agent).collect();
    for row in &mut ordered {
        if agents.iter().filter(|agent| **agent == row.agent).count() < 2 {
            row.sibling_name = None;
        }
    }
    ordered
}

fn build(row: Row<'_>, now: u64, offset: i32) -> Built {
    let label = row
        .plan
        .and_then(|plan| plan.email.clone())
        .unwrap_or_else(|| row.label.clone());
    let block = |body: BlockBody| AccountBlock {
        agent: row.agent,
        key: row.key.clone(),
        label: label.clone(),
        sibling_name: row.sibling_name.clone(),
        body,
    };
    let message = |text: String| Built {
        block: block(BlockBody::Message(text)),
        active: row.active,
        readings: Vec::new(),
        observed_at_ms: None,
    };
    if row.api_billing {
        return message("Billed through an API key. This account has no plan limits.".into());
    }
    let plan = row.plan;
    if plan.is_some_and(|plan| plan.state == PlanState::NoLimitsReported) {
        return message("Claude Code reports no plan limits for this account.".into());
    }
    let mut readings: Vec<WindowReading> = plan
        .into_iter()
        .flat_map(|plan| plan.primary.iter().chain(plan.secondary.iter()))
        .map(|stored| stored.window().read(now))
        .collect();
    readings.sort_by_key(|reading| reading.label);
    let relay_unavailable = matches!(
        row.status_line,
        StatusLineState::HooksDisabled | StatusLineState::ForeignStatusLine
    );
    if readings.is_empty() && row.agent == UsageAgent::ClaudeCode && relay_unavailable {
        return message(format!(
            "Claude Code has not reported plan limits for {} yet. Check that it is installed and signed in for this folder, then reopen this panel.",
            row.dir
        ));
    }
    if readings.is_empty() {
        return message(match row.agent {
            UsageAgent::ClaudeCode => "No plan data yet. Send a message to Claude Code in a Paneflow pane to load your limits.".into(),
            UsageAgent::Codex => "No plan data yet. Finish a Codex turn in a Paneflow pane to load your limits.".into(),
            UsageAgent::Grok => "Grok does not report plan limits outside its own interface.".into(),
        });
    }
    let rows = readings
        .iter()
        .map(|reading| window_row(reading, now, offset))
        .collect();
    Built {
        block: block(BlockBody::Windows(rows)),
        active: row.active,
        readings,
        observed_at_ms: plan.map(|plan| plan.received_at_ms.unwrap_or(plan.updated_at_ms)),
    }
}

fn window_row(reading: &WindowReading, now: u64, offset: i32) -> WindowRow {
    let resets = (reading.state != WindowState::ResetSinceSnapshot)
        .then(|| reset_text(reading.resets_at, now, offset));
    let reset = match &resets {
        Some(resets) => format!("Resets {resets}"),
        None => format!(
            "Reset at {}. Updates at your next message.",
            clock_text(reading.resets_at, offset)
        ),
    };
    WindowRow {
        label: reading.label.as_str(),
        fraction: reading.fraction,
        level: reading.level,
        percent: percent_text(reading.fraction),
        reset,
        resets,
    }
}

fn capsule(built: &[Built]) -> CapsuleView {
    let mut binding: Option<(&Built, &WindowReading)> = None;
    for candidate in built.iter().filter(|built| built.active) {
        for reading in &candidate.readings {
            let wins = binding.is_none_or(|(_, best)| {
                reading.fraction > best.fraction
                    || (reading.fraction == best.fraction && reading.label > best.label)
            });
            if wins {
                binding = Some((candidate, reading));
            }
        }
    }
    let Some((owner, reading)) = binding else {
        return CapsuleView::NoData;
    };
    let percent = percent_text(reading.fraction);
    let window = reading.label.as_str();
    CapsuleView::Binding {
        fraction: reading.fraction,
        level: reading.level,
        accessible: format!(
            "{percent} plan usage, {} {}",
            owner.block.agent.display_name(),
            window.to_lowercase()
        ),
        tooltip: format!(
            "Plan usage: {}, {window} {percent}",
            owner.block.agent.display_name()
        ),
        percent,
    }
}

pub(crate) fn percent_text(fraction: f64) -> String {
    format!("{}%", (fraction.clamp(0., 1.) * 100.).round() as u32)
}

pub(crate) fn age_text(age_ms: u64) -> String {
    let minutes = age_ms / 60_000;
    if minutes < 1 {
        "just now".into()
    } else if minutes < 60 {
        format!("{minutes} min ago")
    } else if minutes < 24 * 60 {
        format!("{} h ago", minutes / 60)
    } else {
        format!("{} d ago", minutes / (24 * 60))
    }
}

pub(crate) fn display_dir(dir: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| dir.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{MAIN_SEPARATOR}{}", rest.display()),
        None => dir.display().to_string(),
    }
}

pub(crate) fn capsule_shows_percent(footer_width: f32) -> bool {
    footer_width - FOOTER_BUTTON_WIDTH - 2. * FOOTER_GAP - CAPSULE_FULL_WIDTH >= FILTER_MIN_WIDTH
}

pub(crate) fn bubble_list_max_height(viewport_height: f32) -> f32 {
    (viewport_height - BUBBLE_VIEWPORT_RESERVE)
        .clamp(BUBBLE_LIST_MIN_HEIGHT, BUBBLE_LIST_MAX_HEIGHT)
}

pub(crate) fn step_cursor(cursor: Option<usize>, stops: usize, down: bool) -> Option<usize> {
    let last = stops.checked_sub(1)?;
    Some(match (cursor, down) {
        (None, true) => 0,
        (None, false) => last,
        (Some(at), true) => (at + 1).min(last),
        (Some(at), false) => at.saturating_sub(1),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use paneflow_agent_config::usage::accounts::OriginRef;
    use paneflow_serve::usage::plans::StoredWindow;

    use super::*;

    const NOW_MS: u64 = 1_793_457_000_000;
    const WEEK_RESET: u64 = 1_793_869_200;
    const WEEK: u64 = 7 * 86_400;
    const SESSION: u64 = 5 * 3600;

    fn account(
        agent: UsageAgent,
        dir: &str,
        label: &str,
        origins: &[(OriginKind, &str)],
    ) -> UsageAccount {
        UsageAccount {
            agent,
            config_dir: PathBuf::from(dir),
            origins: origins
                .iter()
                .map(|(kind, name)| OriginRef {
                    kind: *kind,
                    name: (*name).to_string(),
                })
                .collect(),
            label: label.to_string(),
            api_billing: false,
        }
    }

    fn entry(account: UsageAccount) -> InventoryEntry {
        InventoryEntry {
            account,
            status_line: StatusLineState::Managed,
        }
    }

    fn window(used: f64, window_secs: u64, resets_at: u64) -> StoredWindow {
        StoredWindow {
            used_percent: used,
            window_secs,
            resets_at,
        }
    }

    fn plan(
        agent: UsageAgent,
        dir: &str,
        windows: [Option<StoredWindow>; 2],
        received_ms: u64,
    ) -> AccountPlan {
        AccountPlan {
            agent: agent.runtime_slug().to_string(),
            config_dir: dir.to_string(),
            label: dir.to_string(),
            state: PlanState::Reported,
            primary: windows[0],
            secondary: windows[1],
            received_at_ms: Some(received_ms),
            agent_version: None,
            email: None,
            plan: None,
            updated_at_ms: received_ms,
        }
    }

    fn view(inventory: &[InventoryEntry], plans: &[AccountPlan], space: Option<&str>) -> UsageView {
        usage_view(&UsageInputs {
            defaults: &[],
            inventory,
            plans,
            agents: None,
            active_space: space,
            home: None,
            now_ms: NOW_MS,
            utc_offset_secs: 0,
        })
        .expect("accounts give a view")
    }

    fn message(block: &AccountBlock) -> &str {
        match &block.body {
            BlockBody::Message(text) => text,
            BlockBody::Windows(_) => panic!("expected a message for {}", block.label),
        }
    }

    fn claude_default() -> UsageAccount {
        account(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            "arthur@example.com",
            &[(OriginKind::Default, "Default")],
        )
    }

    fn filtered(
        inventory: &[InventoryEntry],
        plans: &[AccountPlan],
        agents: &[&str],
    ) -> Option<UsageView> {
        let agents: Vec<String> = agents.iter().map(|slug| (*slug).to_string()).collect();
        usage_view(&UsageInputs {
            defaults: &[],
            inventory,
            plans,
            agents: Some(&agents),
            active_space: None,
            home: None,
            now_ms: NOW_MS,
            utc_offset_secs: 0,
        })
    }

    fn codex_default() -> UsageAccount {
        account(
            UsageAgent::Codex,
            "/home/a/.codex",
            "codex",
            &[(OriginKind::Default, "Default")],
        )
    }

    fn accounts_of(
        inventory: &[InventoryEntry],
        plans: &[AccountPlan],
        attempts: &ProbeAttempts,
        agent: UsageAgent,
    ) -> Vec<AgentAccountRow> {
        agent_account_rows(
            &AgentAccountInputs {
                inventory,
                plans,
                attempts,
                active_space: None,
                defaults: &[],
                now_ms: NOW_MS,
                utc_offset_secs: 0,
            },
            agent,
        )
    }

    #[test]
    fn test_an_agent_card_lists_each_signed_in_account_with_its_plan_and_meters() {
        let work = account(
            UsageAgent::Codex,
            "/home/a/.codex-work",
            "Work",
            &[(OriginKind::Profile, "Work")],
        );
        let inventory = vec![entry(work), entry(codex_default()), entry(claude_default())];
        let mut default_plan = plan(
            UsageAgent::Codex,
            "/home/a/.codex",
            [
                Some(window(12.0, SESSION, NOW_MS / 1000 + 3600)),
                Some(window(85.0, WEEK, WEEK_RESET)),
            ],
            NOW_MS,
        );
        default_plan.email = Some("me@example.com".into());
        default_plan.plan = Some("ChatGPT Plus".into());
        let rows = accounts_of(
            &inventory,
            &[default_plan],
            &ProbeAttempts::new(),
            UsageAgent::Codex,
        );
        assert_eq!(rows.len(), 2, "the Claude account stays on its own card");
        let default = &rows[0];
        assert!(default.in_use, "the account in use leads the card");
        assert_eq!(default.title, "me@example.com");
        assert_eq!(default.detail, "ChatGPT Plus");
        assert_eq!(default.source.as_deref(), Some("Default"));
        let meters: Vec<_> = default
            .meters
            .iter()
            .map(|meter| (meter.label, meter.percent.as_str(), meter.level))
            .collect();
        assert_eq!(
            meters,
            vec![
                ("Session", "12%", UsageLevel::Normal),
                ("Week", "85%", UsageLevel::Warn)
            ]
        );
        let work = &rows[1];
        assert!(!work.in_use);
        assert_eq!(work.title, "Work");
        assert_eq!(work.detail, "Checking the account…");
        assert!(work.meters.is_empty());
    }

    #[test]
    fn test_the_account_chosen_for_new_panes_takes_the_in_use_badge() {
        let work = account(
            UsageAgent::ClaudeCode,
            "/home/a/.claude-work",
            "Work",
            &[(OriginKind::Profile, "Work")],
        );
        let inventory = vec![entry(claude_default()), entry(work.clone())];
        let defaults = vec![(UsageAgent::ClaudeCode, account_dir_key(&work.config_dir))];
        let rows = agent_account_rows(
            &AgentAccountInputs {
                inventory: &inventory,
                plans: &[],
                attempts: &ProbeAttempts::new(),
                active_space: None,
                defaults: &defaults,
                now_ms: NOW_MS,
                utc_offset_secs: 0,
            },
            UsageAgent::ClaudeCode,
        );
        assert_eq!(rows[0].title, "Work", "the account in use leads");
        assert!(rows[0].in_use);
        assert_eq!(rows[0].profile.as_deref(), Some("Work"));
        assert!(!rows[0].is_default);
        assert!(
            !rows[1].in_use,
            "the agent's own folder is no longer in use"
        );
        assert!(rows[1].is_default);
    }

    #[test]
    fn test_an_account_checked_without_an_answer_says_how_to_sign_in() {
        let inventory = vec![entry(codex_default())];
        let attempts = ProbeAttempts::from([(probe_key(&codex_default()), NOW_MS)]);
        let rows = accounts_of(&inventory, &[], &attempts, UsageAgent::Codex);
        assert_eq!(rows[0].detail, "Not signed in");
        assert!(rows[0].needs_sign_in);
        let mut billed = codex_default();
        billed.api_billing = true;
        let rows = accounts_of(&[entry(billed)], &[], &attempts, UsageAgent::Codex);
        assert_eq!(rows[0].detail, "Billed through an API key");
        let rows = accounts_of(
            &[entry(claude_default())],
            &[],
            &ProbeAttempts::new(),
            UsageAgent::ClaudeCode,
        );
        assert_eq!(rows[0].title, "arthur@example.com");
        assert_eq!(rows[0].source.as_deref(), Some("Default"));
        assert_eq!(rows[0].detail, "Signed in");
        let named_after_email = account(
            UsageAgent::ClaudeCode,
            "/home/a/.claude-2",
            "second@example.com",
            &[(OriginKind::Profile, "second@example.com")],
        );
        let rows = accounts_of(
            &[entry(named_after_email)],
            &[],
            &ProbeAttempts::new(),
            UsageAgent::ClaudeCode,
        );
        assert_eq!(rows[0].title, "second@example.com");
        assert_eq!(
            rows[0].source, None,
            "a profile named after the email adds nothing"
        );
    }

    #[test]
    fn test_the_sidebar_agent_list_narrows_the_capsule_and_the_bubble() {
        let inventory = [entry(claude_default()), entry(codex_default())];
        let plans = [
            plan(
                UsageAgent::ClaudeCode,
                "/home/a/.claude",
                [None, Some(window(20., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
            plan(
                UsageAgent::Codex,
                "/home/a/.codex",
                [None, Some(window(90., WEEK, WEEK_RESET))],
                NOW_MS - 3_600_000,
            ),
            plan(
                UsageAgent::Codex,
                "/tmp/adhoc-codex",
                [None, Some(window(95., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
        ];
        let both = view(&inventory, &plans, None);
        assert!(both.capsule.accessible_name().starts_with("90% "));
        assert_eq!(both.blocks.len(), 3);

        let claude = filtered(&inventory, &plans, &["claude-code"]).expect("Claude Code is shown");
        assert_eq!(
            claude.capsule.accessible_name(),
            "20% plan usage, Claude Code week"
        );
        assert_eq!(claude.blocks.len(), 1);
        assert_eq!(claude.blocks[0].agent, UsageAgent::ClaudeCode);
        assert_eq!(
            claude.updated.as_deref(),
            Some("Updated just now"),
            "the age ignores the hidden Codex snapshot"
        );

        let named_both = filtered(&inventory, &plans, &["claude-code", "codex"]);
        assert_eq!(named_both, Some(both));
        assert_eq!(filtered(&inventory, &plans, &[]), None);
        assert_eq!(filtered(&inventory, &plans, &["gemini"]), None);
    }

    #[test]
    fn test_a_space_with_only_hidden_accounts_falls_back_to_the_default_ones() {
        let work = account(
            UsageAgent::Codex,
            "/home/a/.codex-work",
            "codex work",
            &[(OriginKind::Space, "Work")],
        );
        let inventory = [entry(claude_default()), entry(work)];
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [None, Some(window(33., WEEK, WEEK_RESET))],
            NOW_MS,
        )];
        let agents = ["claude-code".to_string()];
        let view = usage_view(&UsageInputs {
            defaults: &[],
            inventory: &inventory,
            plans: &plans,
            agents: Some(&agents),
            active_space: Some("Work"),
            home: None,
            now_ms: NOW_MS,
            utc_offset_secs: 0,
        })
        .expect("Claude Code is shown");
        assert!(view.capsule.accessible_name().starts_with("33% "));
    }

    fn stale(
        inventory: &[InventoryEntry],
        plans: &[AccountPlan],
        attempts: &ProbeAttempts,
        agents: Option<&[String]>,
    ) -> Vec<UsageAgent> {
        stale_accounts(&StaleInputs {
            inventory,
            plans,
            agents,
            attempts,
            now_ms: NOW_MS,
            max_age_ms: 5 * 60_000,
        })
        .into_iter()
        .map(|entry| entry.account.agent)
        .collect()
    }

    #[test]
    fn test_an_account_is_stale_once_its_reading_and_its_last_probe_are_five_minutes_old() {
        let inventory = [entry(claude_default()), entry(codex_default())];
        let fresh_claude = plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [None, Some(window(20., WEEK, WEEK_RESET))],
            NOW_MS - 4 * 60_000,
        );
        let old_codex = plan(
            UsageAgent::Codex,
            "/home/a/.codex",
            [None, Some(window(90., WEEK, WEEK_RESET))],
            NOW_MS - 5 * 60_000,
        );
        let none = ProbeAttempts::new();
        assert_eq!(
            stale(&inventory, &[], &none, None),
            [UsageAgent::ClaudeCode, UsageAgent::Codex],
            "an account never read is asked"
        );
        let plans = [fresh_claude, old_codex];
        assert_eq!(stale(&inventory, &plans, &none, None), [UsageAgent::Codex]);

        let mut attempts = ProbeAttempts::new();
        attempts.insert(probe_key(&codex_default()), NOW_MS - 60_000);
        assert_eq!(
            stale(&inventory, &plans, &attempts, None),
            [],
            "a probe that did not answer is not repeated every tick"
        );
        attempts.insert(probe_key(&codex_default()), NOW_MS - 5 * 60_000);
        assert_eq!(
            stale(&inventory, &plans, &attempts, None),
            [UsageAgent::Codex]
        );

        let claude_only = ["claude-code".to_string()];
        assert_eq!(
            stale(&inventory, &plans, &none, Some(&claude_only)),
            [],
            "a hidden agent is not asked"
        );
    }

    #[test]
    fn test_toggling_an_agent_names_the_shown_ones_and_clears_the_list_when_all_are_shown() {
        let claude_only = toggled_agents(None, UsageAgent::Codex);
        assert_eq!(claude_only, Some(vec!["claude-code".to_string()]));
        assert_eq!(
            toggled_agents(claude_only.as_deref(), UsageAgent::Codex),
            None
        );
        assert_eq!(
            toggled_agents(claude_only.as_deref(), UsageAgent::ClaudeCode),
            Some(Vec::new())
        );
        assert!(
            !agent_shown(None, UsageAgent::Grok)
                && !agent_shown(Some(&["grok".to_string()]), UsageAgent::Grok),
            "an agent that reports no limits never reaches the usage views"
        );
        let stray = ["gemini".to_string(), "codex".to_string()];
        assert_eq!(
            toggled_agents(Some(&stray), UsageAgent::ClaudeCode),
            None,
            "an unknown slug is dropped"
        );
    }

    #[test]
    fn test_an_account_billed_through_an_api_key_is_never_stale() {
        let mut billed = entry(claude_default());
        billed.account.api_billing = true;
        assert_eq!(stale(&[billed], &[], &ProbeAttempts::new(), None), []);
    }

    #[test]
    fn test_the_capsule_shows_the_most_used_window_of_the_active_accounts() {
        let inventory = [entry(claude_default())];
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [
                Some(window(2., SESSION, NOW_MS / 1000 + 3 * 3600)),
                Some(window(54., WEEK, WEEK_RESET)),
            ],
            NOW_MS - 120_000,
        )];
        let view = view(&inventory, &plans, None);
        assert_eq!(
            view.capsule,
            CapsuleView::Binding {
                fraction: 0.54,
                level: UsageLevel::Normal,
                percent: "54%".into(),
                accessible: "54% plan usage, Claude Code week".into(),
                tooltip: "Plan usage: Claude Code, Week 54%".into(),
            }
        );
        assert_eq!(view.updated.as_deref(), Some("Updated 2 min ago"));
    }

    #[test]
    fn test_a_tie_between_session_and_week_binds_the_week() {
        let inventory = [entry(claude_default())];
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [
                Some(window(40., SESSION, NOW_MS / 1000 + 3600)),
                Some(window(40., WEEK, WEEK_RESET)),
            ],
            NOW_MS,
        )];
        let view = view(&inventory, &plans, None);
        assert!(view.capsule.accessible_name().ends_with("Claude Code week"));
    }

    #[test]
    fn test_the_active_space_accounts_bind_the_capsule_and_lead_the_bubble() {
        let work = account(
            UsageAgent::ClaudeCode,
            "/home/a/.claude-work",
            "me@work.example",
            &[(OriginKind::Space, "Work")],
        );
        let inventory = [entry(claude_default()), entry(work)];
        let plans = [
            plan(
                UsageAgent::ClaudeCode,
                "/home/a/.claude",
                [None, Some(window(90., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
            plan(
                UsageAgent::ClaudeCode,
                "/home/a/.claude-work",
                [None, Some(window(12., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
        ];
        let in_work = view(&inventory, &plans, Some("Work"));
        assert!(in_work.capsule.accessible_name().starts_with("12% "));
        assert_eq!(in_work.blocks[0].label, "me@work.example");
        assert_eq!(in_work.blocks[1].label, "arthur@example.com");

        let elsewhere = view(&inventory, &plans, Some("Personal"));
        assert!(
            elsewhere.capsule.accessible_name().starts_with("90% "),
            "a space without its own accounts falls back to the default ones"
        );
        assert_eq!(elsewhere.blocks[0].label, "arthur@example.com");
    }

    #[test]
    fn test_accounts_without_a_snapshot_show_the_track_only() {
        let inventory = [entry(claude_default())];
        let view = view(&inventory, &[], None);
        assert_eq!(view.capsule, CapsuleView::NoData);
        assert_eq!(view.capsule.tooltip(), "Plan usage: no data yet");
        assert_eq!(view.updated, None);
        assert_eq!(
            message(&view.blocks[0]),
            "No plan data yet. Send a message to Claude Code in a Paneflow pane to load your limits."
        );
    }

    #[test]
    fn test_no_account_hides_the_capsule() {
        assert!(
            usage_view(&UsageInputs {
                defaults: &[],
                inventory: &[],
                plans: &[],
                agents: None,
                active_space: None,
                home: None,
                now_ms: NOW_MS,
                utc_offset_secs: 0,
            })
            .is_none()
        );
    }

    #[test]
    fn test_every_account_state_names_its_cause_and_never_colors_the_capsule() {
        let held = |dir: &str| {
            plan(
                UsageAgent::ClaudeCode,
                dir,
                [None, Some(window(99., WEEK, WEEK_RESET))],
                NOW_MS,
            )
        };
        let mut foreign = entry(account(
            UsageAgent::ClaudeCode,
            "/c/foreign",
            "foreign",
            &[(OriginKind::Default, "Default")],
        ));
        foreign.status_line = StatusLineState::ForeignStatusLine;
        let mut hooks_off = entry(account(
            UsageAgent::ClaudeCode,
            "/c/off",
            "off",
            &[(OriginKind::Default, "Default")],
        ));
        hooks_off.status_line = StatusLineState::HooksDisabled;
        let mut billed = entry(account(
            UsageAgent::ClaudeCode,
            "/c/api",
            "api",
            &[(OriginKind::Default, "Default")],
        ));
        billed.account.api_billing = true;
        let silent = entry(account(
            UsageAgent::ClaudeCode,
            "/c/team",
            "team",
            &[(OriginKind::Default, "Default")],
        ));
        let codex = entry(account(
            UsageAgent::Codex,
            "/c/codex",
            "codex",
            &[(OriginKind::Default, "Default")],
        ));
        let mut no_limits = held("/c/team");
        no_limits.state = PlanState::NoLimitsReported;
        let mut no_codex = plan(UsageAgent::Codex, "/c/codex", [None, None], NOW_MS);
        no_codex.state = PlanState::NoCodexData;
        let inventory = [foreign, hooks_off, billed, silent, codex];
        let plans = [held("/c/api"), no_limits, no_codex];
        let view = view(&inventory, &plans, None);
        let texts: Vec<&str> = view.blocks.iter().map(message).collect();
        assert_eq!(
            texts,
            [
                "Claude Code has not reported plan limits for /c/foreign yet. Check that it is installed and signed in for this folder, then reopen this panel.",
                "Claude Code has not reported plan limits for /c/off yet. Check that it is installed and signed in for this folder, then reopen this panel.",
                "Billed through an API key. This account has no plan limits.",
                "Claude Code reports no plan limits for this account.",
                "No plan data yet. Finish a Codex turn in a Paneflow pane to load your limits.",
            ]
        );
        assert_eq!(
            view.capsule,
            CapsuleView::NoData,
            "no level comes from an account in these states"
        );
        for text in texts {
            assert!(!text.contains('!'));
            assert!(text.chars().next().is_some_and(char::is_uppercase));
        }
    }

    #[test]
    fn test_a_probed_snapshot_shows_its_gauges_despite_a_foreign_status_line_or_disabled_hooks() {
        let mut foreign = entry(account(
            UsageAgent::ClaudeCode,
            "/c/foreign",
            "foreign",
            &[(OriginKind::Default, "Default")],
        ));
        foreign.status_line = StatusLineState::ForeignStatusLine;
        let mut hooks_off = entry(account(
            UsageAgent::ClaudeCode,
            "/c/off",
            "off",
            &[(OriginKind::Default, "Default")],
        ));
        hooks_off.status_line = StatusLineState::HooksDisabled;
        let plans = [
            plan(
                UsageAgent::ClaudeCode,
                "/c/foreign",
                [None, Some(window(54., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
            plan(
                UsageAgent::ClaudeCode,
                "/c/off",
                [None, Some(window(20., WEEK, WEEK_RESET))],
                NOW_MS,
            ),
        ];
        let view = view(&[foreign, hooks_off], &plans, None);
        assert!(
            view.blocks
                .iter()
                .all(|block| matches!(block.body, BlockBody::Windows(_))),
            "{:?}",
            view.blocks
        );
        assert!(
            matches!(&view.capsule, CapsuleView::Binding { percent, .. } if percent == "54%"),
            "{:?}",
            view.capsule
        );
    }

    #[test]
    fn test_a_codex_account_keeps_its_held_windows_when_the_latest_rollout_has_none() {
        let inventory = [entry(account(
            UsageAgent::Codex,
            "/c/codex",
            "codex",
            &[(OriginKind::Default, "Default")],
        ))];
        let mut stale = plan(
            UsageAgent::Codex,
            "/c/codex",
            [
                Some(window(3., 30 * 86_400, NOW_MS / 1000 + 20 * 86_400)),
                None,
            ],
            NOW_MS,
        );
        stale.state = PlanState::NoCodexData;
        let view = view(&inventory, &[stale], None);
        let BlockBody::Windows(rows) = &view.blocks[0].body else {
            panic!("the held snapshot stays visible");
        };
        assert_eq!(rows[0].label, "Month");
        assert!(view.capsule.accessible_name().ends_with("Codex month"));
    }

    #[test]
    fn test_a_window_reset_since_its_snapshot_reads_zero_with_a_note() {
        let inventory = [entry(claude_default())];
        let reset = NOW_MS / 1000 - 5 * 3600 - 30 * 60;
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [Some(window(80., SESSION, reset)), None],
            NOW_MS - 3 * 3_600_000,
        )];
        let view = view(&inventory, &plans, None);
        let BlockBody::Windows(rows) = &view.blocks[0].body else {
            panic!("windows");
        };
        assert_eq!(rows[0].percent, "0%");
        assert_eq!(
            rows[0].reset,
            "Reset at 09:00. Updates at your next message."
        );
        assert_eq!(rows[0].resets, None);
        assert_eq!(view.updated.as_deref(), Some("Updated 3 h ago"));
    }

    #[test]
    fn test_a_running_week_names_its_reset() {
        let inventory = [entry(claude_default())];
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [None, Some(window(54., WEEK, WEEK_RESET))],
            NOW_MS,
        )];
        let BlockBody::Windows(rows) = &view(&inventory, &plans, None).blocks[0].body else {
            panic!("windows");
        };
        assert_eq!(rows[0].reset, "Resets Thu 09:00");
        assert_eq!(rows[0].resets.as_deref(), Some("Thu 09:00"));
    }

    #[test]
    fn test_an_account_outside_the_inventory_is_listed_last_under_its_path() {
        let inventory = [entry(claude_default())];
        let plans = [plan(
            UsageAgent::ClaudeCode,
            "/tmp/adhoc-claude",
            [None, Some(window(10., WEEK, WEEK_RESET))],
            NOW_MS,
        )];
        let view = view(&inventory, &plans, None);
        assert_eq!(view.blocks.len(), 2);
        assert_eq!(
            view.blocks[1].label,
            Path::new("/tmp/adhoc-claude").display().to_string()
        );
    }

    #[test]
    fn test_the_bubble_names_the_agent_and_tells_its_accounts_apart_without_an_email() {
        let mut signed_in = plan(
            UsageAgent::ClaudeCode,
            "/home/a/.claude",
            [None, Some(window(71., WEEK, WEEK_RESET))],
            NOW_MS,
        );
        signed_in.email = Some("arthur@example.com".into());
        signed_in.plan = Some("Claude Ultra".into());
        let plans = [signed_in];
        let work = account(
            UsageAgent::ClaudeCode,
            "/home/a/.claude-work",
            "me@work.example",
            &[(OriginKind::Space, "Work")],
        );
        let headings = |inventory: &[InventoryEntry]| -> Vec<String> {
            view(inventory, &plans, None)
                .blocks
                .iter()
                .map(AccountBlock::heading)
                .collect()
        };
        assert_eq!(
            headings(&[entry(claude_default()), entry(codex_default())]),
            ["Claude Code", "Codex"]
        );
        assert_eq!(
            headings(&[entry(claude_default()), entry(work)]),
            ["Claude Code · Default", "Claude Code · Work"]
        );
        let named_after_its_email = |origins: &[(OriginKind, &str)]| {
            entry(account(
                UsageAgent::ClaudeCode,
                "/home/a/.claude-work",
                "me@work.example",
                origins,
            ))
        };
        let email_profile = (OriginKind::Profile, "me@work.example");
        let folder = Path::new("/home/a/.claude-work").display();
        for (origins, name) in [
            (&[email_profile][..], format!("Claude Code · {folder}")),
            (
                &[email_profile, (OriginKind::Space, "Work")],
                "Claude Code · Work".to_string(),
            ),
        ] {
            assert_eq!(
                headings(&[entry(claude_default()), named_after_its_email(origins)])[1],
                name
            );
        }
    }

    #[test]
    fn test_a_long_label_is_kept_whole_for_the_truncating_renderer() {
        let email = format!("{}@example.com", "a".repeat(52));
        assert_eq!(email.len(), 64);
        let inventory = [entry(account(
            UsageAgent::ClaudeCode,
            "/c/long",
            &email,
            &[(OriginKind::Default, "Default")],
        ))];
        assert_eq!(view(&inventory, &[], None).blocks[0].label, email);
    }

    #[test]
    fn test_the_filter_keeps_its_minimum_width_beside_the_full_capsule() {
        assert!(capsule_shows_percent(
            FILTER_MIN_WIDTH + 2. * FOOTER_GAP + FOOTER_BUTTON_WIDTH + CAPSULE_FULL_WIDTH
        ));
        assert!(!capsule_shows_percent(
            FILTER_MIN_WIDTH + 2. * FOOTER_GAP + FOOTER_BUTTON_WIDTH + CAPSULE_FULL_WIDTH - 1.
        ));
    }

    #[test]
    fn test_the_bubble_list_shrinks_to_keep_its_header_inside_a_short_window() {
        assert_eq!(bubble_list_max_height(1080.), BUBBLE_LIST_MAX_HEIGHT);
        let minimum_window = bubble_list_max_height(500.);
        assert!(minimum_window + BUBBLE_VIEWPORT_RESERVE <= 500.);
        assert!(minimum_window >= BUBBLE_LIST_MIN_HEIGHT);
        assert_eq!(bubble_list_max_height(100.), BUBBLE_LIST_MIN_HEIGHT);
    }

    #[test]
    fn test_arrow_keys_walk_the_blocks_then_the_settings_row() {
        assert_eq!(step_cursor(None, 3, true), Some(0));
        assert_eq!(step_cursor(Some(0), 3, true), Some(1));
        assert_eq!(step_cursor(Some(2), 3, true), Some(2));
        assert_eq!(step_cursor(Some(0), 3, false), Some(0));
        assert_eq!(step_cursor(None, 3, false), Some(2));
        assert_eq!(step_cursor(None, 0, true), None);
    }
}
