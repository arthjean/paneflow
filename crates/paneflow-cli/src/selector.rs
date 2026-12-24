use std::time::Instant;

use paneflow_ipc_client::IpcTransport;
use serde::Deserialize;
use serde_json::{Value, json};

use super::CliError;
use super::poll_profile::PollProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(transparent)]
pub struct LayoutId(u64);

impl LayoutId {
    pub const fn of_layout(surface_id: u64) -> Self {
        Self(surface_id)
    }
}

impl std::fmt::Display for LayoutId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pane {
    Layout(LayoutId),
    Outside { session: String },
}

impl Pane {
    pub const fn of_layout(surface_id: u64) -> Self {
        Self::Layout(LayoutId(surface_id))
    }

    pub fn params(&self) -> Value {
        match self {
            Self::Layout(id) => json!({"surface_id": id}),
            Self::Outside { session } => json!({"session": session}),
        }
    }

    pub fn params_with(&self, more: Value) -> Value {
        let mut params = self.params();
        if let (Some(params), Value::Object(more)) = (params.as_object_mut(), more) {
            params.extend(more);
        }
        params
    }

    pub fn json(&self) -> Value {
        match self {
            Self::Layout(id) => json!(id),
            Self::Outside { session } => json!(format!("session:{session}")),
        }
    }

    pub fn in_layout(&self) -> Result<LayoutId, CliError> {
        match self {
            Self::Layout(id) => Ok(*id),
            Self::Outside { .. } => Err(CliError::target(format!(
                "{self} runs outside the layout; this command acts only on a surface of a workspace"
            ))),
        }
    }

    fn selector(&self) -> String {
        match self {
            Self::Layout(id) => format!("surface:{id}"),
            Self::Outside { session } => format!("session:{session}"),
        }
    }
}

impl std::fmt::Display for Pane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Layout(id) => id.fmt(f),
            Self::Outside { session } => write!(f, "session:{session}"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct Surface {
    #[serde(default)]
    pub surface_id: Option<u64>,
    #[serde(default)]
    pub alias: Option<u64>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub cmd: Option<String>,
}

impl Surface {
    fn number(&self) -> Option<u64> {
        self.surface_id.or(self.alias)
    }

    fn pane(&self) -> Option<Pane> {
        if self.scope.as_deref() == Some("host") {
            let session = self.session.clone()?;
            return Some(Pane::Outside { session });
        }
        self.surface_id.map(Pane::of_layout)
    }

    fn is_in_layout(&self) -> bool {
        matches!(self.pane(), Some(Pane::Layout(_)))
    }
}

#[derive(Debug, PartialEq)]
enum Selector<'a> {
    Id(u64),
    Surface(u64),
    Session(&'a str),
    Name(&'a str),
    Cmdline(&'a str),
    Cwd(&'a str),
}

fn parse_selector(raw: &str) -> Result<Selector<'_>, CliError> {
    if let Some(rest) = raw.strip_prefix("cmdline:") {
        if rest.is_empty() {
            return Err(CliError::target(
                "cmdline: selector needs a non-empty substring",
            ));
        }
        return Ok(Selector::Cmdline(rest));
    }
    if let Some(rest) = raw.strip_prefix("cwd:") {
        if rest.is_empty() {
            return Err(CliError::target("cwd: selector needs a non-empty path"));
        }
        return Ok(Selector::Cwd(rest));
    }
    if let Some(rest) = raw.strip_prefix("surface:") {
        return rest.parse().map(Selector::Surface).map_err(|_| {
            CliError::target("surface: selector needs the number of a surface in the layout")
        });
    }
    if let Some(rest) = raw.strip_prefix("session:") {
        if rest.is_empty() {
            return Err(CliError::target("session: selector needs a session id"));
        }
        return Ok(Selector::Session(rest));
    }
    if let Ok(id) = raw.parse::<u64>() {
        return Ok(Selector::Id(id));
    }
    Ok(Selector::Name(raw))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    OwnWorkspaceFirst,
    Workspace,
    All,
}

impl Reach {
    pub fn from_scope(scope: Option<&str>) -> Self {
        match scope {
            None => Self::OwnWorkspaceFirst,
            Some("all") => Self::All,
            Some(_) => Self::Workspace,
        }
    }

    pub fn list_params(self) -> serde_json::Value {
        match self {
            Self::OwnWorkspaceFirst | Self::Workspace => json!({}),
            Self::All => json!({"scope": "all"}),
        }
    }
}

pub struct Listing {
    pub surfaces: Vec<Surface>,
    pub scoped: bool,
    pub reach: Reach,
}

pub fn listing_is_scoped(result: &serde_json::Value) -> bool {
    result
        .get("scope_workspace_id")
        .is_some_and(|scope| !scope.is_null())
        || result.get("scope_workspace").is_some()
}

pub fn fetch_surfaces(client: &impl IpcTransport, reach: Reach) -> Result<Listing, CliError> {
    let result = client
        .call("surface.list", reach.list_params())
        .map_err(CliError::runtime)?;
    let scoped = listing_is_scoped(&result);
    let surfaces = result.get("surfaces").cloned().unwrap_or_else(|| json!([]));
    let surfaces = serde_json::from_value(surfaces)
        .map_err(|e| CliError::runtime(format!("malformed surface.list response: {e}")))?;
    Ok(Listing {
        surfaces,
        scoped,
        reach,
    })
}

fn surfaces_for(
    client: &impl IpcTransport,
    selector: &Selector<'_>,
    reach: Reach,
) -> Result<Listing, CliError> {
    let listing = fetch_surfaces(client, reach)?;
    let found = matches_for(selector, &listing.surfaces);
    let settled = match selector {
        Selector::Id(_) => found.iter().any(|surface| surface.is_in_layout()),
        _ => !found.is_empty(),
    };
    if reach == Reach::OwnWorkspaceFirst && listing.scoped && !settled {
        return fetch_surfaces(client, Reach::All);
    }
    Ok(listing)
}

pub fn resolve_target(client: &impl IpcTransport, target: &str) -> Result<Pane, CliError> {
    resolve_target_in(client, target, Reach::OwnWorkspaceFirst)
}

pub fn resolve_in_layout(client: &impl IpcTransport, target: &str) -> Result<LayoutId, CliError> {
    resolve_target(client, target)?.in_layout()
}

pub fn resolve_target_in(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
) -> Result<Pane, CliError> {
    let selector = parse_selector(target)?;
    let listing = surfaces_for(client, &selector, reach)?;
    resolve(selector, &listing)
}

pub fn resolve_all(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
) -> Result<Vec<Pane>, CliError> {
    let selector = parse_selector(target)?;
    let listing = surfaces_for(client, &selector, reach)?;
    every_match(&selector, &listing, target)
}

pub fn resolve_target_once_drawn(
    client: &impl IpcTransport,
    target: &str,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<Pane>, CliError> {
    let selector = parse_selector(target)?;
    match surfaces_once_drawn(client, &selector, deadline, poll)? {
        Some(listing) => resolve(selector, &listing).map(Some),
        None => Ok(None),
    }
}

pub fn resolve_all_once_drawn(
    client: &impl IpcTransport,
    target: &str,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<Vec<Pane>>, CliError> {
    let selector = parse_selector(target)?;
    let Some(listing) = surfaces_once_drawn(client, &selector, deadline, poll)? else {
        return Ok(None);
    };
    every_match(&selector, &listing, target).map(Some)
}

fn every_match(
    selector: &Selector<'_>,
    listing: &Listing,
    target: &str,
) -> Result<Vec<Pane>, CliError> {
    let found = matches_for(selector, &listing.surfaces);
    if let (Selector::Id(_), [_, _, ..]) = (selector, found.as_slice()) {
        return Err(ambiguous(target, &found));
    }
    let panes: Vec<Pane> = found.iter().filter_map(|surface| surface.pane()).collect();
    if panes.is_empty() {
        return Err(no_match(target, listing));
    }
    Ok(panes)
}

fn no_match(target: &str, listing: &Listing) -> CliError {
    CliError::target(if listing.scoped && listing.reach == Reach::Workspace {
        format!(
            "no pane of the calling pane's workspace matches target '{target}'; \
             --scope all looks in every workspace"
        )
    } else {
        format!("no pane matches target '{target}' (not_found)")
    })
}

fn surfaces_once_drawn(
    client: &impl IpcTransport,
    selector: &Selector<'_>,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<Listing>, CliError> {
    loop {
        let surfaces = surfaces_for(client, selector, Reach::OwnWorkspaceFirst)?;
        let waits_to_be_drawn = matches_for(selector, &surfaces.surfaces).is_empty()
            && layout_rows(client).is_some_and(|rows| !matches_for(selector, &rows).is_empty());
        if !waits_to_be_drawn {
            return Ok(Some(surfaces));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(poll.draw_poll);
    }
}

fn layout_rows(client: &impl IpcTransport) -> Option<Vec<Surface>> {
    let view = client.call("layout.view", json!({})).ok()?;
    Some(
        super::headless::worker_layout_of(&view["view"])
            .surfaces
            .into_iter()
            .map(|surface| Surface {
                surface_id: Some(surface.surface_id),
                name: surface.name,
                ..Surface::default()
            })
            .collect(),
    )
}

fn resolve(selector: Selector<'_>, listing: &Listing) -> Result<Pane, CliError> {
    let label = selector_label(&selector);
    pick_unique(&matches_for(&selector, &listing.surfaces), &label)
        .map_err(|error| error.unwrap_or_else(|| no_match(&label, listing)))
}

fn matches_for<'s>(selector: &Selector<'_>, surfaces: &'s [Surface]) -> Vec<&'s Surface> {
    match selector {
        Selector::Id(id) => surfaces
            .iter()
            .filter(|s| s.number() == Some(*id))
            .collect(),
        Selector::Surface(id) => surfaces
            .iter()
            .filter(|s| s.pane() == Some(Pane::of_layout(*id)))
            .collect(),
        Selector::Session(session) => surfaces
            .iter()
            .filter(|s| s.session.as_deref() == Some(*session))
            .collect(),
        Selector::Name(name) => matches_by_name(name, surfaces),
        Selector::Cmdline(sub) => {
            let needle = sub.to_lowercase();
            surfaces
                .iter()
                .filter(|s| {
                    s.cmd
                        .as_deref()
                        .is_some_and(|c| c.to_lowercase().contains(&needle))
                })
                .collect()
        }
        Selector::Cwd(path) => surfaces
            .iter()
            .filter(|s| {
                s.cwd
                    .as_deref()
                    .is_some_and(|c| cwd_selector_matches(path, c))
            })
            .collect(),
    }
}

fn cwd_selector_matches(selector: &str, cwd: &str) -> bool {
    let selector = normalize_path_selector(selector);
    let cwd = normalize_path_selector(cwd);
    cwd == selector
        || cwd
            .strip_prefix(&selector)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn normalize_path_selector(raw: &str) -> String {
    let mut normalized = raw.replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if cfg!(windows) {
        normalized.make_ascii_lowercase();
    }
    normalized
}

fn matches_by_name<'s>(name: &str, surfaces: &'s [Surface]) -> Vec<&'s Surface> {
    let exact: Vec<&Surface> = surfaces
        .iter()
        .filter(|s| {
            s.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let lower = name.to_lowercase();
    surfaces
        .iter()
        .filter(|s| {
            s.name
                .as_deref()
                .is_some_and(|n| n.to_lowercase().starts_with(&lower))
        })
        .collect()
}

fn selector_label(selector: &Selector<'_>) -> String {
    match selector {
        Selector::Id(id) => id.to_string(),
        Selector::Surface(id) => format!("surface:{id}"),
        Selector::Session(session) => format!("session:{session}"),
        Selector::Name(name) => (*name).to_string(),
        Selector::Cmdline(sub) => format!("cmdline:{sub}"),
        Selector::Cwd(path) => format!("cwd:{path}"),
    }
}

fn pick_unique(matches: &[&Surface], target: &str) -> Result<Pane, Option<CliError>> {
    match matches {
        [] => Err(None),
        [one] => one.pane().ok_or(None),
        many => Err(Some(ambiguous(target, many))),
    }
}

fn ambiguous(target: &str, matches: &[&Surface]) -> CliError {
    let listed = matches
        .iter()
        .filter_map(|surface| {
            let name = surface.name.as_deref().unwrap_or("?");
            Some(format!("{}({name})", surface.pane()?.selector()))
        })
        .collect::<Vec<_>>()
        .join(", ");
    CliError::target(format!("ambiguous target '{target}'; matches: {listed}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn surface(id: u64, name: &str, cmd: &str, cwd: &str) -> Surface {
        Surface {
            surface_id: Some(id),
            name: Some(name.to_string()),
            cmd: Some(cmd.to_string()),
            cwd: Some(cwd.to_string()),
            ..Surface::default()
        }
    }

    fn listing(surfaces: Vec<Surface>, scoped: bool) -> Listing {
        Listing {
            surfaces,
            scoped,
            reach: Reach::Workspace,
        }
    }

    fn fixtures() -> Vec<Surface> {
        vec![
            surface(12, "claude", "claude --resume", "/home/a/proj-backend"),
            surface(18, "claude-2", "claude", "/home/a/proj-frontend"),
            surface(20, "cargo-run", "cargo run", "/home/a/proj-backend"),
        ]
    }

    #[test]
    fn parses_each_selector_kind() {
        assert_eq!(parse_selector("12").unwrap(), Selector::Id(12));
        assert_eq!(
            parse_selector("cargo-run").unwrap(),
            Selector::Name("cargo-run")
        );
        assert_eq!(
            parse_selector("cmdline:claude").unwrap(),
            Selector::Cmdline("claude")
        );
        assert_eq!(
            parse_selector("cwd:/home/a").unwrap(),
            Selector::Cwd("/home/a")
        );
    }

    #[test]
    fn empty_prefixed_selectors_are_rejected() {
        assert_eq!(
            parse_selector("cmdline:").unwrap_err().code,
            super::super::EXIT_TARGET
        );
        assert_eq!(
            parse_selector("cwd:").unwrap_err().code,
            super::super::EXIT_TARGET
        );
    }

    #[test]
    fn id_resolves_when_present() {
        assert_eq!(
            resolve(Selector::Id(20), &listing(fixtures(), false)).unwrap(),
            Pane::of_layout(20)
        );
    }

    #[test]
    fn id_missing_is_target_error() {
        let err = resolve(Selector::Id(99), &listing(fixtures(), false)).unwrap_err();
        assert_eq!(err.code, super::super::EXIT_TARGET);
        assert!(err.message.contains("99"), "got: {}", err.message);
    }

    #[test]
    fn exact_name_wins_over_prefix() {
        assert_eq!(
            resolve(Selector::Name("claude"), &listing(fixtures(), false)).unwrap(),
            Pane::of_layout(12)
        );
    }

    #[test]
    fn unique_prefix_resolves() {
        assert_eq!(
            resolve(Selector::Name("cargo"), &listing(fixtures(), false)).unwrap(),
            Pane::of_layout(20)
        );
    }

    #[test]
    fn ambiguous_cmdline_lists_candidates() {
        let err = resolve(Selector::Cmdline("claude"), &listing(fixtures(), false)).unwrap_err();
        assert_eq!(err.code, super::super::EXIT_TARGET);
        assert!(err.message.contains("ambiguous"), "got: {}", err.message);
        assert!(err.message.contains("12") && err.message.contains("18"));
    }

    #[test]
    fn cwd_prefix_can_be_ambiguous() {
        let err = resolve(
            Selector::Cwd("/home/a/proj-backend"),
            &listing(fixtures(), false),
        )
        .unwrap_err();
        assert!(err.message.contains("ambiguous"), "got: {}", err.message);
    }

    #[test]
    fn cwd_selector_matches_path_components_not_sibling_prefixes() {
        let surfaces = vec![
            surface(1, "repo", "sh", "/home/a/repo"),
            surface(2, "child", "sh", "/home/a/repo/api"),
            surface(3, "sibling", "sh", "/home/a/repo2"),
        ];
        let ids: Vec<u64> = matches_for(&Selector::Cwd("/home/a/repo"), &surfaces)
            .iter()
            .filter_map(|s| s.surface_id)
            .collect();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn cwd_selector_normalizes_separator_variants() {
        assert!(cwd_selector_matches(r"C:\dev\repo", "C:/dev/repo/api"));
    }

    #[test]
    fn no_match_is_target_error() {
        let err = resolve(Selector::Name("nope"), &listing(fixtures(), false)).unwrap_err();
        assert_eq!(err.code, super::super::EXIT_TARGET);
        assert!(err.message.contains("no pane matches"));
    }

    #[test]
    fn a_miss_in_a_scoped_listing_names_the_way_to_other_workspaces() {
        let err = resolve(Selector::Name("nope"), &listing(fixtures(), true)).unwrap_err();
        assert_eq!(err.code, super::super::EXIT_TARGET);
        assert!(
            err.message.contains("calling pane's workspace"),
            "{}",
            err.message
        );
        assert!(err.message.contains("--scope all"), "{}", err.message);
        let err =
            every_match(&Selector::Name("nope"), &listing(fixtures(), true), "nope").unwrap_err();
        assert!(err.message.contains("--scope all"), "{}", err.message);
    }

    #[test]
    fn a_listing_is_scoped_when_the_window_or_the_host_says_so() {
        assert!(listing_is_scoped(&json!({"scope_workspace_id": 4})));
        assert!(listing_is_scoped(&json!({"scope_workspace": null})));
        assert!(!listing_is_scoped(&json!({"scope_workspace_id": null})));
        assert!(!listing_is_scoped(&json!({"surfaces": []})));
        assert_eq!(Reach::All.list_params(), json!({"scope": "all"}));
        assert_eq!(Reach::Workspace.list_params(), json!({}));
    }

    #[test]
    fn cmdline_matches_basename_only_cmd() {
        let surfaces = vec![surface(5, "agent", "claude", "/tmp")];
        assert_eq!(
            resolve(Selector::Cmdline("claude"), &listing(surfaces, false)).unwrap(),
            Pane::of_layout(5)
        );
    }

    struct ScopedWindow;

    impl IpcTransport for ScopedWindow {
        fn call(
            &self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<serde_json::Value, String> {
            let pane = |id: u64, name: &str| {
                json!({"kind": "pane", "id": id + 100, "slot": id + 200, "surface":
                    {"id": id, "definition": {"surface_type": "terminal", "custom_name": name}}
                })
            };
            match method {
                "surface.list" if params["scope"] == "all" => Ok(json!({
                    "scope_workspace_id": null,
                    "surfaces": [
                        {"surface_id": 4, "name": "own"},
                        {"surface_id": 5, "name": "shared"},
                        {"surface_id": 8, "name": "shared"},
                        {"surface_id": 9, "name": "foreign"},
                    ],
                })),
                "surface.list" => Ok(json!({
                    "scope_workspace_id": 1,
                    "surfaces": [
                        {"surface_id": 4, "name": "own"},
                        {"surface_id": 5, "name": "shared"},
                    ],
                })),
                "layout.view" => Ok(json!({"view": {"state": {
                    "active_workspace": 0,
                    "workspaces": [
                        {"id": 1, "title": "alpha", "tabs": [{"id": 10, "root": pane(4, "own")}]},
                        {"id": 2, "title": "beta", "tabs": [
                            {"id": 20, "root": {"kind": "split", "children": [
                                {"node": pane(9, "foreign")},
                                {"node": pane(11, "pending")},
                            ]}}
                        ]},
                    ],
                }}})),
                other => Err(format!("unexpected {other}")),
            }
        }
    }

    #[test]
    fn a_target_is_looked_up_in_the_callers_workspace_then_in_every_other_one() {
        assert_eq!(
            resolve_target(&ScopedWindow, "4").unwrap(),
            Pane::of_layout(4)
        );
        assert_eq!(
            resolve_target(&ScopedWindow, "9").unwrap(),
            Pane::of_layout(9)
        );
        assert_eq!(
            resolve_target(&ScopedWindow, "foreign").unwrap(),
            Pane::of_layout(9)
        );
        assert_eq!(
            resolve_target(&ScopedWindow, "shared").unwrap(),
            Pane::of_layout(5)
        );
        let err = resolve_target_in(&ScopedWindow, "shared", Reach::All).unwrap_err();
        assert!(err.message.contains("ambiguous"), "{}", err.message);
        let err = resolve_target(&ScopedWindow, "cwd:/elsewhere").unwrap_err();
        assert!(!err.message.contains("--scope all"), "{}", err.message);
        let err = resolve_target_in(&ScopedWindow, "9", Reach::Workspace).unwrap_err();
        assert!(err.message.contains("--scope all"), "{}", err.message);
    }

    #[test]
    fn a_wait_on_a_drawn_pane_of_another_workspace_resolves_at_once_and_an_undrawn_one_waits() {
        let window = ScopedWindow;
        let soon = Instant::now() + Duration::from_secs(30);
        let poll = PollProfile::default();
        assert_eq!(
            resolve_target_once_drawn(&window, "foreign", soon, &poll).unwrap(),
            Some(Pane::of_layout(9))
        );
        assert_eq!(
            resolve_all_once_drawn(&window, "9", soon, &poll).unwrap(),
            Some(vec![Pane::of_layout(9)])
        );
        assert_eq!(
            resolve_target_once_drawn(&window, "pending", Instant::now(), &poll).unwrap(),
            None
        );
    }
}
