use crate::methods::hosts::labels_match;
use crate::methods::target::{
    CompleteParams, CompleteResult, NAMED_BY_SESSION, ResolveParams, ResolveResult,
    TargetCandidate, TargetCompletion, TargetContext, TargetForm, TargetKind, TargetResult,
    TargetScope, TargetStatus,
};

const SHORT_ID: usize = 6;
const ID_END: std::ops::RangeInclusive<usize> = 4..=32;
const POSITION: &str = "position:";
const CMDLINE: &str = "cmdline:";
const CWD: &str = "cwd:";
const SESSION: &str = "session:";
const CLIENT_IDS: [&str; 2] = ["client:", "call:"];
const NUMBERED: [(&str, TargetKind); 3] = [
    ("workspace:", TargetKind::Workspace),
    ("tab:", TargetKind::Tab),
    ("surface:", TargetKind::Surface),
];

#[derive(Debug, Clone, Default)]
pub struct SurfacePlace {
    pub id: u64,
    pub layer: Option<u64>,
    pub session: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TabPlace {
    pub id: u64,
    pub label: Option<String>,
    pub focused: Option<u64>,
    pub surfaces: Vec<SurfacePlace>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspacePlace {
    pub id: u64,
    pub durable_id: Option<String>,
    pub label: String,
    pub active_tab: Option<u64>,
    pub tabs: Vec<TabPlace>,
    pub detached: Vec<SurfacePlace>,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutPlaces {
    pub active_workspace: Option<u64>,
    pub workspaces: Vec<WorkspacePlace>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionFacts {
    pub alias: u64,
    pub session: String,
    pub workspace: Option<String>,
    pub label: String,
    pub cwd: Option<String>,
    pub cmd: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ClientFacts {
    pub id: String,
    pub label: String,
    pub program: String,
    pub is_app: bool,
    pub workspaces: Vec<u64>,
}

#[derive(Debug, Clone)]
struct Entry {
    target: TargetCandidate,
    durable_workspace: Option<String>,
    alias: Option<u64>,
    cwd: Option<String>,
    cmd: Option<String>,
    shown: Option<u64>,
    is_app: bool,
    attached: Vec<u64>,
}

impl Entry {
    fn new(kind: TargetKind) -> Self {
        Self {
            target: TargetCandidate {
                kind,
                workspace_id: None,
                tab_id: None,
                layer_id: None,
                surface_id: None,
                session: None,
                client_id: None,
                label: String::new(),
                ordinal: None,
                place: String::new(),
            },
            durable_workspace: None,
            alias: None,
            cwd: None,
            cmd: None,
            shown: None,
            is_app: false,
            attached: Vec::new(),
        }
    }

    fn number(&self) -> Option<u64> {
        match self.target.kind {
            TargetKind::Workspace => self.target.workspace_id,
            TargetKind::Tab => self.target.tab_id,
            TargetKind::Surface => self.target.surface_id,
            TargetKind::Client => None,
        }
    }

    fn long_id(&self) -> Option<&str> {
        self.target
            .session
            .as_deref()
            .or(self.target.client_id.as_deref())
    }

    fn id_ends_with(&self, end: &str) -> bool {
        self.long_id()
            .is_some_and(|id| digits_of(id).ends_with(&digits_of(end)))
    }
}

fn digits_of(id: &str) -> String {
    id.rsplit(':')
        .next()
        .unwrap_or(id)
        .chars()
        .filter(|digit| *digit != '-')
        .map(|digit| digit.to_ascii_lowercase())
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Home {
    id: Option<u64>,
    durable: Option<String>,
    lone_session: Option<String>,
}

impl Home {
    fn holds(&self, entry: &Entry) -> bool {
        match (self.id, entry.target.workspace_id) {
            _ if entry.target.kind == TargetKind::Client => {
                self.id.is_some_and(|id| entry.attached.contains(&id))
            }
            (Some(own), Some(other)) => own == other,
            _ if self.durable.is_some() => self.durable == entry.durable_workspace,
            _ => self.lone_session.is_some() && self.lone_session == entry.target.session,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Caller {
    entry: Option<usize>,
    home: Option<Home>,
    client: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Area {
    home: Option<Home>,
    tab: Option<u64>,
}

impl Area {
    fn covers(&self, entry: &Entry) -> bool {
        self.home.as_ref().is_none_or(|home| home.holds(entry))
            && self.tab.is_none_or(|tab| entry.target.tab_id == Some(tab))
    }

    const fn is_everywhere(&self) -> bool {
        self.home.is_none() && self.tab.is_none()
    }
}

struct Search<'a> {
    caller: &'a Caller,
    area: Area,
}

#[derive(Debug, PartialEq)]
enum Query<'a> {
    Default,
    Full(TargetKind, &'a str),
    Number(&'a str),
    Position(&'a str),
    Cmdline(&'a str),
    Cwd(&'a str),
    Text(&'a str),
}

fn parse(query: &str) -> Query<'_> {
    let query = query.trim();
    if query.is_empty() {
        return Query::Default;
    }
    for (prefix, kind) in NUMBERED {
        if query.starts_with(prefix) {
            return Query::Full(kind, query);
        }
    }
    if query.starts_with(SESSION) {
        return Query::Full(TargetKind::Surface, query);
    }
    if CLIENT_IDS.iter().any(|prefix| query.starts_with(prefix)) {
        return Query::Full(TargetKind::Client, query);
    }
    if let Some(position) = query.strip_prefix(POSITION) {
        return Query::Position(position);
    }
    if let Some(text) = query.strip_prefix(CMDLINE) {
        return Query::Cmdline(text);
    }
    if let Some(path) = query.strip_prefix(CWD) {
        return Query::Cwd(path);
    }
    if is_all_digits(query) {
        Query::Number(query)
    } else {
        Query::Text(query)
    }
}

fn canonical_number(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|number| number.to_string() == text)
}

fn is_all_digits(text: &str) -> bool {
    text.bytes().all(|digit| digit.is_ascii_digit())
}

fn is_id_end(text: &str) -> bool {
    ID_END.contains(&text.len()) && text.bytes().all(|digit| digit.is_ascii_hexdigit())
}

fn starts_ignoring_case(text: &str, prefix: &str) -> bool {
    text.to_lowercase().starts_with(&prefix.to_lowercase())
}

fn path_matches(asked: &str, cwd: &str) -> bool {
    let asked = normalized_path(asked);
    let cwd = normalized_path(cwd);
    cwd == asked
        || cwd
            .strip_prefix(&asked)
            .is_some_and(|rest| asked.ends_with('/') || rest.starts_with('/'))
}

fn normalized_path(raw: &str) -> String {
    let mut path = raw.replace('\\', "/");
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if cfg!(windows) {
        path.make_ascii_lowercase();
    }
    path
}

fn either(kinds: &[TargetKind]) -> String {
    kinds
        .iter()
        .map(|kind| kind.label())
        .collect::<Vec<_>>()
        .join(" or ")
}

fn check_text(field: &str, text: &str) -> Result<(), String> {
    if text.chars().any(char::is_control) {
        return Err(format!("{field} contains a control character"));
    }
    Ok(())
}

fn check(kinds: &[TargetKind], scope: Option<&TargetScope>) -> Result<(), String> {
    if kinds.is_empty() {
        return Err("kinds names nothing to look for".to_owned());
    }
    for (index, kind) in kinds.iter().enumerate() {
        if kinds[..index].contains(kind) {
            return Err(format!("kinds repeats {}", kind.label()));
        }
    }
    if kinds.contains(&TargetKind::Client) && kinds.len() > 1 {
        return Err("client cannot be mixed with another kind".to_owned());
    }
    let Some(scope) = scope else {
        return Ok(());
    };
    if kinds.contains(&TargetKind::Workspace) {
        return Err("scope is not allowed when kinds holds workspace".to_owned());
    }
    if scope.tab.is_some() && kinds != [TargetKind::Surface] {
        return Err("scope.tab is only allowed when kinds is surface alone".to_owned());
    }
    for (field, text) in [
        ("scope.workspace", &scope.workspace),
        ("scope.tab", &scope.tab),
    ] {
        if let Some(text) = text {
            check_text(field, text)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct Directory {
    entries: Vec<Entry>,
    active_workspace: Option<u64>,
}

impl Directory {
    pub fn new(
        layout: LayoutPlaces,
        sessions: Vec<SessionFacts>,
        clients: Vec<ClientFacts>,
    ) -> Self {
        let mut directory = Self {
            entries: Vec::new(),
            active_workspace: layout.active_workspace,
        };
        for (index, workspace) in layout.workspaces.into_iter().enumerate() {
            directory.add_workspace(index as u64 + 1, workspace);
        }
        for facts in sessions {
            directory.add_session(facts);
        }
        directory.entries.extend(clients.into_iter().map(|client| {
            let mut entry = Entry::new(TargetKind::Client);
            entry.target.client_id = Some(client.id);
            entry.target.label = client.label;
            entry.target.place = client.program;
            entry.is_app = client.is_app;
            entry.attached = client.workspaces;
            entry
        }));
        directory
    }

    fn add_workspace(&mut self, ordinal: u64, workspace: WorkspacePlace) {
        let entry_in = |kind| {
            let mut entry = Entry::new(kind);
            entry.target.workspace_id = Some(workspace.id);
            entry.durable_workspace.clone_from(&workspace.durable_id);
            entry
        };
        let surface = |surface: SurfacePlace| {
            let mut entry = entry_in(TargetKind::Surface);
            entry.target.surface_id = Some(surface.id);
            entry.target.layer_id = surface.layer;
            entry.target.session = surface.session;
            entry.target.label = surface.label.unwrap_or_default();
            entry
        };
        let mut held = entry_in(TargetKind::Workspace);
        held.target.label.clone_from(&workspace.label);
        held.target.ordinal = Some(ordinal);
        held.shown = workspace.active_tab;
        self.entries.push(held);
        for (index, tab) in workspace.tabs.into_iter().enumerate() {
            let position = index as u64 + 1;
            let mut held = entry_in(TargetKind::Tab);
            held.target.tab_id = Some(tab.id);
            held.target.label = tab.label.unwrap_or_default();
            held.target.ordinal = Some(position);
            held.target.place = format!("in {}", workspace.label);
            held.shown = tab.focused;
            self.entries.push(held);
            for (index, place) in tab.surfaces.into_iter().enumerate() {
                let mut held = surface(place);
                held.target.tab_id = Some(tab.id);
                held.target.ordinal = Some(index as u64 + 1);
                held.target.place = format!("tab {position} of {}", workspace.label);
                self.entries.push(held);
            }
        }
        for place in workspace.detached {
            let mut held = surface(place);
            held.target.place = format!("detached in {}", workspace.label);
            self.entries.push(held);
        }
    }

    fn add_session(&mut self, facts: SessionFacts) {
        let shown = self
            .entries
            .iter_mut()
            .find(|entry| entry.target.session.as_deref() == Some(facts.session.as_str()));
        if let Some(entry) = shown {
            entry.cwd = facts.cwd;
            entry.cmd = facts.cmd;
            if entry.target.label.is_empty() {
                entry.target.label = facts.label;
            }
            return;
        }
        let mut entry = Entry::new(TargetKind::Surface);
        entry.target.workspace_id = self.workspace_of_durable(facts.workspace.as_deref());
        entry.target.session = Some(facts.session);
        entry.target.label = facts.label;
        entry.target.place = "outside the layout".to_owned();
        entry.durable_workspace = facts.workspace;
        entry.alias = Some(facts.alias);
        entry.cwd = facts.cwd;
        entry.cmd = facts.cmd;
        self.entries.push(entry);
    }

    fn workspace_of_durable(&self, durable: Option<&str>) -> Option<u64> {
        let durable = durable?;
        self.entries
            .iter()
            .find(|entry| {
                entry.target.kind == TargetKind::Workspace
                    && entry.durable_workspace.as_deref() == Some(durable)
            })
            .and_then(Entry::number)
    }

    fn numbered(&self, kind: TargetKind, number: u64) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.target.kind == kind && entry.number() == Some(number))
    }

    pub fn caller_in_pane(&self, session: &str, workspace: Option<&str>) -> Caller {
        let entry = self
            .entries
            .iter()
            .position(|entry| entry.target.session.as_deref() == Some(session));
        let home = entry.and_then(|entry| self.home_of(entry)).or_else(|| {
            workspace.map(|durable| Home {
                id: self.workspace_of_durable(Some(durable)),
                durable: Some(durable.to_owned()),
                lone_session: None,
            })
        });
        Caller {
            entry,
            home,
            client: None,
        }
    }

    pub fn caller_at(&self, context: &TargetContext) -> Caller {
        let entry = context
            .surface_id
            .and_then(|surface| self.numbered(TargetKind::Surface, surface));
        let home = entry
            .or_else(|| self.numbered(TargetKind::Workspace, context.workspace_id?))
            .and_then(|entry| self.home_of(entry));
        Caller {
            entry,
            home,
            client: context.client_id.clone(),
        }
    }

    fn home_of(&self, entry: usize) -> Option<Home> {
        let entry = &self.entries[entry];
        let in_a_workspace =
            entry.target.workspace_id.is_some() || entry.durable_workspace.is_some();
        let home = Home {
            id: entry.target.workspace_id,
            durable: entry.durable_workspace.clone(),
            lone_session: entry.target.session.clone().filter(|_| !in_a_workspace),
        };
        (home != Home::default()).then_some(home)
    }

    pub fn resolve(&self, asked: &ResolveParams, caller: &Caller) -> Result<ResolveResult, String> {
        check(&asked.kinds, asked.scope.as_ref())?;
        for (index, query) in asked.queries.iter().enumerate() {
            check_text(&format!("queries[{index}]"), query)?;
        }
        let area = self.area(asked.scope.as_ref(), caller);
        let results = asked
            .queries
            .iter()
            .map(|query| match &area {
                Ok(area) => {
                    let search = Search {
                        caller,
                        area: area.clone(),
                    };
                    self.settle(query, self.find(&asked.kinds, query, &search))
                }
                Err(failed) => TargetResult {
                    query: query.clone(),
                    ..(**failed).clone()
                },
            })
            .collect();
        Ok(ResolveResult { results })
    }

    fn settle(&self, query: &str, found: Result<Vec<usize>, String>) -> TargetResult {
        let answer = |status| TargetResult {
            query: query.to_owned(),
            status,
            target: None,
            reason: None,
            candidates: Vec::new(),
        };
        match found {
            Err(reason) => TargetResult {
                reason: Some(reason),
                ..answer(TargetStatus::NotFound)
            },
            Ok(found) => match found.as_slice() {
                [one] => TargetResult {
                    target: Some(self.entries[*one].target.clone()),
                    ..answer(TargetStatus::Resolved)
                },
                several => TargetResult {
                    reason: Some(format!("{} matches", several.len())),
                    candidates: several
                        .iter()
                        .map(|entry| self.entries[*entry].target.clone())
                        .collect(),
                    ..answer(TargetStatus::Ambiguous)
                },
            },
        }
    }

    fn area(
        &self,
        scope: Option<&TargetScope>,
        caller: &Caller,
    ) -> Result<Area, Box<TargetResult>> {
        let mut search = Search {
            caller,
            area: Area::default(),
        };
        let Some(scope) = scope else {
            return Ok(search.area);
        };
        match scope.workspace.as_deref().map(str::trim) {
            None => {}
            Some("") => search.area.home.clone_from(&caller.home),
            Some(workspace) => {
                search.area = self.narrowed(TargetKind::Workspace, workspace, &search)?;
            }
        }
        if let Some(tab) = &scope.tab {
            search.area = self.narrowed(TargetKind::Tab, tab, &search)?;
        }
        Ok(search.area)
    }

    fn narrowed(
        &self,
        kind: TargetKind,
        query: &str,
        search: &Search<'_>,
    ) -> Result<Area, Box<TargetResult>> {
        let mut result = self.settle(query, self.find(&[kind], query, search));
        let Some(target) = result.target.take() else {
            let reason = result.reason.take().unwrap_or_default();
            result.reason = Some(format!("scope.{}: {reason}", kind.label()));
            return Err(Box::new(result));
        };
        Ok(Area {
            home: target
                .workspace_id
                .and_then(|id| self.numbered(TargetKind::Workspace, id))
                .and_then(|entry| self.home_of(entry)),
            tab: target.tab_id,
        })
    }

    fn pool(&self, kinds: &[TargetKind], covers: impl Fn(&Entry) -> bool) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| kinds.contains(&entry.target.kind) && covers(entry))
            .map(|(index, _)| index)
            .collect()
    }

    fn pools(&self, kinds: &[TargetKind], search: &Search<'_>) -> Vec<Vec<usize>> {
        let everything = self.pool(kinds, |entry| search.area.covers(entry));
        match &search.caller.home {
            Some(home) if search.area.is_everywhere() && !kinds.contains(&TargetKind::Client) => {
                let own = self.pool(kinds, |entry| {
                    entry.target.kind == TargetKind::Workspace || home.holds(entry)
                });
                vec![own, everything]
            }
            _ => vec![everything],
        }
    }

    fn find(
        &self,
        kinds: &[TargetKind],
        query: &str,
        search: &Search<'_>,
    ) -> Result<Vec<usize>, String> {
        let pools = self.pools(kinds, search);
        let nothing = || format!("no {} matches '{}'", either(kinds), query.trim());
        let among =
            |test: &dyn Fn(&Entry) -> bool| self.first_among(&pools, test).ok_or_else(nothing);
        let surfaces_only = |name: &str| {
            if kinds.contains(&TargetKind::Surface) {
                Ok(())
            } else {
                Err(format!("{name} only names surfaces"))
            }
        };
        match parse(query) {
            Query::Default => self
                .default_of(kinds, search)
                .map_err(|reason| reason.to_owned()),
            Query::Full(kind, id) => self.by_full_id(kinds, kind, id, search),
            Query::Number(digits) => self.by_number(kinds, &pools, digits, search),
            Query::Position(position) => {
                let position = position
                    .parse::<u64>()
                    .ok()
                    .filter(|position| *position > 0)
                    .ok_or("a position is a number from 1")?;
                let found = self.at_positions(kinds, search, |ordinal| ordinal == position);
                if found.is_empty() {
                    return Err(format!("no {} is at position {position}", either(kinds)));
                }
                Ok(found)
            }
            Query::Cmdline(text) => {
                surfaces_only(CMDLINE)?;
                if text.is_empty() {
                    return Err("cmdline: needs a part of the name of a program".to_owned());
                }
                let needle = text.to_lowercase();
                among(&|entry| {
                    entry
                        .cmd
                        .as_ref()
                        .is_some_and(|cmd| cmd.to_lowercase().contains(&needle))
                })
            }
            Query::Cwd(path) => {
                surfaces_only(CWD)?;
                if path.is_empty() {
                    return Err("cwd: needs the path of a folder".to_owned());
                }
                among(&|entry| {
                    entry
                        .cwd
                        .as_ref()
                        .is_some_and(|cwd| path_matches(path, cwd))
                })
            }
            Query::Text(text) => self.by_text(&pools, text).ok_or_else(nothing),
        }
    }

    fn those(&self, pool: &[usize], test: &dyn Fn(&Entry) -> bool) -> Vec<usize> {
        pool.iter()
            .copied()
            .filter(|entry| test(&self.entries[*entry]))
            .collect()
    }

    fn by_number(
        &self,
        kinds: &[TargetKind],
        pools: &[Vec<usize>],
        digits: &str,
        search: &Search<'_>,
    ) -> Result<Vec<usize>, String> {
        let number = canonical_number(digits);
        let by_id = number.map_or_else(Vec::new, |number| {
            self.pool(kinds, |entry| entry.number() == Some(number))
        });
        if !by_id.is_empty() {
            let covered = self.those(&by_id, &|entry| search.area.covers(entry));
            return if covered.is_empty() {
                Err(format!("{digits} is outside the scope"))
            } else {
                Ok(covered)
            };
        }
        self.first_among(pools, &|entry| {
            labels_match(entry.target.label.trim(), digits)
        })
        .or_else(|| {
            if kinds == [TargetKind::Client] && is_id_end(digits) {
                self.first_among(pools, &|entry| entry.id_ends_with(digits))
            } else {
                None
            }
        })
        .ok_or_else(|| {
            let is_a_place =
                number.is_some() && !self.pool(kinds, |entry| entry.alias == number).is_empty();
            if is_a_place {
                format!("{digits} is only a place in a list; {NAMED_BY_SESSION}")
            } else {
                format!("no {} matches '{digits}'", either(kinds))
            }
        })
    }

    fn first_among(
        &self,
        pools: &[Vec<usize>],
        test: &dyn Fn(&Entry) -> bool,
    ) -> Option<Vec<usize>> {
        pools
            .iter()
            .map(|pool| self.those(pool, test))
            .find(|found| !found.is_empty())
    }

    fn by_text(&self, pools: &[Vec<usize>], text: &str) -> Option<Vec<usize>> {
        let steps: [&dyn Fn(&Entry) -> bool; 3] = [
            &|entry| labels_match(entry.target.label.trim(), text),
            &|entry| starts_ignoring_case(entry.target.label.trim(), text),
            &|entry| is_id_end(text) && entry.id_ends_with(text),
        ];
        steps.iter().find_map(|step| self.first_among(pools, step))
    }

    fn by_full_id(
        &self,
        kinds: &[TargetKind],
        kind: TargetKind,
        id: &str,
        search: &Search<'_>,
    ) -> Result<Vec<usize>, String> {
        let names_its_workspace = kind == TargetKind::Surface
            && kinds.contains(&TargetKind::Workspace)
            && !kinds.contains(&kind);
        if !kinds.contains(&kind) && !names_its_workspace {
            return Err(format!(
                "'{id}' is the id of a {}, not of a {}",
                kind.label(),
                either(kinds)
            ));
        }
        let missing = || format!("no {} has the id '{id}'", kind.label());
        let found = if kind == TargetKind::Client {
            self.entries
                .iter()
                .position(|entry| entry.target.client_id.as_deref() == Some(id))
        } else if let Some(session) = id.strip_prefix(SESSION) {
            self.entries
                .iter()
                .position(|entry| entry.target.session.as_deref() == Some(session))
        } else {
            let number = id
                .split_once(':')
                .and_then(|(_, number)| canonical_number(number))
                .ok_or_else(|| format!("'{id}' is not a valid {} id", kind.label()))?;
            self.numbered(kind, number)
        }
        .filter(|entry| search.area.covers(&self.entries[*entry]))
        .ok_or_else(missing)?;
        if !names_its_workspace {
            return Ok(vec![found]);
        }
        self.entries[found]
            .target
            .workspace_id
            .and_then(|workspace| self.numbered(TargetKind::Workspace, workspace))
            .map(|workspace| vec![workspace])
            .ok_or_else(|| format!("'{id}' is in no workspace"))
    }

    fn workspace_in_view(&self, search: &Search<'_>) -> Option<usize> {
        let home = search.area.home.as_ref().or(search.caller.home.as_ref());
        let id = match home {
            Some(home) => home.id,
            None => self.active_workspace,
        }?;
        self.numbered(TargetKind::Workspace, id)
    }

    fn tab_in_view(&self, search: &Search<'_>) -> Option<usize> {
        let workspace = &self.entries[self.workspace_in_view(search)?];
        let of_the_caller = || {
            let caller = &self.entries[search.caller.entry?];
            caller
                .target
                .tab_id
                .filter(|_| caller.target.workspace_id == workspace.target.workspace_id)
        };
        let tab = search.area.tab.or_else(of_the_caller).or(workspace.shown)?;
        self.numbered(TargetKind::Tab, tab)
    }

    fn at_positions(
        &self,
        kinds: &[TargetKind],
        search: &Search<'_>,
        wanted: impl Fn(u64) -> bool,
    ) -> Vec<usize> {
        let workspace = self
            .workspace_in_view(search)
            .and_then(|entry| self.entries[entry].number());
        let tab = self
            .tab_in_view(search)
            .and_then(|entry| self.entries[entry].number());
        self.pool(kinds, |entry| {
            let target = &entry.target;
            target.ordinal.is_some_and(&wanted)
                && match target.kind {
                    TargetKind::Workspace => true,
                    TargetKind::Tab => workspace.is_some() && target.workspace_id == workspace,
                    TargetKind::Surface => tab.is_some() && target.tab_id == tab,
                    TargetKind::Client => false,
                }
        })
    }

    fn default_of(
        &self,
        kinds: &[TargetKind],
        search: &Search<'_>,
    ) -> Result<Vec<usize>, &'static str> {
        let found = if kinds.contains(&TargetKind::Client) {
            let pool = self.pool(kinds, |entry| search.area.covers(entry));
            let own = self.those(&pool, &|entry| {
                search.caller.client.is_some() && entry.target.client_id == search.caller.client
            });
            let chosen = if own.is_empty() {
                self.those(&pool, &|entry| entry.is_app)
            } else {
                own
            };
            return if chosen.is_empty() {
                Err("no app is connected")
            } else {
                Ok(chosen)
            };
        } else if kinds.contains(&TargetKind::Surface) {
            search
                .caller
                .entry
                .filter(|entry| search.area.covers(&self.entries[*entry]))
                .or_else(|| {
                    let tab = &self.entries[self.tab_in_view(search)?];
                    self.numbered(TargetKind::Surface, tab.shown?)
                })
        } else if kinds.contains(&TargetKind::Tab) {
            self.tab_in_view(search)
        } else {
            self.workspace_in_view(search)
        };
        found
            .map(|entry| vec![entry])
            .ok_or("there is nothing to choose by default")
    }

    pub fn complete(
        &self,
        asked: &CompleteParams,
        caller: &Caller,
    ) -> Result<CompleteResult, String> {
        check(&asked.kinds, asked.scope.as_ref())?;
        check_text("prefix", &asked.prefix)?;
        let Ok(area) = self.area(asked.scope.as_ref(), caller) else {
            return Ok(CompleteResult::default());
        };
        let search = Search { caller, area };
        let prefix = asked.prefix.trim();
        let completions = asked
            .kinds
            .iter()
            .flat_map(|kind| self.completions_of(*kind, prefix, &search))
            .collect();
        Ok(CompleteResult { completions })
    }

    fn completions_of(
        &self,
        kind: TargetKind,
        prefix: &str,
        search: &Search<'_>,
    ) -> Vec<TargetCompletion> {
        let pool = self
            .pools(&[kind], search)
            .into_iter()
            .next()
            .unwrap_or_default();
        let offer = |entry: usize, value: String, form| TargetCompletion {
            value,
            form,
            target: self.entries[entry].target.clone(),
        };
        let mut labels: Vec<TargetCompletion> = self
            .those(&pool, &|entry| {
                let label = entry.target.label.trim();
                starts_ignoring_case(label, prefix) && self.reads_as_a_label(kind, label)
            })
            .into_iter()
            .map(|entry| {
                let label = self.entries[entry].target.label.trim().to_owned();
                offer(entry, label, TargetForm::Label)
            })
            .collect();
        labels.sort_by_cached_key(|label| label.value.to_lowercase());
        let positions = self
            .at_positions(&[kind], search, |ordinal| {
                format!("{POSITION}{ordinal}").starts_with(prefix)
            })
            .into_iter()
            .map(|entry| {
                let ordinal = self.entries[entry].target.ordinal.unwrap_or_default();
                offer(entry, format!("{POSITION}{ordinal}"), TargetForm::Position)
            });
        let mut ids: Vec<(Option<u64>, TargetCompletion)> = pool
            .iter()
            .filter_map(|entry| {
                let (number, value) = self.id_offered(*entry, prefix)?;
                Some((number, offer(*entry, value, TargetForm::Id)))
            })
            .collect();
        ids.sort_by(|(left, a), (right, b)| {
            (left.is_none(), left, &a.value).cmp(&(right.is_none(), right, &b.value))
        });
        labels
            .into_iter()
            .chain(positions)
            .chain(ids.into_iter().map(|(_, id)| id))
            .collect()
    }

    fn reads_as_a_label(&self, kind: TargetKind, label: &str) -> bool {
        !label.chars().any(char::is_control)
            && match parse(label) {
                Query::Text(_) => true,
                Query::Number(digits) => !self.entries.iter().any(|entry| {
                    entry.target.kind == kind
                        && entry.number().map(|id| id.to_string()) == Some(digits.to_owned())
                }),
                _ => false,
            }
    }

    fn id_offered(&self, entry: usize, prefix: &str) -> Option<(Option<u64>, String)> {
        let entry = &self.entries[entry];
        if let Some(number) = entry.number() {
            let explicit = format!("{}:", entry.target.kind.label());
            let value = if prefix.starts_with(&explicit) {
                format!("{explicit}{number}")
            } else {
                number.to_string()
            };
            return value.starts_with(prefix).then_some((Some(number), value));
        }
        let digits = digits_of(entry.long_id()?);
        let short = (SHORT_ID..=*ID_END.end())
            .map_while(|length| digits.get(digits.len().checked_sub(length)?..))
            .find(|end| is_id_end(end) && !is_all_digits(end))?;
        short
            .starts_with(&prefix.to_ascii_lowercase())
            .then(|| (None, short.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const LAST: &str = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6";
    const ALONE: &str = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3cafe01";
    const LOOSE: &str = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e777";
    const DESK: &str = "client:7d1f1f3e-5b1c-4a53-9a55-00000000aa11";
    const LAPTOP: &str = "client:7d1f1f3e-5b1c-4a53-9a55-00000000bb11";

    fn surface(id: u64, label: Option<&str>, session: Option<&str>) -> SurfacePlace {
        SurfacePlace {
            id,
            layer: (id == 13).then_some(90),
            session: session.map(str::to_owned),
            label: label.map(str::to_owned),
        }
    }

    fn session(alias: u64, id: &str, workspace: Option<&str>, facts: [&str; 3]) -> SessionFacts {
        SessionFacts {
            alias,
            session: id.to_owned(),
            workspace: workspace.map(str::to_owned),
            label: facts[0].to_owned(),
            cwd: Some(facts[1].to_owned()),
            cmd: Some(facts[2].to_owned()),
        }
    }

    fn directory() -> Directory {
        let layout = LayoutPlaces {
            active_workspace: Some(2),
            workspaces: vec![
                WorkspacePlace {
                    id: 1,
                    durable_id: Some("w-api".into()),
                    label: "api".into(),
                    active_tab: Some(3),
                    tabs: vec![
                        TabPlace {
                            id: 3,
                            label: Some("Build".into()),
                            focused: Some(12),
                            surfaces: vec![
                                surface(11, Some("claude"), Some("s-11")),
                                surface(12, Some("claude-2"), Some(LAST)),
                                surface(13, Some("2"), None),
                            ],
                        },
                        TabPlace {
                            id: 4,
                            label: None,
                            focused: Some(14),
                            surfaces: vec![surface(14, None, Some("s-14"))],
                        },
                    ],
                    detached: vec![surface(15, Some("aside"), None)],
                },
                WorkspacePlace {
                    id: 2,
                    durable_id: Some("w-web".into()),
                    label: "web".into(),
                    active_tab: Some(6),
                    tabs: vec![
                        TabPlace {
                            id: 5,
                            label: Some("build".into()),
                            focused: None,
                            surfaces: vec![surface(16, Some("Claude"), Some("s-16"))],
                        },
                        TabPlace {
                            id: 6,
                            label: Some("logs".into()),
                            focused: Some(18),
                            surfaces: vec![
                                surface(17, Some("web-server"), Some("s-17")),
                                surface(18, Some("tests"), Some("s-18")),
                            ],
                        },
                    ],
                    detached: Vec::new(),
                },
            ],
        };
        let sessions = vec![
            session(1, "s-11", Some("w-api"), ["sh", "/work/repo", "claude"]),
            session(2, LAST, Some("w-api"), ["sh", "/work/repo/api", "claude"]),
            session(3, "s-14", Some("w-api"), ["zsh", "/work/repo2", "vim"]),
            session(16, ALONE, Some("w-api"), ["stray", "/elsewhere", "sleep"]),
            session(17, LOOSE, None, ["loose", "/elsewhere", "top"]),
        ];
        let client = |id: &str, label: &str, is_app, workspaces: &[u64]| ClientFacts {
            id: id.into(),
            label: label.into(),
            program: "Paneflow 1".into(),
            is_app,
            workspaces: workspaces.to_vec(),
        };
        Directory::new(
            layout,
            sessions,
            vec![
                client(DESK, "Desk", true, &[1, 2]),
                client(LAPTOP, "laptop", false, &[2]),
            ],
        )
    }

    fn ask(kinds: Value, query: &str, caller: &Caller, scope: Value) -> TargetResult {
        let asked = json!({"kinds": kinds, "queries": [query], "scope": scope});
        directory()
            .resolve(&serde_json::from_value(asked).unwrap(), caller)
            .unwrap()
            .results
            .remove(0)
    }

    fn named(target: &TargetCandidate) -> String {
        match (target.kind, target.surface_id) {
            (TargetKind::Workspace, _) => format!("workspace:{}", target.workspace_id.unwrap()),
            (TargetKind::Tab, _) => format!("tab:{}", target.tab_id.unwrap()),
            (TargetKind::Surface, Some(id)) => format!("surface:{id}"),
            (TargetKind::Surface, None) => target.session.clone().unwrap(),
            (TargetKind::Client, _) => target.label.clone(),
        }
    }

    fn found(kinds: Value, query: &str, caller: &Caller, scope: Value) -> Vec<String> {
        let result = ask(kinds, query, caller, scope);
        match result.status {
            TargetStatus::Resolved => vec![named(&result.target.unwrap())],
            TargetStatus::NotFound => {
                assert!(result.reason.is_some_and(|reason| !reason.is_empty()));
                Vec::new()
            }
            TargetStatus::Ambiguous => {
                assert!(result.target.is_none());
                result.candidates.iter().map(named).collect()
            }
        }
    }

    fn nowhere() -> Caller {
        Caller::default()
    }

    fn in_api() -> Caller {
        directory().caller_in_pane("s-11", Some("w-api"))
    }

    #[test]
    fn a_name_is_an_id_then_a_label_then_the_start_of_one_then_the_end_of_a_long_id() {
        for (kind, query, expected) in [
            ("surface", "11", &["surface:11"][..]),
            ("surface", "2", &["surface:13"]),
            ("surface", "surface:11", &["surface:11"]),
            ("surface", "surface:2", &[]),
            ("surface", "tests", &["surface:18"]),
            ("surface", "TESTS", &["surface:18"]),
            ("surface", "claude", &["surface:11", "surface:16"]),
            ("surface", "zsh", &["surface:14"]),
            ("surface", "web", &["surface:17"]),
            ("surface", "d4e5f6", &["surface:12"]),
            ("surface", "D4E5F6", &["surface:12"]),
            ("surface", "5f6", &[]),
            ("surface", "cafe01", &[ALONE]),
            ("surface", "session:s-11", &["surface:11"]),
            ("surface", "session:d4e5f6", &[]),
            ("surface", "aside", &["surface:15"]),
            ("tab", "4", &["tab:4"]),
            ("tab", "logs", &["tab:6"]),
            ("tab", "build", &["tab:3", "tab:5"]),
            ("tab", "11", &[]),
            ("tab", "surface:11", &[]),
            ("workspace", "2", &["workspace:2"]),
            ("workspace", "API", &["workspace:1"]),
            ("workspace", "surface:18", &["workspace:2"]),
            ("workspace", "session:s-11", &["workspace:1"]),
            ("client", DESK, &["Desk"]),
            ("client", "desk", &["Desk"]),
            ("client", "00bb11", &["laptop"]),
            ("client", "position:1", &[]),
        ] {
            assert_eq!(
                found(json!([kind]), query, &nowhere(), Value::Null),
                expected,
                "{kind} {query}"
            );
        }
        assert_eq!(
            found(
                json!(["workspace", "tab", "surface"]),
                "position:1",
                &nowhere(),
                Value::Null
            ),
            ["workspace:1", "tab:5", "surface:17"]
        );
    }

    #[test]
    fn a_number_is_the_surface_with_that_id_whatever_the_places_in_a_list() {
        let one = |caller: &Caller, scope: Value| found(json!(["surface"]), "16", caller, scope);
        let in_web = directory().caller_in_pane("s-16", Some("w-web"));
        for caller in [&nowhere(), &in_api(), &in_web] {
            assert_eq!(one(caller, Value::Null), ["surface:16"]);
        }
        assert_eq!(one(&in_web, json!({"workspace": ""})), ["surface:16"]);
    }

    #[test]
    fn a_position_counts_from_one_in_the_scope_then_the_callers_place_then_what_is_shown() {
        let at = |kind: &str, query: &str, caller: &Caller, scope: Value| {
            found(json!([kind]), query, caller, scope)
        };
        assert_eq!(
            at("workspace", "position:2", &in_api(), Value::Null),
            ["workspace:2"]
        );
        assert_eq!(at("tab", "position:2", &nowhere(), Value::Null), ["tab:6"]);
        assert_eq!(at("tab", "position:2", &in_api(), Value::Null), ["tab:4"]);
        assert_eq!(
            at("surface", "position:2", &nowhere(), Value::Null),
            ["surface:18"]
        );
        assert_eq!(
            at("surface", "position:2", &in_api(), Value::Null),
            ["surface:12"]
        );
        assert_eq!(
            at(
                "surface",
                "position:1",
                &in_api(),
                json!({"tab": "position:2"})
            ),
            ["surface:14"]
        );
        assert_eq!(
            at(
                "surface",
                "position:2",
                &in_api(),
                json!({"workspace": "web"})
            ),
            ["surface:18"]
        );
        for wrong in ["position:0", "position:", "position:x", "position:9"] {
            assert!(
                at("surface", wrong, &in_api(), Value::Null).is_empty(),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_program_and_a_folder_name_surfaces_only() {
        let one = |kind: &str, query: &str| found(json!([kind]), query, &nowhere(), Value::Null);
        assert_eq!(
            one("surface", "cmdline:CLAUDE"),
            ["surface:11", "surface:12"]
        );
        assert_eq!(
            one("surface", "cwd:/work/repo/"),
            ["surface:11", "surface:12"]
        );
        assert_eq!(one("surface", r"cwd:\work\repo2"), ["surface:14"]);
        for (kind, query) in [
            ("tab", "cmdline:claude"),
            ("surface", "cmdline:"),
            ("surface", "cwd:"),
        ] {
            assert!(one(kind, query).is_empty(), "{query}");
        }
    }

    #[test]
    fn a_caller_finds_its_own_workspace_first_and_a_scope_stops_there() {
        let surface =
            |query: &str, scope: Value| found(json!(["surface"]), query, &in_api(), scope);
        let own = json!({"workspace": ""});
        assert_eq!(surface("claude", Value::Null), ["surface:11"]);
        assert_eq!(surface("tests", Value::Null), ["surface:18"]);
        assert!(surface("tests", own.clone()).is_empty());
        assert!(surface("18", own.clone()).is_empty());
        assert_eq!(surface("stray", own.clone()), [ALONE]);
        assert_eq!(
            surface("claude", json!({"workspace": "web"})),
            ["surface:16"]
        );
        assert_eq!(
            surface("claude", json!({"workspace": "surface:18"})),
            ["surface:16"]
        );
        assert_eq!(
            found(json!(["surface"]), "tests", &nowhere(), own.clone()),
            ["surface:18"]
        );
        let alone = directory().caller_in_pane(LOOSE, None);
        assert_eq!(
            found(json!(["surface"]), "loose", &alone, own.clone()),
            [LOOSE]
        );
        assert!(found(json!(["surface"]), "tests", &alone, own).is_empty());
        let missed = ask(
            json!(["surface"]),
            "tests",
            &in_api(),
            json!({"workspace": "nope"}),
        );
        assert_eq!(missed.query, "tests");
        assert!(missed.reason.unwrap().starts_with("scope.workspace: "));
        assert_eq!(
            found(
                json!(["client"]),
                "laptop",
                &nowhere(),
                json!({"workspace": "api"})
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_empty_name_is_the_place_of_the_caller_or_what_is_shown() {
        let default = |kinds: Value, caller: &Caller| found(kinds, " ", caller, Value::Null);
        assert_eq!(
            default(json!(["surface", "tab"]), &in_api()),
            ["surface:11"]
        );
        assert_eq!(default(json!(["tab", "workspace"]), &in_api()), ["tab:3"]);
        assert_eq!(default(json!(["workspace"]), &in_api()), ["workspace:1"]);
        assert_eq!(default(json!(["surface"]), &nowhere()), ["surface:18"]);
        assert_eq!(default(json!(["workspace"]), &nowhere()), ["workspace:2"]);
        assert_eq!(default(json!(["client"]), &nowhere()), ["Desk"]);
        let context =
            |context: Value| directory().caller_at(&serde_json::from_value(context).unwrap());
        let on_a_laptop = context(json!({"client_id": LAPTOP}));
        assert_eq!(default(json!(["client"]), &on_a_laptop), ["laptop"]);
        let gone = context(json!({"surface_id": 99, "workspace_id": 1}));
        assert_eq!(default(json!(["workspace"]), &gone), ["workspace:1"]);
        assert_eq!(default(json!(["surface"]), &gone), ["surface:12"]);
        assert_eq!(
            found(json!(["surface"]), "", &in_api(), json!({"tab": "4"})),
            ["surface:14"]
        );
    }

    #[test]
    fn a_candidate_says_where_it_is() {
        let told = |query: &str| {
            let result = ask(json!(["surface"]), query, &nowhere(), Value::Null);
            serde_json::to_value(result.target.unwrap()).unwrap()
        };
        assert_eq!(
            told("13"),
            json!({"kind": "surface", "workspace_id": 1, "tab_id": 3, "layer_id": 90,
                "surface_id": 13, "label": "2", "ordinal": 3, "where": "tab 1 of api"})
        );
        assert_eq!(told("aside")["where"], "detached in api");
        assert_eq!(told("stray")["where"], "outside the layout");
        assert_eq!(told("stray")["workspace_id"], 1);
    }

    #[test]
    fn a_request_that_makes_no_sense_is_refused() {
        for (asked, reason) in [
            (json!({"kinds": [], "queries": ["a"]}), "nothing"),
            (
                json!({"kinds": ["tab", "tab"], "queries": []}),
                "repeats tab",
            ),
            (json!({"kinds": ["client", "tab"], "queries": []}), "mixed"),
            (
                json!({"kinds": ["workspace"], "queries": [], "scope": {}}),
                "workspace",
            ),
            (
                json!({"kinds": ["tab"], "queries": [], "scope": {"tab": "3"}}),
                "scope.tab",
            ),
            (
                json!({"kinds": ["tab"], "queries": ["a", "b\n"]}),
                "queries[1]",
            ),
            (
                json!({"kinds": ["tab"], "queries": [], "scope": {"workspace": "\u{7}"}}),
                "scope.workspace",
            ),
        ] {
            let refused = directory()
                .resolve(&serde_json::from_value(asked.clone()).unwrap(), &nowhere())
                .unwrap_err();
            assert!(refused.contains(reason), "{asked}: {refused}");
        }
    }

    fn completed(asked: Value, caller: &Caller) -> Vec<String> {
        directory()
            .complete(&serde_json::from_value(asked).unwrap(), caller)
            .unwrap()
            .completions
            .into_iter()
            .map(|completion| completion.value)
            .collect()
    }

    #[test]
    fn completions_are_labels_then_positions_then_ids_of_the_callers_workspace() {
        assert_eq!(
            completed(json!({"kinds": ["tab", "surface"]}), &in_api()),
            [
                "Build",
                "position:1",
                "position:2",
                "3",
                "4",
                "2",
                "aside",
                "claude",
                "claude-2",
                "stray",
                "zsh",
                "position:1",
                "position:2",
                "position:3",
                "11",
                "12",
                "13",
                "14",
                "15",
                "cafe01",
            ]
        );
        for (prefix, expected) in [
            ("CL", &["claude", "claude-2"][..]),
            ("pos", &["position:1", "position:2", "position:3"]),
            ("position:3", &["position:3"]),
            ("1", &["11", "12", "13", "14", "15"]),
            ("surface:12", &["surface:12"]),
            ("ca", &["cafe01"]),
            ("nope", &[]),
        ] {
            let asked = json!({"kinds": ["surface"], "prefix": prefix});
            assert_eq!(completed(asked, &in_api()), expected, "{prefix}");
        }
        let scoped = json!({"kinds": ["surface"], "prefix": "t", "scope": {"workspace": "web"}});
        assert_eq!(completed(scoped, &in_api()), ["tests"]);
        let lost = json!({"kinds": ["surface"], "scope": {"workspace": "nope"}});
        assert!(completed(lost, &in_api()).is_empty());
        let clients = json!({"kinds": ["client"], "prefix": ""});
        assert_eq!(
            completed(clients, &nowhere()),
            ["Desk", "laptop", "00aa11", "00bb11"]
        );
    }

    #[test]
    fn every_completion_leads_back_to_its_target() {
        for caller in [nowhere(), in_api()] {
            for kind in ["workspace", "tab", "surface", "client"] {
                let asked = json!({"kinds": [kind]});
                let offered = directory()
                    .complete(&serde_json::from_value(asked).unwrap(), &caller)
                    .unwrap()
                    .completions;
                assert!(!offered.is_empty(), "{kind}");
                for completion in offered {
                    let result = ask(json!([kind]), &completion.value, &caller, Value::Null);
                    let mut matched = result.candidates;
                    matched.extend(result.target);
                    assert!(matched.contains(&completion.target), "{completion:?}");
                }
            }
        }
    }

    fn directory_of(labels: &[String], closed: &[usize], split_at: usize) -> Directory {
        let mut places = [Vec::new(), Vec::new()];
        for (index, label) in labels.iter().enumerate() {
            let place = SurfacePlace {
                id: index as u64 + 10,
                layer: None,
                session: Some(format!(
                    "0190e4d2-7b2a-7c3d-8e4f-0000{:08}",
                    index * 1111 + 10
                )),
                label: Some(label.clone()),
            };
            if !closed.contains(&index) {
                places[usize::from(index >= split_at)].push(place);
            }
        }
        let workspaces = places
            .into_iter()
            .enumerate()
            .map(|(index, surfaces)| WorkspacePlace {
                id: index as u64 + 1,
                durable_id: Some(format!("w-{index}")),
                label: format!("workspace {index}"),
                active_tab: Some(index as u64 + 3),
                tabs: vec![TabPlace {
                    id: index as u64 + 3,
                    label: None,
                    focused: surfaces.first().map(|surface| surface.id),
                    surfaces,
                }],
                detached: Vec::new(),
            })
            .collect();
        let outside = (0..14).map(|alias| {
            let id = format!("0190e4d2-7b2a-7c3d-8e4f-1111{:08}", alias * 13 + 1);
            let workspace = ["w-0", "w-1"][alias as usize % 2];
            session(alias, &id, Some(workspace), ["outside", "/", "sh"])
        });
        Directory::new(
            LayoutPlaces {
                active_workspace: Some(1),
                workspaces,
            },
            outside.collect(),
            Vec::new(),
        )
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            failure_persistence: None,
            cases: 2000,
            ..proptest::test_runner::Config::default()
        })]

        #[test]
        fn a_typed_name_reaches_only_the_surface_that_shows_it(
            labels in proptest::collection::vec("1?[0-3]{1,2}(00 rows)?|[a-c]{1,3}", 1..10),
            closed in proptest::collection::vec(0usize..10, 0..4),
            split_at in 0usize..10,
            typed in "0?[0-3]{1,2}|1[0-9]|[0-9]{4,8}|[a-c]{1,3}",
            caller in 0u64..3,
            is_scoped: bool,
        ) {
            let directory = directory_of(&labels, &closed, split_at);
            let caller = directory.caller_at(&TargetContext {
                workspace_id: Some(caller),
                ..TargetContext::default()
            });
            let asked = ResolveParams {
                kinds: vec![TargetKind::Surface],
                queries: vec![typed.clone()],
                context: None,
                scope: is_scoped.then(|| TargetScope {
                    workspace: Some(String::new()),
                    tab: None,
                }),
            };
            let result = directory.resolve(&asked, &caller).unwrap().results.remove(0);
            let is_an_id = directory.entries.iter().any(|entry| {
                entry.target.surface_id.is_some_and(|id| id.to_string() == typed)
                    && entry.target.kind == TargetKind::Surface
            });
            proptest::prop_assert!(!is_an_id || is_scoped || result.target.is_some(), "{result:?}");
            if let Some(target) = result.target {
                let shown: Vec<&TargetCandidate> = directory
                    .entries
                    .iter()
                    .map(|entry| &entry.target)
                    .filter(|shown| shown.kind == TargetKind::Surface)
                    .collect();
                let has_the_label = |shown: &TargetCandidate| shown.label == typed;
                let number = typed.parse::<u64>().ok().filter(|number| number.to_string() == typed);
                let has_the_id = shown.iter().any(|shown| shown.surface_id == number && number.is_some());
                let is_the_one = if has_the_id {
                    target.surface_id == number
                } else if is_all_digits(&typed)
                    || !is_scoped && shown.iter().any(|shown| has_the_label(shown))
                {
                    has_the_label(&target)
                } else {
                    target.label.starts_with(&typed)
                };
                proptest::prop_assert!(is_the_one, "{typed} reached {target:?}");
            }
        }
    }
}
