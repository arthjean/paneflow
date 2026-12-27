use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_config::schema::SessionId;
use paneflow_config::session_file::{SessionIoRetry, retry_session_io};
use paneflow_host::host::TypingError;
use paneflow_layout::{LEASE_BLOCK, Model, State, Surface, Tab, Workspace, WorkspaceId};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::conversations::{Conversation, NotOpened};
use crate::session_import::{
    SessionFile, read_session, session_digest, session_files, session_files_in_place,
};
use crate::surface_states::{SavedCopy, StateKey, StatePart};

pub const SCHEMA_VERSION: i64 = 2;
const APPLICATION_ID: i64 = 0x5046_4c57;
const BUSY_WAIT: Duration = Duration::from_millis(500);
const OPEN_RETRIES: u32 = 5;
const OPEN_PAUSE: Duration = Duration::from_millis(300);
const COMPANIONS: [&str; 3] = ["-wal", "-journal", "-shm"];
const DAMAGED: &str = "damaged";
const NEWER: &str = "newer";

const LAYOUT: &str = "layout";
const NOTICES: &str = "notices";
const SESSION_FILE: &str = "session_file";
const WRITTEN_BY: &str = "written_by";
const SET_ASIDE: &str = "set_aside";

const SCHEMA: &str = "
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE workspaces (
    id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
CREATE TABLE tabs (
    id INTEGER PRIMARY KEY,
    workspace INTEGER NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
CREATE TABLE detached (
    id INTEGER PRIMARY KEY,
    workspace INTEGER NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
";

const SURFACES_SCHEMA: &str = "
CREATE TABLE surface_states (
    surface INTEGER NOT NULL,
    part TEXT NOT NULL,
    version INTEGER NOT NULL,
    PRIMARY KEY (surface, part)
) STRICT, WITHOUT ROWID;
CREATE TABLE conversations (
    surface INTEGER PRIMARY KEY,
    command TEXT NOT NULL,
    folder TEXT
) STRICT;
";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("another program holds the saved layout {0}; close it, then start Paneflow again")]
    InUse(PathBuf),
    #[error("cannot open the saved layout {}, which was left as it is: {cause}", path.display())]
    Unavailable { path: PathBuf, cause: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeReason {
    Damaged,
    Newer,
    UnreadableSession,
    SessionFileChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub reason: NoticeReason,
    pub message: String,
    pub kept: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAside {
    pub kept: PathBuf,
    pub holds_a_lost_part: bool,
    pub sessions_then: Option<BTreeSet<SessionId>>,
    pub copies_then: Option<BTreeSet<SavedCopy>>,
}

impl SetAside {
    fn new(kept: PathBuf, holds_a_lost_part: bool) -> Self {
        Self {
            kept,
            holds_a_lost_part,
            sessions_then: None,
            copies_then: None,
        }
    }

    pub fn is_kept(&self) -> bool {
        self.kept.try_exists().unwrap_or(true)
    }
}

pub fn files_set_aside_in(home: &Path) -> std::io::Result<Vec<SetAside>> {
    let database = paneflow_home::state_database_path_in(home);
    let session = paneflow_home::session_path_in(home);
    let prefixes = [
        (&database, DAMAGED),
        (&database, NEWER),
        (&session, "partial"),
        (&session, "unreadable"),
    ]
    .map(|(path, kind)| beside(path, &format!(".{kind}-")));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder_of(&database))? {
        let entry = entry?;
        let kept = entry.path();
        let name = kept.as_os_str().to_string_lossy();
        let is_set_aside = prefixes
            .iter()
            .any(|prefix| name.starts_with(&*prefix.as_os_str().to_string_lossy()));
        let adds_nothing = COMPANIONS.iter().any(|companion| {
            name.strip_suffix(companion).is_some_and(|owner| {
                Path::new(owner).exists() || entry.metadata().is_ok_and(|file| file.len() == 0)
            })
        });
        if is_set_aside && !adds_nothing {
            found.push(SetAside::new(kept, true));
        }
    }
    found.sort_by(|one, other| one.kept.cmp(&other.kept));
    Ok(found)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Missing,
    Imported { version: u32 },
    Read,
    Unreadable(String),
}

pub struct OpenedState {
    pub store: StateStore,
    pub model: Model,
    pub origin: Origin,
    pub notices: Vec<Notice>,
    pub set_aside: Vec<SetAside>,
    pub surfaces: SavedSurfaces,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedSurfaces {
    pub states: BTreeMap<StateKey, u64>,
    pub states_unread: bool,
    pub conversations: Vec<Conversation>,
}

impl SavedSurfaces {
    fn read(db: &Connection) -> Self {
        let read_states = || {
            let mut states = BTreeMap::new();
            let mut statement = db.prepare("SELECT surface, part, version FROM surface_states")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let part: String = row.get(1)?;
                if let Some(part) = StatePart::named(&part) {
                    let surface: i64 = row.get(0)?;
                    let version: i64 = row.get(2)?;
                    states.insert((surface.cast_unsigned(), part), version.cast_unsigned());
                }
            }
            Ok::<_, rusqlite::Error>(states)
        };
        let read_conversations = || {
            db.prepare("SELECT surface, command, folder FROM conversations ORDER BY surface")?
                .query_map([], |row| {
                    Ok(Conversation {
                        surface: row.get::<_, i64>(0)?.cast_unsigned(),
                        command: row.get(1)?,
                        folder: row.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()
        };
        let (states, states_unread) = match read_states() {
            Ok(states) => (states, false),
            Err(error) => {
                log::warn!(
                    "paneflow-serve: the saved state of the surfaces is not read, so every copy is kept and none is replaced: {error}"
                );
                (BTreeMap::new(), true)
            }
        };
        let conversations = read_conversations().unwrap_or_else(|error: rusqlite::Error| {
            log::warn!("paneflow-serve: the saved conversations wait for the next start: {error}");
            Vec::new()
        });
        Self {
            states,
            states_unread,
            conversations,
        }
    }

    fn unread() -> Self {
        Self {
            states_unread: true,
            ..Self::default()
        }
    }

    fn only_in(mut self, state: &State) -> Self {
        let shown: HashSet<u64> = state.surfaces().map(|surface| surface.id.get()).collect();
        self.states
            .retain(|(surface, _), _| shown.contains(surface));
        self.conversations
            .retain(|conversation| shown.contains(&conversation.surface));
        self
    }

    fn write(&self, db: &Connection) -> rusqlite::Result<()> {
        for (key, version) in &self.states {
            name_state(db, *key, *version)?;
        }
        for conversation in &self.conversations {
            record_conversation(db, conversation)?;
        }
        Ok(())
    }
}

fn record_conversation(db: &Connection, conversation: &Conversation) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO conversations (surface, command, folder) VALUES (?1, ?2, ?3)",
        params![
            conversation.surface.cast_signed(),
            conversation.command,
            conversation.folder
        ],
    )
    .map(drop)
}

fn name_state(db: &Connection, (surface, part): StateKey, version: u64) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO surface_states (surface, part, version) VALUES (?1, ?2, ?3) ON CONFLICT (surface, part) DO UPDATE SET version = excluded.version",
        params![surface.cast_signed(), part.name(), version.cast_signed()],
    )
    .map(drop)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Head {
    version: u32,
    active_workspace: Option<WorkspaceId>,
    active_space: Option<paneflow_config::schema::SpaceId>,
    next_id: u64,
    revision: u64,
}

impl Head {
    fn of(state: &State, next_id: u64, revision: u64) -> Self {
        Self {
            version: state.version,
            active_workspace: state
                .workspaces
                .get(state.active_workspace)
                .map(|workspace| workspace.id),
            active_space: state.active_space.clone(),
            next_id,
            revision,
        }
    }
}

pub struct StateStore {
    db: Connection,
    saved: State,
    head: Option<Head>,
}

enum Flaw {
    Newer(i64),
    Damaged(String),
}

enum Inspected {
    Sound {
        db: Connection,
        model: Box<Model>,
        notices: Vec<Notice>,
    },
    Flawed {
        flaw: Flaw,
        salvaged: Option<Box<Model>>,
    },
}

struct Contents {
    model: Model,
    origin: Origin,
    notices: Vec<Notice>,
    set_aside: Vec<SetAside>,
    session_digest: String,
    surfaces: SavedSurfaces,
}

struct Remembered {
    notices: Vec<Notice>,
    set_aside: Vec<SetAside>,
    session_digest: String,
}

impl Remembered {
    fn read(home: &Path, db: &Connection) -> std::io::Result<Self> {
        let text = |key| meta(db, key).ok().flatten();
        let notices = text(NOTICES)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let set_aside = text(SET_ASIDE).and_then(|text| serde_json::from_str(&text).ok());
        match (set_aside, text(SESSION_FILE)) {
            (Some(set_aside), Some(session_digest)) => Ok(Self {
                notices,
                set_aside,
                session_digest,
            }),
            (set_aside, _) => Self::forgotten(home, notices, set_aside.unwrap_or_default()),
        }
    }

    fn forgotten(
        home: &Path,
        notices: Vec<Notice>,
        mut set_aside: Vec<SetAside>,
    ) -> std::io::Result<Self> {
        for (path, reads_whole) in session_files_in_place(home) {
            note_set_aside(&mut set_aside, path, !reads_whole);
        }
        Ok(Self {
            notices,
            set_aside,
            session_digest: digest_of_the_session_files(home)?,
        })
    }
}

fn digest_of_the_session_files(home: &Path) -> std::io::Result<String> {
    let [committed, pending] = session_files(home);
    Ok(joined([
        session_digest(&committed)?,
        session_digest(&pending)?,
    ]))
}

fn joined([committed, pending]: [String; 2]) -> String {
    if pending.is_empty() {
        committed
    } else {
        format!("{committed}\n{pending}")
    }
}

fn note_set_aside(set_aside: &mut Vec<SetAside>, kept: PathBuf, holds_a_lost_part: bool) {
    let lost_before = set_aside
        .iter()
        .any(|aside| aside.kept == kept && aside.holds_a_lost_part);
    set_aside.retain(|aside| aside.kept != kept);
    set_aside.push(SetAside::new(kept, holds_a_lost_part || lost_before));
}

pub fn open(home: &Path) -> Result<OpenedState, StoreError> {
    let path = paneflow_home::state_database_path_in(home);
    paneflow_home::create_private_dir_all(folder_of(&path)).map_err(|cause| {
        StoreError::Unavailable {
            path: path.clone(),
            cause: cause.to_string(),
        }
    })?;
    for file in
        std::iter::once(path.clone()).chain(COMPANIONS.map(|companion| beside(&path, companion)))
    {
        paneflow_home::make_writable(&file).map_err(|cause| StoreError::Unavailable {
            path: file.clone(),
            cause: cause.to_string(),
        })?;
    }
    let mut retries = OPEN_RETRIES;
    loop {
        match open_once(home, &path) {
            Err(error) if retries > 0 && error.passes() => {
                retries -= 1;
                std::thread::sleep(OPEN_PAUSE);
            }
            Err(error) => return Err(error.into_store_error(&path)),
            Ok(opened) => return Ok(opened),
        }
    }
}

#[derive(Debug, Error)]
enum Failure {
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    File(#[from] std::io::Error),
    #[error("{cause}")]
    SessionFile {
        path: PathBuf,
        cause: std::io::Error,
    },
    #[error("{0}")]
    Encode(#[from] serde_json::Error),
}

impl Failure {
    fn passes(&self) -> bool {
        match self {
            Self::Database(error) => is_about_access(error),
            Self::File(_) | Self::SessionFile { .. } => true,
            Self::Encode(_) => false,
        }
    }

    fn into_store_error(self, path: &Path) -> StoreError {
        match &self {
            Self::Database(error)
                if matches!(
                    error.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) =>
            {
                StoreError::InUse(path.to_path_buf())
            }
            Self::SessionFile { path, .. } => StoreError::Unavailable {
                path: path.clone(),
                cause: self.to_string(),
            },
            _ => StoreError::Unavailable {
                path: path.to_path_buf(),
                cause: self.to_string(),
            },
        }
    }
}

fn is_about_access(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(
            ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::CannotOpen
                | ErrorCode::SystemIoFailure
                | ErrorCode::PermissionDenied
                | ErrorCode::ReadOnly
                | ErrorCode::OutOfMemory
                | ErrorCode::DiskFull
                | ErrorCode::OperationInterrupted
                | ErrorCode::FileLockingProtocolFailed
        )
    )
}

fn open_once(home: &Path, path: &Path) -> Result<OpenedState, Failure> {
    if path.try_exists()? {
        match inspect(path)? {
            Inspected::Sound { db, model, notices } => {
                return resume(home, db, *model, Origin::Read, notices);
            }
            Inspected::Flawed { flaw, .. } => set_aside(path, &flaw)?,
        }
    }
    let kept = finish_setting_aside(path)?;
    let contents = match kept {
        Some(kept) => contents_of_a_kept_database(home, &kept)?,
        None => contents_of_the_session_file(home)?,
    };
    create(path, &contents)?;
    match inspect(path)? {
        Inspected::Sound { db, model, notices } => {
            resume(home, db, *model, contents.origin, notices)
        }
        Inspected::Flawed { flaw, .. } => Err(Failure::File(std::io::Error::other(format!(
            "the new file does not read back: {}",
            flaw.cause()
        )))),
    }
}

impl Flaw {
    fn cause(&self) -> String {
        match self {
            Self::Newer(version) => format!("format {version} comes from a newer Paneflow"),
            Self::Damaged(cause) => cause.clone(),
        }
    }

    fn suffix(&self) -> &'static str {
        match self {
            Self::Newer(_) => NEWER,
            Self::Damaged(_) => DAMAGED,
        }
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    retry_session_io(SessionIoRetry::default(), || std::fs::rename(from, to))
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

fn sync_folder(folder: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(folder)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

fn set_aside(path: &Path, flaw: &Flaw) -> std::io::Result<()> {
    let after_the_others = newest_kept(path)?.map_or(0, |(stamp, _)| stamp.saturating_add(1));
    let stamp = crate::state::now_ms().max(after_the_others);
    let kept = beside(path, &format!(".{}-{stamp}", flaw.suffix()));
    if kept.try_exists()? {
        return Err(std::io::Error::other(format!(
            "{} is in the way",
            kept.display()
        )));
    }
    rename(path, &kept)?;
    log::warn!(
        "paneflow-serve: kept the saved layout at {} ({})",
        kept.display(),
        flaw.cause()
    );
    Ok(())
}

fn finish_setting_aside(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let kept = newest_kept(path)?.map(|(_, kept)| kept);
    for companion in COMPANIONS {
        let stray = beside(path, companion);
        if !stray.try_exists()? {
            continue;
        }
        let owner = kept
            .as_ref()
            .map(|kept| beside(kept, companion))
            .filter(|wanted| !wanted.exists())
            .or_else(|| {
                (crate::state::now_ms()..u64::MAX)
                    .map(|stamp| beside(path, &format!(".{DAMAGED}-{stamp}{companion}")))
                    .find(|free| !free.exists())
            })
            .ok_or_else(|| std::io::Error::other("no name is free for a journal"))?;
        rename(&stray, &owner)?;
    }
    sync_folder(folder_of(path))?;
    Ok(kept)
}

fn newest_kept(path: &Path) -> std::io::Result<Option<(u64, PathBuf)>> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(folder_of(path))? {
        let entry = entry?;
        let Some(stamp) = entry.file_name().to_str().and_then(|found| {
            let rest = found.strip_prefix(name)?.strip_prefix('.')?;
            let (kind, stamp) = rest.split_once('-')?;
            [DAMAGED, NEWER]
                .contains(&kind)
                .then(|| stamp.parse::<u64>().ok())
                .flatten()
        }) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(known, _)| *known < stamp) {
            newest = Some((stamp, entry.path()));
        }
    }
    Ok(newest)
}

fn contents_of_a_kept_database(home: &Path, kept: &Path) -> Result<Contents, Failure> {
    let (flaw, salvaged) = match inspect(kept)? {
        Inspected::Sound { model, .. } => (None, Some(model)),
        Inspected::Flawed { flaw, salvaged } => (Some(flaw), salvaged),
    };
    let (remembered, surfaces) = match connect(kept, false) {
        Ok(db) => {
            let surfaces = match number(&db, "PRAGMA user_version") {
                Ok(1) => SavedSurfaces::default(),
                Ok(_) => SavedSurfaces::read(&db),
                Err(_) => SavedSurfaces::unread(),
            };
            (Remembered::read(home, &db)?, surfaces)
        }
        Err(error) if is_about_access(&error) => return Err(error.into()),
        Err(_) => (
            Remembered::forgotten(home, Vec::new(), Vec::new())?,
            SavedSurfaces::unread(),
        ),
    };
    let Remembered {
        mut notices,
        mut set_aside,
        session_digest,
    } = remembered;
    let model = salvaged.map_or_else(Model::new, |model| *model);
    let surfaces = surfaces.only_in(model.state());
    if surfaces.states_unread {
        note_set_aside(&mut set_aside, kept.to_path_buf(), true);
    }
    let restored = match model.state().workspaces.len() {
        0 => "The layout starts empty.".to_string(),
        1 => "1 workspace could still be read and is open.".to_string(),
        count => format!("{count} workspaces could still be read and are open."),
    };
    let at = kept.display();
    let journals: Vec<(&str, PathBuf)> = ["-wal", "-journal"]
        .into_iter()
        .map(|companion| (companion, beside(kept, companion)))
        .filter(|(_, journal)| journal.exists())
        .collect();
    let with_its_journals: String = journals
        .iter()
        .map(|(_, journal)| format!(" with {}", journal.display()))
        .collect();
    let Some(flaw) = flaw else {
        return Ok(Contents {
            model,
            origin: Origin::Read,
            notices,
            set_aside,
            session_digest,
            surfaces,
        });
    };
    let (reason, message) = match &flaw {
        Flaw::Newer(_) => (
            NoticeReason::Newer,
            format!(
                "A newer Paneflow saved your layout, and this version cannot read it. It is kept at {at}{with_its_journals}. {restored} To get that layout back: {}",
                way_back(kept, &journals)
            ),
        ),
        Flaw::Damaged(cause) => (
            NoticeReason::Damaged,
            format!(
                "The saved layout is damaged ({cause}). The damaged file is kept at {at}{with_its_journals}. {restored}"
            ),
        ),
    };
    notices.push(Notice {
        reason,
        message,
        kept: kept.to_path_buf(),
    });
    note_set_aside(&mut set_aside, kept.to_path_buf(), true);
    Ok(Contents {
        model,
        origin: Origin::Unreadable(flaw.cause()),
        notices,
        set_aside,
        session_digest,
        surfaces,
    })
}

fn way_back(kept: &Path, journals: &[(&str, PathBuf)]) -> String {
    let path = kept.with_file_name("state.db");
    let mut steps = vec![
        "close Paneflow and run paneflow server stop".to_string(),
        format!(
            "move {} and, if it is there, {} to another folder",
            path.display(),
            beside(&path, "-wal").display()
        ),
        format!("rename {} to {}", kept.display(), path.display()),
    ];
    steps.extend(journals.iter().map(|(companion, journal)| {
        format!(
            "rename {} to {}",
            journal.display(),
            beside(&path, companion).display()
        )
    }));
    steps.push("start the newer version".to_string());
    let numbered: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(index, step)| format!("{}. {step}", index + 1))
        .collect();
    format!("{}.", numbered.join("; "))
}

fn contents_of_the_session_file(home: &Path) -> Result<Contents, Failure> {
    let previous = read_session(home).map_err(|cause| Failure::SessionFile {
        path: paneflow_home::session_path_in(home),
        cause,
    })?;
    let imported_from = match &previous {
        SessionFile::Read(imported) => Some(imported.path.clone()),
        SessionFile::Unreadable { path, .. } => Some(path.clone()),
        SessionFile::Missing => None,
    };
    let (model, origin, notice) = match previous {
        SessionFile::Missing => (Model::new(), Origin::Missing, None),
        SessionFile::Read(imported) => {
            log::info!(
                "paneflow-serve: imported the version {} layout of {}",
                imported.version,
                imported.path.display()
            );
            let notice = (!imported.whole).then(|| Notice {
                reason: NoticeReason::UnreadableSession,
                message: format!(
                    "A part of the previous layout could not be read and is not shown. The rest is open, and the file is unchanged at {}.",
                    imported.path.display()
                ),
                kept: imported.path.clone(),
            });
            (
                paneflow_layout::load(&imported.state).model,
                Origin::Imported {
                    version: imported.version,
                },
                notice,
            )
        }
        SessionFile::Unreadable { path, cause } => {
            let notice = Notice {
                reason: NoticeReason::UnreadableSession,
                message: format!(
                    "The previous layout could not be read ({cause}). The layout starts empty, and the file is unchanged at {}.",
                    path.display()
                ),
                kept: path,
            };
            (Model::new(), Origin::Unreadable(cause), Some(notice))
        }
    };
    let left_unread = session_files_in_place(home)
        .into_iter()
        .filter(|(path, reads_whole)| !reads_whole && Some(path) != imported_from.as_ref())
        .map(|(path, _)| Notice {
            reason: NoticeReason::UnreadableSession,
            message: format!(
                "Another copy of the previous layout could not be read whole and is not shown. The file is unchanged at {}.",
                path.display()
            ),
            kept: path,
        });
    let notices: Vec<Notice> = notice.into_iter().chain(left_unread).collect();
    let config =
        paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(home));
    let conversations = crate::conversations::left_by_an_older_version(model.state(), &config);
    Ok(Contents {
        model,
        origin,
        set_aside: notices
            .iter()
            .map(|notice| SetAside::new(notice.kept.clone(), true))
            .collect(),
        notices,
        session_digest: digest_of_the_session_files(home)?,
        surfaces: SavedSurfaces {
            conversations,
            ..SavedSurfaces::default()
        },
    })
}

fn connect(path: &Path, create: bool) -> rusqlite::Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_EXRESCODE;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.busy_timeout(BUSY_WAIT)?;
    ask(&db, "PRAGMA locking_mode = EXCLUSIVE")?;
    db.execute_batch(
        "PRAGMA synchronous = FULL; PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON; PRAGMA foreign_keys = ON;",
    )?;
    Ok(db)
}

fn ask(db: &Connection, pragma: &str) -> rusqlite::Result<String> {
    db.query_row(pragma, [], |row| row.get(0))
}

fn number(db: &Connection, pragma: &str) -> rusqlite::Result<i64> {
    db.query_row(pragma, [], |row| row.get(0))
}

fn inspect(path: &Path) -> Result<Inspected, Failure> {
    let db = match connect(path, false) {
        Err(error) if !is_about_access(&error) => {
            return Ok(Inspected::Flawed {
                flaw: Flaw::Damaged(error.to_string()),
                salvaged: None,
            });
        }
        opened => opened?,
    };
    match read_through(&db) {
        Ok((model, notices, None)) => Ok(Inspected::Sound {
            db,
            model: Box::new(model),
            notices,
        }),
        Ok((model, _, Some(flaw))) => Ok(Inspected::Flawed {
            flaw,
            salvaged: Some(Box::new(model)),
        }),
        Err(Unread::Newer(version)) => Ok(Inspected::Flawed {
            flaw: Flaw::Newer(version),
            salvaged: None,
        }),
        Err(Unread::Foreign) => Ok(Inspected::Flawed {
            flaw: Flaw::Damaged("it is not a Paneflow layout".to_string()),
            salvaged: None,
        }),
        Err(Unread::Database(error)) if is_about_access(&error) => Err(error.into()),
        Err(Unread::Database(error)) => Ok(Inspected::Flawed {
            flaw: Flaw::Damaged(error.to_string()),
            salvaged: None,
        }),
    }
}

enum Unread {
    Newer(i64),
    Foreign,
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for Unread {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

enum Part {
    Tab(Box<Tab>),
    Detached(Box<Surface>),
}

fn read_through(db: &Connection) -> Result<(Model, Vec<Notice>, Option<Flaw>), Unread> {
    let application = number(db, "PRAGMA application_id")?;
    let version = number(db, "PRAGMA user_version")?;
    if application != APPLICATION_ID || version < 1 {
        return Err(Unread::Foreign);
    }
    if version > SCHEMA_VERSION {
        return Err(Unread::Newer(version));
    }
    let mut problems = Vec::new();
    match ask(db, "PRAGMA integrity_check(1)") {
        Ok(answer) if answer == "ok" => {}
        Ok(problem) => problems.push(problem),
        Err(error) if is_about_access(&error) => return Err(error.into()),
        Err(error) => problems.push(error.to_string()),
    }
    let head = tolerate(&mut problems, meta(db, LAYOUT))?
        .flatten()
        .and_then(|text| parse::<Head>(&mut problems, "the layout header", &text));
    let mut workspaces: Vec<Workspace> = Vec::new();
    let mut places: HashMap<i64, usize> = HashMap::new();
    for (id, _, body) in rows(
        db,
        &mut problems,
        "SELECT id, 0, body FROM workspaces ORDER BY position, id",
    )? {
        let what = format!("workspace {id}");
        if let Some(workspace) = parse::<Workspace>(&mut problems, &what, &body) {
            places.insert(id, workspaces.len());
            workspaces.push(workspace);
        }
    }
    let mut place =
        |problems: &mut Vec<String>, what: String, workspace: i64, part: Part| match places
            .get(&workspace)
            .and_then(|place| workspaces.get_mut(*place))
        {
            Some(workspace) => match part {
                Part::Tab(tab) => workspace.tabs.push(*tab),
                Part::Detached(surface) => workspace.detached.push(*surface),
            },
            None => problems.push(format!("{what} has no workspace")),
        };
    for (id, workspace, body) in rows(
        db,
        &mut problems,
        "SELECT id, workspace, body FROM tabs ORDER BY workspace, position, id",
    )? {
        let what = format!("tab {id}");
        if let Some(tab) = parse(&mut problems, &what, &body) {
            place(&mut problems, what, workspace, Part::Tab(tab));
        }
    }
    for (id, workspace, body) in rows(
        db,
        &mut problems,
        "SELECT id, workspace, body FROM detached ORDER BY workspace, position, id",
    )? {
        let what = format!("detached terminal {id}");
        if let Some(surface) = parse(&mut problems, &what, &body) {
            place(&mut problems, what, workspace, Part::Detached(surface));
        }
    }
    if head.is_none() && problems.is_empty() {
        problems.push("the layout header is missing".to_string());
    }
    let active = head.as_ref().and_then(|head| head.active_workspace);
    let state = State {
        version: head
            .as_ref()
            .map_or(paneflow_config::schema::SESSION_SCHEMA_VERSION, |head| {
                head.version
            }),
        active_workspace: workspaces
            .iter()
            .position(|workspace| Some(workspace.id) == active)
            .unwrap_or(0),
        active_space: head.as_ref().and_then(|head| head.active_space.clone()),
        workspaces,
    };
    let (next_id, revision) = head.map_or((1, 0), |head| (head.next_id, head.revision));
    let resumed = paneflow_layout::resume(state, next_id, revision);
    if resumed.dropped > 0 {
        problems.push(format!(
            "{} parts of the layout contradict each other",
            resumed.dropped
        ));
    }
    let notices = tolerate(&mut problems, meta(db, NOTICES))?
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let flaw = (!problems.is_empty()).then(|| Flaw::Damaged(problems.swap_remove(0)));
    Ok((resumed.model, notices, flaw))
}

fn tolerate<T>(
    problems: &mut Vec<String>,
    outcome: rusqlite::Result<T>,
) -> rusqlite::Result<Option<T>> {
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_about_access(&error) => Err(error),
        Err(error) => {
            problems.push(error.to_string());
            Ok(None)
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(
    problems: &mut Vec<String>,
    what: &str,
    text: &str,
) -> Option<T> {
    serde_json::from_str(text)
        .map_err(|error| problems.push(format!("{what} does not read: {error}")))
        .ok()
}

fn rows(
    db: &Connection,
    problems: &mut Vec<String>,
    query: &str,
) -> rusqlite::Result<Vec<(i64, i64, String)>> {
    let mut found = Vec::new();
    let Some(mut statement) = tolerate(problems, db.prepare(query))? else {
        return Ok(found);
    };
    let Some(mut rows) = tolerate(problems, statement.query([]))? else {
        return Ok(found);
    };
    while let Some(Some(row)) = tolerate(problems, rows.next())? {
        let read = (|| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))();
        found.extend(tolerate(problems, read)?);
    }
    Ok(found)
}

fn meta(db: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

fn set_meta(db: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map(drop)
}

fn create(path: &Path, contents: &Contents) -> Result<(), Failure> {
    let unfinished = beside(path, ".new");
    for leftover in std::iter::once(unfinished.clone())
        .chain(COMPANIONS.map(|companion| beside(&unfinished, companion)))
    {
        match std::fs::remove_file(&leftover) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    create_private(&unfinished)?;
    let mut db = connect(&unfinished, true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(SURFACES_SCHEMA)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    set_meta(&tx, SESSION_FILE, &contents.session_digest)?;
    set_meta(&tx, NOTICES, &serde_json::to_string(&contents.notices)?)?;
    set_meta(&tx, SET_ASIDE, &serde_json::to_string(&contents.set_aside)?)?;
    let state = contents.model.state();
    write_changes(
        &tx,
        Model::new().state(),
        state,
        &Head::of(state, contents.model.next_id(), contents.model.revision()),
    )?;
    contents.surfaces.write(&tx)?;
    tx.commit()?;
    db.close().map_err(|(_, error)| error)?;
    rename(&unfinished, path)?;
    sync_folder(folder_of(path))?;
    Ok(())
}

fn create_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

fn resume(
    home: &Path,
    db: Connection,
    model: Model,
    origin: Origin,
    mut notices: Vec<Notice>,
) -> Result<OpenedState, Failure> {
    let journal = ask(&db, "PRAGMA journal_mode = WAL")?;
    if journal != "wal" {
        log::info!("paneflow-serve: the layout is saved with the {journal} journal");
    }
    if number(&db, "PRAGMA user_version")? == 1 {
        let grown = db.unchecked_transaction()?;
        grown.execute_batch(SURFACES_SCHEMA)?;
        grown.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        grown.commit()?;
    }
    let surfaces = SavedSurfaces::read(&db).only_in(model.state());
    let Remembered {
        mut set_aside,
        session_digest: known,
        ..
    } = Remembered::read(home, &db)?;
    let mut now = match known.split_once('\n') {
        Some((committed, pending)) => [committed.to_owned(), pending.to_owned()],
        None => [known.clone(), String::new()],
    };
    for (file, known) in session_files(home).into_iter().zip(&mut now) {
        match session_digest(&file) {
            Ok(digest) if digest != *known => {
                if !digest.is_empty() {
                    let reads_whole = session_files_in_place(home)
                        .into_iter()
                        .all(|(path, reads_whole)| path != file || reads_whole);
                    note_set_aside(&mut set_aside, file.clone(), !reads_whole);
                    notices.push(Notice {
                        reason: NoticeReason::SessionFileChanged,
                        message: format!(
                            "An older Paneflow changed {} after your layout moved out of it. Those changes stay in that file and are not shown here.",
                            file.display()
                        ),
                        kept: file,
                    });
                }
                *known = digest;
            }
            Ok(_) => {}
            Err(error) => {
                log::warn!(
                    "paneflow-serve: cannot tell whether {} changed: {error}",
                    file.display()
                );
                note_set_aside(&mut set_aside, file, true);
            }
        }
    }
    let now = joined(now);
    if now != known {
        let noted = db.unchecked_transaction()?;
        set_meta(&noted, NOTICES, &serde_json::to_string(&notices)?)?;
        set_meta(&noted, SET_ASIDE, &serde_json::to_string(&set_aside)?)?;
        set_meta(&noted, SESSION_FILE, &now)?;
        noted.commit()?;
    }
    set_meta(&db, WRITTEN_BY, env!("CARGO_PKG_VERSION"))?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    let saved = model.state().clone();
    let floor = model.next_id();
    if origin != Origin::Missing {
        model
            .ids()
            .claim(floor.saturating_add(LEASE_BLOCK).saturating_sub(1));
    }
    for notice in &notices {
        log::warn!("paneflow-serve: {}", notice.message);
    }
    Ok(OpenedState {
        store: StateStore {
            db,
            saved,
            head: None,
        },
        model,
        origin,
        notices,
        set_aside,
        surfaces,
    })
}

impl StateStore {
    pub fn save(&mut self, state: &State, next_id: u64, revision: u64) -> Result<(), String> {
        self.commit(state, next_id, revision)
            .map_err(|error| error.to_string())
    }

    fn commit(&mut self, state: &State, next_id: u64, revision: u64) -> Result<(), Failure> {
        let head = Head::of(state, next_id, revision);
        if self.head.as_ref() == Some(&head) && self.saved == *state {
            return Ok(());
        }
        self.head = None;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_changes(&tx, &self.saved, state, &head)?;
        tx.commit()?;
        self.saved = state.clone();
        self.head = Some(head);
        Ok(())
    }

    pub fn name_state(&mut self, key: StateKey, version: u64) -> Result<(), String> {
        name_state(&self.db, key, version).map_err(|error| error.to_string())
    }

    pub fn forget_state(&mut self, (surface, part): StateKey) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM surface_states WHERE surface = ?1 AND part = ?2",
                params![surface.cast_signed(), part.name()],
            )
            .map(drop)
            .map_err(|error| error.to_string())
    }

    pub fn forget_surface(&mut self, surface: u64) -> Result<(), String> {
        let forget = || {
            let tx = self.db.unchecked_transaction()?;
            for table in ["surface_states", "conversations"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE surface = ?1"),
                    [surface.cast_signed()],
                )?;
            }
            tx.commit()
        };
        forget().map_err(|error: rusqlite::Error| error.to_string())
    }

    pub fn forget_conversation(&mut self, surface: u64) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM conversations WHERE surface = ?1",
                [surface.cast_signed()],
            )
            .map(drop)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn hand_over(
        &mut self,
        conversation: &Conversation,
        write: impl FnOnce() -> Result<(), TypingError>,
    ) -> Result<(), NotOpened> {
        let surface = conversation.surface;
        self.forget_conversation(surface)?;
        log::info!(
            "paneflow-serve: the conversation of surface {surface} opens again: {}",
            conversation.command
        );
        write().map_err(|error| match error {
            TypingError::MaybeQueued(error) => NotOpened::GivenUp(error.to_string()),
            TypingError::NothingQueued(refusal) => {
                match record_conversation(&self.db, conversation) {
                    Ok(()) => NotOpened::Waits(refusal.to_string()),
                    Err(error) => NotOpened::Waits(format!(
                        "{refusal}, and the next start will not open it, because it could not be recorded again: {error}"
                    )),
                }
            }
        })
    }

    pub fn forget_notices(&mut self) -> Result<(), String> {
        set_meta(&self.db, NOTICES, "[]").map_err(|error| error.to_string())
    }

    pub fn remember_set_aside(&mut self, set_aside: &[SetAside]) -> Result<(), String> {
        let text = serde_json::to_string(set_aside).map_err(|error| error.to_string())?;
        set_meta(&self.db, SET_ASIDE, &text).map_err(|error| error.to_string())
    }

    #[cfg(test)]
    pub(crate) fn refuse_writes(&self, refused: bool) {
        self.db
            .pragma_update(None, "query_only", refused)
            .expect("the pragma applies");
    }
}

fn write_changes(
    db: &Connection,
    before: &State,
    after: &State,
    head: &Head,
) -> Result<(), Failure> {
    set_meta(db, LAYOUT, &serde_json::to_string(head)?)?;
    let known_workspaces: HashMap<u64, (usize, &Workspace)> = before
        .workspaces
        .iter()
        .enumerate()
        .map(|(position, workspace)| (workspace.id.get(), (position, workspace)))
        .collect();
    let mut put_workspace = db.prepare(
        "INSERT INTO workspaces (id, position, body) VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET position = excluded.position, body = excluded.body",
    )?;
    for (position, workspace) in after.workspaces.iter().enumerate() {
        let alone = without_parts(workspace);
        let unchanged = known_workspaces
            .get(&workspace.id.get())
            .is_some_and(|(known, before)| *known == position && without_parts(before) == alone);
        if !unchanged {
            put_workspace.execute(params![
                workspace.id.get().cast_signed(),
                position as i64,
                serde_json::to_string(&alone)?
            ])?;
        }
    }
    write_parts(db, "tabs", tabs_of(before), tabs_of(after))?;
    write_parts(db, "detached", detached_in(before), detached_in(after))?;
    for id in known_workspaces.keys() {
        if !after.workspaces.iter().any(|kept| kept.id.get() == *id) {
            db.execute("DELETE FROM workspaces WHERE id = ?1", [id.cast_signed()])?;
        }
    }
    Ok(())
}

fn write_parts<'a, T: Serialize + PartialEq + 'a>(
    db: &Connection,
    table: &str,
    before: impl Iterator<Item = (u64, (u64, usize, &'a T))>,
    after: impl Iterator<Item = (u64, (u64, usize, &'a T))>,
) -> Result<(), Failure> {
    let mut known: HashMap<u64, (u64, usize, &T)> = before.collect();
    let mut put = db.prepare(&format!(
        "INSERT INTO {table} (id, workspace, position, body) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (id) DO UPDATE SET workspace = excluded.workspace, position = excluded.position, body = excluded.body"
    ))?;
    for (id, (workspace, position, part)) in after {
        if known.remove(&id) != Some((workspace, position, part)) {
            put.execute(params![
                id.cast_signed(),
                workspace.cast_signed(),
                position as i64,
                serde_json::to_string(part)?
            ])?;
        }
    }
    for id in known.keys() {
        db.execute(
            &format!("DELETE FROM {table} WHERE id = ?1"),
            [id.cast_signed()],
        )?;
    }
    Ok(())
}

fn tabs_of(state: &State) -> impl Iterator<Item = (u64, (u64, usize, &Tab))> {
    state.workspaces.iter().flat_map(|workspace| {
        workspace
            .tabs
            .iter()
            .enumerate()
            .map(|(position, tab)| (tab.id.get(), (workspace.id.get(), position, tab)))
    })
}

fn detached_in(state: &State) -> impl Iterator<Item = (u64, (u64, usize, &Surface))> {
    state.workspaces.iter().flat_map(|workspace| {
        workspace
            .detached
            .iter()
            .enumerate()
            .map(|(position, surface)| (surface.id.get(), (workspace.id.get(), position, surface)))
    })
}

fn without_parts(workspace: &Workspace) -> Workspace {
    Workspace {
        tabs: Vec::new(),
        detached: Vec::new(),
        ..workspace.clone()
    }
}
