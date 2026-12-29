use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionId, SurfaceDefinition};
use paneflow_host::HostClient;
use paneflow_host::host::{CreatedSession, TypingError};
use paneflow_host::protocol::ClientHello;

const LAUNCH_WAIT_MAX: Duration = Duration::from_secs(30);
const LAUNCH_FLOOR: Duration = Duration::from_millis(700);
const LAUNCH_MAX: Duration = Duration::from_millis(4000);
const PROMPT_MAX: Duration = Duration::from_secs(30);
const LAUNCH_POLL: Duration = Duration::from_millis(100);
const PREFILL_FLOOR: Duration = Duration::from_millis(1800);
const PREFILL_MAX: Duration = Duration::from_millis(8000);
const PREFILL_POLL: Duration = Duration::from_millis(200);
const HOST_CLIENT: &str = "paneflow-serve-typing";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    pub command: Option<String>,
    pub prompt: Option<String>,
    initial_input: Option<String>,
}

impl Typed {
    pub fn new(command: Option<String>, prompt: Option<String>) -> Option<Self> {
        Self::with_initial_input(command, prompt, None)
    }

    pub fn with_initial_input(
        command: Option<String>,
        prompt: Option<String>,
        initial_input: Option<String>,
    ) -> Option<Self> {
        let command = command.filter(|text| !text.is_empty());
        let prompt = prompt.filter(|text| !text.is_empty());
        let initial_input = initial_input.filter(|text| !text.is_empty());
        (command.is_some() || prompt.is_some() || initial_input.is_some()).then_some(Self {
            command,
            prompt,
            initial_input,
        })
    }

    pub fn from_definition(definition: &SurfaceDefinition) -> Option<Self> {
        Self::new(definition.command.clone(), definition.prompt.clone())
    }
}

pub fn prompt_input(prompt: &str) -> String {
    if paneflow_ipc_client::send_text::text_contains_submit_byte(prompt) {
        paneflow_ipc_client::send_text::bracketed_paste_frame(prompt)
    } else {
        prompt.to_string()
    }
}

pub fn type_when_settled(core: crate::core::Core, created: CreatedSession, typed: Typed) {
    let spawned = std::thread::Builder::new()
        .name("paneflow-serve-typing".into())
        .spawn(move || {
            if let Err(error) = type_now(&core, &created, &typed) {
                log::warn!(
                    "paneflow-serve: the launch input for session {} was not typed: {error}",
                    created.session()
                );
            }
        });
    if let Err(error) = spawned {
        log::warn!("paneflow-serve: cannot start the typing thread: {error}");
    }
}

fn type_now(
    core: &crate::core::Core,
    created: &CreatedSession,
    typed: &Typed,
) -> Result<(), String> {
    let mut client = core
        .connect(&ClientHello::local(HOST_CLIENT))
        .map_err(|error| error.to_string())?;
    wait_for_the_launch(core, created);
    if let Some(command) = &typed.command {
        settle_before_the_command(&mut client, created.session());
        write_command(core, created, command).map_err(|error| error.to_string())?;
    }
    if let Some(initial_input) = &typed.initial_input {
        settle_before_the_command(&mut client, created.session());
        write(core, created, initial_input.as_bytes()).map_err(|error| error.to_string())?;
    }
    if let Some(prompt) = &typed.prompt {
        let settled = wait_for_settle(
            &mut client,
            created.session(),
            PREFILL_FLOOR,
            PREFILL_MAX,
            PREFILL_POLL,
        );
        if !settled {
            log::warn!(
                "paneflow-serve: session {} still producing output after {PREFILL_MAX:?}; prompt prefilled best-effort",
                created.session()
            );
        }
        write(core, created, prompt_input(prompt).as_bytes()).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn write(
    core: &crate::core::Core,
    created: &CreatedSession,
    bytes: &[u8],
) -> Result<(), TypingError> {
    core.host().type_into_created(created, bytes)
}

pub(crate) fn write_command(
    core: &crate::core::Core,
    created: &CreatedSession,
    command: &str,
) -> Result<(), TypingError> {
    write(core, created, format!("{command}\r").as_bytes())
}

fn wait_for_the_launch(core: &crate::core::Core, created: &CreatedSession) {
    let deadline = Instant::now() + LAUNCH_WAIT_MAX;
    while core.host().is_still_launching(created) && Instant::now() < deadline {
        std::thread::sleep(LAUNCH_POLL);
    }
}

fn settle_before_the_command(client: &mut HostClient, session: &SessionId) {
    if !wait_for_settle(client, session, LAUNCH_FLOOR, LAUNCH_MAX, LAUNCH_POLL) {
        log::warn!(
            "paneflow-serve: session {session} still producing output after {LAUNCH_MAX:?}; launch command sent best-effort"
        );
    }
}

pub(crate) fn wait_for_the_prompt(
    core: &crate::core::Core,
    created: &CreatedSession,
) -> Result<(), String> {
    let mut client = core
        .connect(&ClientHello::local(HOST_CLIENT))
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + PROMPT_MAX;
    while output_mark(&mut client, created.session()).is_none_or(|text| text.trim().is_empty()) {
        if Instant::now() >= deadline {
            log::warn!(
                "paneflow-serve: session {} showed nothing within {PROMPT_MAX:?}; its command is typed anyway",
                created.session()
            );
            break;
        }
        std::thread::sleep(LAUNCH_POLL);
    }
    settle_before_the_command(&mut client, created.session());
    Ok(())
}

fn output_mark(client: &mut HostClient, session: &SessionId) -> Option<String> {
    client.text(session).ok().map(|reply| reply.text)
}

fn wait_for_settle(
    client: &mut HostClient,
    session: &SessionId,
    floor: Duration,
    max: Duration,
    poll: Duration,
) -> bool {
    std::thread::sleep(floor);
    let mut last = output_mark(client, session);
    let mut waited = floor;
    while waited < max {
        std::thread::sleep(poll);
        waited += poll;
        let now = output_mark(client, session);
        if now == last {
            return true;
        }
        last = now;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_type_schedules_nothing() {
        assert_eq!(Typed::new(None, Some(String::new())), None);
        let typed = Typed::new(Some("claude".into()), None).expect("a command");
        assert_eq!(typed.prompt, None);
    }

    #[test]
    fn a_prompt_with_a_newline_is_pasted_so_it_does_not_submit_early() {
        assert_eq!(prompt_input("review"), "review");
        let pasted = prompt_input("line one\nline two");
        assert!(pasted.starts_with("\u{1b}[200~"), "{pasted:?}");
    }
}
