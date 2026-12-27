use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use paneflow_home::held::Folder;

use super::{
    conductor_skill_with_naming, fingerprint, integration_runtime, refuse_symlink, status_for,
    CliOptions, IntegrationState, IntegrationStatus, Runtime, RuntimeSkillsDir, CONDUCTOR_SKILL,
    RUNTIMES,
};
use crate::io;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

struct Project {
    root: Folder,
    records: PathBuf,
}

impl Project {
    fn current() -> Result<Self> {
        let current = std::env::current_dir()?.canonicalize()?;
        let home = paneflow_home::paneflow_home()
            .ok_or_else(|| anyhow!("cannot resolve PANEFLOW_HOME"))?;
        Ok(Self {
            root: Folder::at(&current)?,
            records: home.join("integrations").join("projects"),
        })
    }

    fn record(&self, directory: &str) -> PathBuf {
        let target = self.root.path().join(directory);
        let key = fingerprint(target.as_os_str().as_encoded_bytes());
        self.records.join(format!("{key}.json"))
    }

    fn skill_folder(&self, directory: &str, create: bool) -> Result<Option<Folder>> {
        let mut folder = None;
        for component in [directory, "skills", CONDUCTOR_SKILL] {
            let name = OsStr::new(component);
            let parent = folder.as_ref().unwrap_or(&self.root);
            folder = Some(match parent.folder_on_same_mount(name) {
                Ok(child) => child,
                Err(error) if error.kind() == ErrorKind::NotFound && create => {
                    match parent.new_folder(name) {
                        Ok(child) => child,
                        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                            parent.folder_on_same_mount(name)?
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            });
        }
        Ok(folder)
    }

    fn read_between_changes<T>(&self, read: impl Fn() -> Result<T>) -> Result<T> {
        read().or_else(|refused| match io::lock_config(&self.records) {
            Ok(_no_change_runs) => read(),
            Err(_) => Err(refused),
        })
    }

    fn status(&self, runtime: &'static Runtime) -> Result<IntegrationStatus> {
        let mut status = status_for(runtime, None);
        status.post_install_step = None;
        if status.state == IntegrationState::UnsupportedPlatform {
            return Ok(status);
        }
        let Some(directory) = skill_directory(runtime) else {
            return Ok(IntegrationStatus {
                state: IntegrationState::DetectionOnly,
                ..status
            });
        };
        let existing = self.skill_folder(directory, false)?;
        let skill = existing.as_ref().map(read_skill).transpose()?.flatten();
        let record = read_record(&self.record(directory), skill.as_deref())?;
        Ok(project_status(status, &record, skill.as_deref()))
    }
}

fn skill_directory(runtime: &Runtime) -> Option<&'static str> {
    Some(match runtime.integration.skills_dir? {
        RuntimeSkillsDir::Claude => ".claude",
        RuntimeSkillsDir::Agents => ".agents",
    })
}

fn read_record(path: &Path, skill: Option<&[u8]>) -> Result<Value> {
    refuse_symlink(path)?;
    match std::fs::read(path) {
        Ok(bytes) => {
            let saved: Value = serde_json::from_slice(&bytes)
                .with_context(|| format!("read project integration record {}", path.display()))?;
            if let Some(pending) = saved.get("pending") {
                let before = &saved["before"];
                if valid_record(pending) && (before.is_null() || valid_record(before)) {
                    return Ok(
                        if skill.is_some_and(|bytes| managed_skill(pending, bytes)) {
                            pending.clone()
                        } else {
                            before.clone()
                        },
                    );
                }
            } else if valid_record(&saved) {
                return Ok(saved);
            }
            bail!("invalid project integration record {}", path.display());
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(error.into()),
    }
}

fn valid_record(record: &Value) -> bool {
    record["runtimes"].is_object()
        && record["sha256"].is_string()
        && record["session_naming"].is_boolean()
}

fn save_record(path: &Path, record: &Value) -> Result<()> {
    io::write_if_changed_unlocked(path, &serde_json::to_vec_pretty(record)?)?;
    Ok(())
}

fn read_skill(folder: &Folder) -> Result<Option<Vec<u8>>> {
    match folder.file(OsStr::new("SKILL.md")) {
        Ok(mut file) => {
            let mut skill = Vec::new();
            file.read_to_end(&mut skill)?;
            Ok(Some(skill))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn managed_skill(record: &Value, bytes: &[u8]) -> bool {
    record["sha256"]
        .as_str()
        .is_some_and(|hash| hash == fingerprint(bytes))
}

fn project_status(
    mut status: IntegrationStatus,
    record: &Value,
    skill: Option<&[u8]>,
) -> IntegrationStatus {
    status.state = if skill.is_some() && record["runtimes"][status.slug].as_bool() == Some(true) {
        IntegrationState::Installed
    } else {
        IntegrationState::NotInstalled
    };
    if skill.is_some_and(|skill| !managed_skill(record, skill)) {
        status.notes.push(
            "The project skill contains changes or belongs to another installation.".to_owned(),
        );
    }
    status
}

pub(super) fn list() -> Result<Vec<IntegrationStatus>> {
    let project = Project::current()?;
    project.read_between_changes(|| {
        RUNTIMES
            .iter()
            .map(|runtime| project.status(runtime))
            .collect()
    })
}

pub(super) fn change(action: &str, slug: &str, options: &CliOptions) -> Result<IntegrationStatus> {
    let project = Project::current()?;
    let runtime = integration_runtime(slug)?;
    let directory = skill_directory(runtime).ok_or_else(|| {
        anyhow!(
            "{} has no supported project skills directory",
            runtime.label
        )
    })?;
    if !runtime.supports_current_platform() {
        bail!(
            "{} integration is not supported on this platform",
            runtime.label
        );
    }
    if options.dry_run {
        return project.read_between_changes(|| project.status(runtime));
    }

    let record_path = project.record(directory);
    io::with_config_lock(&record_path, || {
        let installing = action == "install";
        let folder = project.skill_folder(directory, installing)?;
        let skill = folder.as_ref().map(read_skill).transpose()?.flatten();
        let mut record = read_record(&record_path, skill.as_deref())?;
        if installing {
            let folder = folder
                .as_ref()
                .context("project skill directory was not created")?;
            if skill
                .as_deref()
                .is_none_or(|bytes| managed_skill(&record, bytes))
            {
                let naming = options
                    .session_naming
                    .or(record["session_naming"].as_bool())
                    .unwrap_or_default();
                let desired = conductor_skill_with_naming(naming);
                let mut next_record = record.clone();
                next_record["sha256"] = json!(fingerprint(desired.as_bytes()));
                next_record["session_naming"] = json!(naming);
                next_record["runtimes"][runtime.slug] = json!(true);
                if skill.as_deref() != Some(desired.as_bytes()) {
                    let transition = json!({"before": record, "pending": next_record});
                    save_record(&record_path, &transition)?;
                    write_skill(folder, desired.as_bytes(), skill.as_deref())?;
                } else {
                    save_record(&record_path, &next_record)?;
                }
            }
        } else if let Some(owners) = record["runtimes"].as_object_mut() {
            if owners.remove(runtime.slug).is_none() {
                return project.status(runtime);
            }
            if owners.is_empty() {
                let managed = skill
                    .as_deref()
                    .filter(|bytes| managed_skill(&record, bytes));
                if let (Some(folder), Some(bytes)) = (folder.as_ref(), managed) {
                    folder.delete_file_holding(OsStr::new("SKILL.md"), bytes)?;
                }
                std::fs::remove_file(&record_path)?;
            } else {
                save_record(&record_path, &record)?;
            }
        }
        drop(folder);
        project.status(runtime)
    })
}

fn write_skill(folder: &Folder, bytes: &[u8], original: Option<&[u8]>) -> Result<()> {
    let name = OsStr::new("SKILL.md");
    let temporary = paneflow_home::temporary_name_for(name);
    let staged = folder.new_file(OsStr::new(&temporary), bytes)?;
    let publish = (|| {
        if read_skill(folder)?.as_deref() != original {
            bail!("the project skill changed while it was being installed");
        }
        folder.publish(&staged, name, original.is_some())?;
        Ok(())
    })();
    if publish.is_err() {
        let _ = folder.discard(&staged);
    }
    publish
}
