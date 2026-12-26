use std::time::Instant;

use paneflow_api::Method;
use paneflow_api::methods::target::{
    NAMED_BY_SESSION, Resolve, ResolveParams, ResolveResult, TargetCandidate, TargetContext,
    TargetKind, TargetResult, TargetScope, TargetStatus,
};
use paneflow_ipc_client::IpcTransport;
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
    fn context(self) -> Option<TargetContext> {
        (self == Self::All).then(TargetContext::default)
    }

    fn scope(self) -> Option<TargetScope> {
        (self == Self::Workspace).then(|| TargetScope {
            workspace: Some(String::new()),
            tab: None,
        })
    }
}

pub fn listing_is_scoped(result: &serde_json::Value) -> bool {
    result
        .get("scope_workspace_id")
        .is_some_and(|scope| !scope.is_null())
        || result.get("scope_workspace").is_some()
}

pub fn ask(
    client: &impl IpcTransport,
    asked: &ResolveParams,
) -> Result<Vec<TargetResult>, CliError> {
    let answer = client
        .call(Resolve::SPEC.name, json!(asked))
        .map_err(CliError::runtime)?;
    let answer: ResolveResult = serde_json::from_value(super::reject_legacy_error(answer)?)
        .map_err(|error| CliError::runtime(format!("malformed target.resolve answer: {error}")))?;
    if answer.results.len() == asked.queries.len() {
        Ok(answer.results)
    } else {
        Err(CliError::runtime(
            "target.resolve did not answer every target",
        ))
    }
}

pub fn check(target: &str) -> Result<(), CliError> {
    if target.trim().is_empty() {
        return Err(CliError::target("target must not be empty"));
    }
    if target.chars().any(char::is_control) {
        return Err(CliError::target(format!(
            "target {target:?} contains a control character"
        )));
    }
    Ok(())
}

fn look_up(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
) -> Result<TargetResult, CliError> {
    look_up_scoped(client, target, reach, None)
}

fn look_up_scoped(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
    scope: Option<&TargetScope>,
) -> Result<TargetResult, CliError> {
    if scope.is_none() || !target.is_empty() {
        check(target)?;
    }
    let mut results = ask(
        client,
        &ResolveParams {
            kinds: vec![TargetKind::Surface],
            queries: vec![target.to_owned()],
            context: reach.context(),
            scope: scope.cloned().or_else(|| reach.scope()),
        },
    )?;
    Ok(results.remove(0))
}

fn pane_of(candidate: &TargetCandidate) -> Option<Pane> {
    match (candidate.surface_id, &candidate.session) {
        (Some(id), _) => Some(Pane::of_layout(id)),
        (None, Some(session)) => Some(Pane::Outside {
            session: session.clone(),
        }),
        (None, None) => None,
    }
}

pub fn name_of(candidate: &TargetCandidate) -> String {
    let id = match candidate.kind {
        TargetKind::Workspace => candidate.workspace_id,
        TargetKind::Tab => candidate.tab_id,
        TargetKind::Surface => {
            return pane_of(candidate).map_or_else(String::new, |pane| pane.selector());
        }
        TargetKind::Client => return candidate.client_id.clone().unwrap_or_default(),
    };
    format!("{}:{}", candidate.kind.label(), id.unwrap_or_default())
}

fn described(candidate: &TargetCandidate) -> String {
    let show = paneflow_program_resume::escape_for_display;
    let label = if candidate.label.is_empty() {
        "?".to_owned()
    } else {
        show(&candidate.label)
    };
    let place = match candidate.place.as_str() {
        "" => String::new(),
        place => format!(" {}", show(place)),
    };
    format!("{}({label}){place}", name_of(candidate))
}

pub fn failure(what: &str, result: &TargetResult) -> CliError {
    let target = &result.query;
    if result.status == TargetStatus::Ambiguous {
        let listed: Vec<String> = result.candidates.iter().map(described).collect();
        let listed = listed.join(", ");
        return CliError::target(if target.trim().is_empty() {
            format!("{} {what}s match: {listed}", result.candidates.len())
        } else {
            format!("ambiguous target '{target}'; matches: {listed}")
        });
    }
    if target.trim().is_empty() {
        let reason = result.reason.as_deref().unwrap_or("nothing is shown");
        return CliError::target(format!("no {what} was named: {reason}"));
    }
    let missed = format!("no {what} matches target '{target}' (not_found)");
    let echo = format!("matches '{}'", target.trim());
    CliError::target(match result.reason.as_deref() {
        Some(reason) if !reason.ends_with(&echo) => format!("{missed}: {reason}"),
        _ => missed,
    })
}

fn missed(result: &TargetResult, reach: Reach) -> CliError {
    let says_how = result
        .reason
        .as_ref()
        .is_some_and(|reason| reason.contains(NAMED_BY_SESSION));
    if result.status == TargetStatus::NotFound && reach == Reach::Workspace && !says_how {
        return CliError::target(format!(
            "no pane of the calling pane's workspace matches target '{}'; \
             --scope all looks in every workspace",
            result.query
        ));
    }
    failure("pane", result)
}

fn the_pane(result: &TargetResult, reach: Reach) -> Result<Pane, CliError> {
    result
        .target
        .as_ref()
        .and_then(pane_of)
        .ok_or_else(|| missed(result, reach))
}

fn found(result: &TargetResult) -> impl Iterator<Item = &TargetCandidate> {
    let is_a_number = result.query.trim().parse::<u64>().is_ok();
    result
        .target
        .iter()
        .chain(result.candidates.iter().filter(move |_| !is_a_number))
}

fn every_pane<'a>(
    candidates: impl Iterator<Item = &'a TargetCandidate>,
    result: &TargetResult,
    reach: Reach,
) -> Result<Vec<Pane>, CliError> {
    let panes: Vec<Pane> = candidates.filter_map(pane_of).collect();
    if panes.is_empty() {
        return Err(missed(result, reach));
    }
    Ok(panes)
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
    resolve_target_scoped(client, target, reach, None)
}

pub(super) fn resolve_target_scoped(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
    scope: Option<&TargetScope>,
) -> Result<Pane, CliError> {
    the_pane(&look_up_scoped(client, target, reach, scope)?, reach)
}

#[cfg(test)]
fn resolve_all(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
) -> Result<Vec<Pane>, CliError> {
    resolve_all_scoped(client, target, reach, None)
}

pub(super) fn resolve_all_scoped(
    client: &impl IpcTransport,
    target: &str,
    reach: Reach,
    scope: Option<&TargetScope>,
) -> Result<Vec<Pane>, CliError> {
    let result = look_up_scoped(client, target, reach, scope)?;
    every_pane(found(&result), &result, reach)
}

pub fn resolve_target_once_drawn(
    client: &impl IpcTransport,
    target: &str,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<Pane>, CliError> {
    look_up_once_drawn(client, target, deadline, poll)?
        .map(|result| the_pane(&result, Reach::OwnWorkspaceFirst))
        .transpose()
}

pub fn resolve_all_once_drawn(
    client: &impl IpcTransport,
    target: &str,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<Vec<Pane>>, CliError> {
    look_up_once_drawn(client, target, deadline, poll)?
        .map(|result| {
            let drawn = found(&result).filter(|candidate| candidate.session.is_some());
            every_pane(drawn, &result, Reach::OwnWorkspaceFirst)
        })
        .transpose()
}

fn look_up_once_drawn(
    client: &impl IpcTransport,
    target: &str,
    deadline: Instant,
    poll: &PollProfile,
) -> Result<Option<TargetResult>, CliError> {
    loop {
        let result = look_up(client, target, Reach::OwnWorkspaceFirst)?;
        let mut matches = result.target.iter().chain(&result.candidates).peekable();
        let waits_to_be_drawn =
            matches.peek().is_some() && matches.all(|candidate| candidate.session.is_none());
        if !waits_to_be_drawn {
            return Ok(Some(result));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(poll.draw_poll);
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use paneflow_api::targets::{
        Directory, LayoutPlaces, SessionFacts, SurfacePlace, TabPlace, WorkspacePlace,
    };

    use super::*;

    const OWN: u64 = 1;
    const OTHER: u64 = 2;

    fn rows(listed: &Value) -> Vec<Value> {
        listed["surfaces"].as_array().cloned().unwrap_or_default()
    }

    fn text(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn session_of(row: &Value) -> String {
        text(&row["session"]).unwrap_or_else(|| format!("session-{}", row["surface_id"]))
    }

    fn undrawn(client: &impl IpcTransport, listed: &[Value]) -> Vec<SurfacePlace> {
        let view = client.call("layout.view", json!({})).unwrap_or_default();
        super::super::headless::worker_layout_of(&view["view"])
            .surfaces
            .into_iter()
            .filter(|surface| {
                !listed
                    .iter()
                    .any(|row| row["surface_id"] == surface.surface_id)
            })
            .map(|surface| SurfacePlace {
                id: surface.surface_id,
                label: surface.name,
                ..SurfacePlace::default()
            })
            .collect()
    }

    fn workspace(id: u64, surfaces: Vec<SurfacePlace>) -> WorkspacePlace {
        WorkspacePlace {
            id,
            label: format!("workspace {id}"),
            active_tab: Some(id * 1000),
            tabs: vec![TabPlace {
                id: id * 1000,
                surfaces,
                ..TabPlace::default()
            }],
            ..WorkspacePlace::default()
        }
    }

    pub fn resolve(client: &impl IpcTransport, params: Value) -> Result<Value, String> {
        resolve_among(client, params, |_| Vec::new())
    }

    pub fn resolve_with_undrawn(
        client: &impl IpcTransport,
        params: Value,
    ) -> Result<Value, String> {
        resolve_among(client, params, |listed| undrawn(client, listed))
    }

    fn resolve_among(
        client: &impl IpcTransport,
        params: Value,
        undrawn: impl FnOnce(&[Value]) -> Vec<SurfacePlace>,
    ) -> Result<Value, String> {
        let asked: ResolveParams =
            serde_json::from_value(params).map_err(|error| error.to_string())?;
        let own = client.call("surface.list", json!({}))?;
        let is_scoped = listing_is_scoped(&own);
        let own = rows(&own);
        let all = if is_scoped {
            rows(&client.call("surface.list", json!({"scope": "all"}))?)
        } else {
            own.clone()
        };
        let place = |row: &Value| {
            Some(SurfacePlace {
                id: row["surface_id"].as_u64()?,
                layer: None,
                session: Some(session_of(row)),
                label: text(&row["name"]),
            })
        };
        let facts = |row: &Value| SessionFacts {
            alias: row["alias"].as_u64().unwrap_or_default(),
            session: session_of(row),
            workspace: None,
            label: text(&row["name"]).unwrap_or_default(),
            cwd: text(&row["cwd"]),
            cmd: text(&row["cmd"]),
        };
        let is_own = |row: &&Value| own.iter().any(|own| own["surface_id"] == row["surface_id"]);
        let mut others: Vec<SurfacePlace> = all
            .iter()
            .filter(|row| !is_own(row))
            .filter_map(place)
            .collect();
        others.extend(undrawn(&all));
        let directory = Directory::new(
            LayoutPlaces {
                active_workspace: Some(OWN),
                workspaces: vec![
                    workspace(OWN, own.iter().filter_map(place).collect()),
                    workspace(OTHER, others),
                ],
            },
            all.iter().map(facts).collect(),
            Vec::new(),
        );
        let context = asked.context.clone().unwrap_or(TargetContext {
            workspace_id: is_scoped.then_some(OWN),
            ..TargetContext::default()
        });
        directory
            .resolve(&asked, &directory.caller_at(&context))
            .map(|result| json!(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Listed(Vec<Value>);

    impl IpcTransport for Listed {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "surface.list" => Ok(json!({"surfaces": self.0})),
                "target.resolve" => testing::resolve(self, params),
                other => Err(format!("unexpected {other}")),
            }
        }
    }

    fn surface(id: u64, name: &str, cmd: &str, cwd: &str) -> Value {
        json!({"surface_id": id, "name": name, "cmd": cmd, "cwd": cwd})
    }

    fn fixtures() -> Listed {
        Listed(vec![
            surface(12, "claude", "claude --resume", "/home/a/proj-backend"),
            surface(18, "claude-2", "claude", "/home/a/proj-frontend"),
            surface(20, "cargo-run", "cargo run", "/home/a/proj-backend"),
        ])
    }

    #[test]
    fn each_form_names_its_pane() {
        for (target, id) in [
            ("20", 20),
            ("surface:18", 18),
            ("claude", 12),
            ("CLAUDE-2", 18),
            ("cargo", 20),
            ("position:2", 18),
            ("cmdline:cargo", 20),
            ("cwd:/home/a/proj-frontend", 18),
            (r"cwd:\home\a\proj-frontend", 18),
        ] {
            assert_eq!(
                resolve_target(&fixtures(), target).unwrap(),
                Pane::of_layout(id),
                "{target}"
            );
        }
    }

    #[test]
    fn a_target_that_names_nothing_exits_with_the_target_code() {
        for target in [
            "",
            " ",
            "a\u{7}",
            "99",
            "nope",
            "cmdline:",
            "cwd:",
            "surface:x",
            "position:0",
            "position:9",
        ] {
            let err = resolve_target(&fixtures(), target).unwrap_err();
            assert_eq!(err.code, super::super::EXIT_TARGET, "{target:?}");
        }
        let err = resolve_target(&fixtures(), "99").unwrap_err();
        assert!(err.message.contains("99"), "got: {}", err.message);
        let err = resolve_target(&fixtures(), "nope").unwrap_err();
        assert!(err.message.contains("no pane matches"));
    }

    #[test]
    fn an_ambiguous_target_lists_its_candidates() {
        for (target, listed) in [
            (
                "cmdline:claude",
                ["surface:12(claude)", "surface:18(claude-2)"],
            ),
            (
                "cwd:/home/a/proj-backend",
                ["surface:12(claude)", "surface:20(cargo-run)"],
            ),
        ] {
            let err = resolve_target(&fixtures(), target).unwrap_err();
            assert_eq!(err.code, super::super::EXIT_TARGET);
            assert!(err.message.contains("ambiguous"), "got: {}", err.message);
            for candidate in listed {
                assert!(err.message.contains(candidate), "got: {}", err.message);
            }
        }
    }

    #[test]
    fn cwd_selector_matches_path_components_not_sibling_prefixes() {
        let surfaces = Listed(vec![
            surface(1, "repo", "sh", "/home/a/repo"),
            surface(2, "child", "sh", "/home/a/repo/api"),
            surface(3, "sibling", "sh", "/home/a/repo2"),
        ]);
        assert_eq!(
            resolve_all(&surfaces, "cwd:/home/a/repo", Reach::All).unwrap(),
            [Pane::of_layout(1), Pane::of_layout(2)]
        );
    }

    #[test]
    fn a_number_shared_with_a_session_outside_the_layout_reaches_the_pane_only() {
        let surfaces = Listed(vec![
            surface(1, "drawn", "sh", "/tmp"),
            json!({"alias": 1, "scope": "host", "session": "lone", "name": "lone"}),
        ]);
        for reach in [Reach::All, Reach::OwnWorkspaceFirst] {
            assert_eq!(
                resolve_all(&surfaces, "1", reach).unwrap(),
                [Pane::of_layout(1)]
            );
        }
        assert_eq!(
            resolve_target(&surfaces, "session:lone").unwrap(),
            Pane::Outside {
                session: "lone".into()
            }
        );
    }

    #[test]
    fn a_place_in_a_list_is_refused_with_the_name_to_use_whatever_the_scope() {
        let surfaces = Listed(vec![
            surface(1, "drawn", "sh", "/tmp"),
            json!({"alias": 2, "scope": "host", "session": "lone", "name": "lone"}),
        ]);
        for reach in [Reach::All, Reach::OwnWorkspaceFirst, Reach::Workspace] {
            let err = resolve_target_in(&surfaces, "2", reach).unwrap_err();
            assert_eq!(err.code, super::super::EXIT_TARGET);
            assert!(err.message.contains("session:<id>"), "{}", err.message);
            assert!(!err.message.contains("--scope all"), "{}", err.message);
        }
    }

    #[test]
    fn a_miss_in_a_scoped_listing_names_the_way_to_other_workspaces() {
        for err in [
            resolve_target_in(&ScopedWindow, "nope", Reach::Workspace).unwrap_err(),
            resolve_all(&ScopedWindow, "nope", Reach::Workspace).unwrap_err(),
        ] {
            assert_eq!(err.code, super::super::EXIT_TARGET);
            assert!(
                err.message.contains("calling pane's workspace"),
                "{}",
                err.message
            );
            assert!(err.message.contains("--scope all"), "{}", err.message);
        }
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
                "target.resolve" => testing::resolve_with_undrawn(self, params),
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
