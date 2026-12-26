use serde_json::{Value, json};

const OF_THE_HOST: &[&str] = &[
    "surface.read",
    "surface.search",
    "surface.status",
    "surface.send_text",
    "surface.send_keystroke",
    "surface.ports",
    "surface.announcements",
];

const OF_THE_HOST_WITHOUT_A_WORKSPACE: &[&str] = &[
    "surface.own",
    "surface.disown",
    "terminal.resize",
    "terminal.format",
    "terminal.blob_read",
    "terminal.modes",
    "terminal.input_mode",
    "terminal.size",
    "terminal.title",
    "terminal.cwd",
    "terminal.process",
    "terminal.input",
    "terminal.list_dir",
    "terminal.clipboard_read",
    "terminal.upload_begin",
    "terminal.download_begin",
    "terminal.drop",
];

const OF_THE_HOST_WITHOUT_A_REF: &str = "data.connect";

const TYPED: &[&str] = &[
    "surface.send_text",
    "surface.send_keystroke",
    "terminal.input",
    "terminal.drop",
];

pub fn surface_typed_in(method: &str, params: &Value) -> Option<u64> {
    params["surface_id"]
        .as_u64()
        .filter(|_| TYPED.contains(&method) && params["session"].is_null())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalPlace {
    pub workspace: u64,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAddressed {
    NoTerminal(u64),
    AnotherWorkspace(u64),
}

impl std::fmt::Display for NotAddressed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTerminal(surface) => {
                write!(f, "surface {surface} not found, or it runs no terminal")
            }
            Self::AnotherWorkspace(surface) => write!(
                f,
                "surface {surface} is in another workspace than the first one named"
            ),
        }
    }
}

pub fn the_host_reads_its_own_number(method: &str, params: &Value) -> bool {
    params["session"].is_null()
        && (OF_THE_HOST.contains(&method)
            || (OF_THE_HOST_WITHOUT_A_WORKSPACE.contains(&method)
                && params["workspace_id"].is_null())
            || (method == OF_THE_HOST_WITHOUT_A_REF && params["ref"].is_null()))
}

pub fn first_number_of_the_host(method: &str, params: &Value) -> Option<u64> {
    if !the_host_reads_its_own_number(method, params) {
        return None;
    }
    params["surface_id"]
        .as_u64()
        .or_else(|| params["surface_ids"].as_array()?.first()?.as_u64())
}

pub fn layout_surface_as_the_host_names_it(
    method: &str,
    mut params: Value,
    place_of: impl Fn(u64) -> Option<TerminalPlace>,
) -> Result<Value, NotAddressed> {
    if !the_host_reads_its_own_number(method, &params) {
        return Ok(params);
    }
    let place = |surface: u64| place_of(surface).ok_or(NotAddressed::NoTerminal(surface));
    let several: Vec<u64> = params["surface_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    let mut workspace = None;
    for surface in several {
        let held = place(surface)?.workspace;
        if *workspace.get_or_insert(held) != held {
            return Err(NotAddressed::AnotherWorkspace(surface));
        }
    }
    let session = params["surface_id"]
        .as_u64()
        .map(place)
        .transpose()?
        .map(|held| held.session);
    let Some(fields) = params.as_object_mut() else {
        return Ok(params);
    };
    if let Some(workspace) = workspace {
        fields.insert("workspace_id".to_string(), json!(workspace));
    } else if let Some(session) = session {
        fields.remove("surface_id");
        fields.insert("session".to_string(), json!(session));
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::Owner;

    const OF_THE_LAYOUT: &[&str] = &[
        "client.action",
        "client.key",
        "client.keys",
        "client.perform",
        "debug.scroll_replay",
        "surface.event",
        "tmux.compat",
    ];

    fn places(surface: u64) -> Option<TerminalPlace> {
        (surface < 10).then(|| TerminalPlace {
            workspace: surface % 2,
            session: format!("session-{surface}"),
        })
    }

    fn named(method: &str, params: Value) -> Result<Value, NotAddressed> {
        layout_surface_as_the_host_names_it(method, params, places)
    }

    #[test]
    fn every_method_the_server_does_not_give_the_worker_says_whose_surface_number_it_reads() {
        let catalog = crate::catalog().expect("the catalog builds");
        let mut asked: Vec<&str> = catalog
            .iter()
            .filter(|descriptor| descriptor.spec.owner != Owner::Worker)
            .filter(|descriptor| {
                let properties = &descriptor.params_schema()["properties"];
                !properties["surface_id"].is_null() || !properties["surface_ids"].is_null()
            })
            .map(crate::Descriptor::name)
            .collect();
        asked.sort_unstable();
        let mut known = [
            OF_THE_HOST,
            OF_THE_HOST_WITHOUT_A_WORKSPACE,
            &[OF_THE_HOST_WITHOUT_A_REF],
            OF_THE_LAYOUT,
        ]
        .concat();
        known.sort_unstable();
        assert_eq!(asked, known);
    }

    #[test]
    fn a_surface_of_the_layout_reaches_the_host_as_its_session() {
        for method in OF_THE_HOST
            .iter()
            .chain(OF_THE_HOST_WITHOUT_A_WORKSPACE)
            .chain([&OF_THE_HOST_WITHOUT_A_REF])
        {
            assert_eq!(
                named(method, json!({"surface_id": 4})),
                Ok(json!({"session": "session-4"})),
                "{method}"
            );
            assert_eq!(
                named(method, json!({"surface_id": 40})),
                Err(NotAddressed::NoTerminal(40)),
                "{method}"
            );
            let by_session = json!({"session": "s", "surface_id": 4});
            assert_eq!(named(method, by_session.clone()), Ok(by_session));
        }
    }

    #[test]
    fn an_address_the_host_already_reads_in_the_layout_is_left_alone() {
        for (method, params) in [
            (
                "terminal.input",
                json!({"workspace_id": 1, "surface_id": 40}),
            ),
            (
                "surface.own",
                json!({"workspace_id": 1, "surface_ids": [40]}),
            ),
            ("data.connect", json!({"surface_id": 40, "ref": "files"})),
            ("client.action", json!({"surface_id": 40})),
            ("surface.close", json!({"surface_id": 40})),
            ("terminal.size", json!({})),
        ] {
            assert_eq!(named(method, params.clone()), Ok(params), "{method}");
        }
    }

    #[test]
    fn several_surfaces_are_named_in_their_one_workspace() {
        assert_eq!(
            named("surface.disown", json!({"surface_ids": [2, 4]})),
            Ok(json!({"workspace_id": 0, "surface_ids": [2, 4]}))
        );
        assert_eq!(
            named("surface.own", json!({"surface_ids": [2, 3]})),
            Err(NotAddressed::AnotherWorkspace(3))
        );
        assert_eq!(
            named("surface.own", json!({"surface_ids": [2, 40]})),
            Err(NotAddressed::NoTerminal(40))
        );
    }
}
