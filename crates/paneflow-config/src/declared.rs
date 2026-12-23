use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::schema::PROGRAM_RESUME_RULES_KEY;

pub const FILE_NAME: &str = "init-settings.json";

pub fn path_in(home: &Path) -> PathBuf {
    home.join(FILE_NAME)
}

pub fn merge(into: &mut Value, over: Value) {
    match (into, over) {
        (Value::Object(into), Value::Object(over)) => {
            for (key, value) in over {
                match into.get_mut(&key) {
                    Some(held) => merge(held, value),
                    None => {
                        into.insert(key, value);
                    }
                }
            }
        }
        (into, over) => *into = over,
    }
}

pub fn save_resume_rules(home: &Path, rules: Option<&Value>) -> io::Result<()> {
    let path = path_in(home);
    let Some(rules) = rules else {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    let text = serde_json::to_vec_pretty(&json!({PROGRAM_RESUME_RULES_KEY: rules}))?;
    if std::fs::read(&path).is_ok_and(|held| held == text) {
        return Ok(());
    }
    paneflow_home::write_atomically(&path, &text)
}

pub fn load_resume_rules(home: &Path) -> io::Result<Option<Value>> {
    if !paneflow_home::init_lua_path_in(home).exists() {
        return Ok(None);
    }
    let text = match std::fs::read(path_in(home)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut held: Value = serde_json::from_slice(&text)?;
    Ok(held
        .get_mut(PROGRAM_RESUME_RULES_KEY)
        .map(Value::take)
        .filter(Value::is_object))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_kept_until_the_file_that_declared_them_goes_away() {
        let home = tempfile::tempdir().unwrap();
        let init = paneflow_home::init_lua_path_in(home.path());
        std::fs::write(&init, "").unwrap();
        assert_eq!(load_resume_rules(home.path()).unwrap(), None);
        let rules = json!({"ssh": {"command": ["ssh"]}});
        save_resume_rules(home.path(), Some(&rules)).unwrap();
        assert_eq!(load_resume_rules(home.path()).unwrap(), Some(rules.clone()));
        std::fs::remove_file(&init).unwrap();
        assert_eq!(load_resume_rules(home.path()).unwrap(), None);
        std::fs::write(&init, "").unwrap();
        save_resume_rules(home.path(), None).unwrap();
        save_resume_rules(home.path(), None).unwrap();
        assert_eq!(load_resume_rules(home.path()).unwrap(), None);
        std::fs::write(path_in(home.path()), "{").unwrap();
        assert!(load_resume_rules(home.path()).is_err());
    }
}
