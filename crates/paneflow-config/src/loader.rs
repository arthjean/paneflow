use crate::schema::{validate_layout, PaneFlowConfig};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tracing::warn;

const MAX_CONFIG_SIZE_BYTES: u64 = 1 << 20;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    IoError {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("config path is not a regular file: {path}")]
    NotRegularFile { path: PathBuf },
    #[error("config file {path} is {actual} bytes, over the {maximum}-byte cap")]
    TooLarge {
        path: PathBuf,
        actual: u64,
        maximum: u64,
    },
    #[error("invalid config document: {0}")]
    ParseError(#[from] serde_json::Error),
}

pub fn config_path() -> Option<PathBuf> {
    paneflow_home::config_path()
}

pub fn lock_config_write(path: &Path) -> io::Result<File> {
    let target = paneflow_home::resolve_write_target(path)?;
    let name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a config file name is required",
        )
    })?;
    let mut lock_name = OsString::from(".");
    lock_name.push(name);
    lock_name.push(".lock");
    let lock_path = target.with_file_name(lock_name);
    if let Some(parent) = lock_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    Ok(lock)
}

pub fn session_path() -> Option<PathBuf> {
    paneflow_home::session_path()
}

pub fn load_config() -> PaneFlowConfig {
    let Some(path) = config_path() else {
        warn!("could not determine config directory; using defaults");
        return PaneFlowConfig::default();
    };

    load_config_from_path(&path)
}

pub fn read_config_string(path: &Path) -> Result<Option<String>, ConfigError> {
    let file = match paneflow_home::open_for_reading(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::IoError {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let metadata = file.metadata().map_err(|source| ConfigError::IoError {
        path: path.to_path_buf(),
        source,
    })?;
    match metadata {
        meta if !meta.file_type().is_file() => Err(ConfigError::NotRegularFile {
            path: path.to_path_buf(),
        }),
        meta if meta.len() > MAX_CONFIG_SIZE_BYTES => Err(ConfigError::TooLarge {
            path: path.to_path_buf(),
            actual: meta.len(),
            maximum: MAX_CONFIG_SIZE_BYTES,
        }),
        _ => {
            let mut contents = String::new();
            match file
                .take(MAX_CONFIG_SIZE_BYTES + 1)
                .read_to_string(&mut contents)
            {
                Ok(_) if contents.len() as u64 <= MAX_CONFIG_SIZE_BYTES => Ok(Some(contents)),
                Ok(_) => Err(ConfigError::TooLarge {
                    path: path.to_path_buf(),
                    actual: contents.len() as u64,
                    maximum: MAX_CONFIG_SIZE_BYTES,
                }),
                Err(source) => Err(ConfigError::IoError {
                    path: path.to_path_buf(),
                    source,
                }),
            }
        }
    }
}

pub fn load_config_from_path(path: &std::path::Path) -> PaneFlowConfig {
    match read_config_string(path) {
        Ok(Some(contents)) => parse_and_validate_with_path(&contents, path),
        Ok(None) => PaneFlowConfig::default(),
        Err(error) => {
            warn!("{error}; using defaults");
            PaneFlowConfig::default()
        }
    }
}

#[cfg(test)]
fn parse_and_validate(json: &str) -> PaneFlowConfig {
    parse_and_validate_with_path(json, Path::new("<config>"))
}

pub fn parse_and_validate_with_path(json: &str, path: &Path) -> PaneFlowConfig {
    try_parse_and_validate(json).unwrap_or_else(|e| {
        warn!("invalid config {}: {e}; using defaults", path.display());
        PaneFlowConfig::default()
    })
}

pub fn normalize_glass_panes(root: &mut Map<String, Value>) {
    if root.get("interface_style").and_then(Value::as_str) == Some("glass") {
        root.insert("interface_style".into(), Value::String("rounded".into()));
        if root.get("glass_panes").is_none_or(Value::is_null) {
            root.insert("glass_panes".into(), Value::Bool(true));
        }
    }
}

pub fn try_parse_and_validate(json: &str) -> Result<PaneFlowConfig, ConfigError> {
    let mut root: Map<String, Value> = serde_json::from_str(json)?;
    normalize_glass_panes(&mut root);
    match root.get("$schemaVersion") {
        Some(Value::String(version)) if version != "1.0.0" => {
            warn!("config schema version `{version}` is not recognized; loading leniently");
        }
        Some(Value::String(_)) | None => {}
        Some(_) => warn!("config schema version is not a string; ignoring it"),
    }
    for error in agent_button_visibility_errors(&root) {
        warn!("{error}");
    }
    for error in terminal_toggle_errors(&root) {
        warn!("{error}");
    }

    let mut config: PaneFlowConfig = serde_json::from_value(Value::Object(root))?;
    for error in config.agent_sandbox_profiles().errors() {
        warn!("{error}");
    }
    for error in config.program_resume_settings().errors() {
        warn!("{error}");
    }

    for cmd in &mut config.commands {
        if let Some(ws) = cmd.workspace_mut() {
            if let Some(ref mut layout) = ws.layout {
                validate_layout(layout);
            }
        }
    }

    Ok(config)
}

const TERMINAL_TOGGLES: [(&str, bool); 1] = [("prefer_generated_titles", true)];

pub fn terminal_toggle_errors(root: &Map<String, Value>) -> Vec<String> {
    let Some(terminal) = root.get("terminal").and_then(Value::as_object) else {
        return Vec::new();
    };
    TERMINAL_TOGGLES
        .iter()
        .filter_map(|(key, default)| {
            terminal
                .get(*key)
                .filter(|value| !matches!(value, Value::Bool(_) | Value::Null))
                .map(|value| {
                    format!("config key `terminal.{key}` must be true, false or null, not {value}; the default {default} applies")
                })
        })
        .collect()
}

pub fn agent_button_visibility_errors(root: &Map<String, Value>) -> Vec<String> {
    root.iter()
        .filter(|(key, _)| key.ends_with(crate::schema::AGENT_BUTTON_VISIBILITY_SUFFIX))
        .filter(|(_, value)| !matches!(value, Value::Bool(_) | Value::Null))
        .map(|(key, value)| {
            format!("config key `{key}` must be true, false or null, not {value}; the button keeps its default visibility")
        })
        .collect()
}
#[cfg(test)]
#[path = "loader_tests/core.rs"]
mod core_tests;
#[cfg(test)]
#[path = "loader_tests/session.rs"]
mod session_tests;
#[cfg(test)]
#[path = "loader_tests/settings.rs"]
mod settings_tests;
#[cfg(test)]
#[path = "loader_tests/spaces.rs"]
mod spaces_tests;
