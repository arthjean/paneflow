use serde_json::{Value, json};

use super::{Far, heard};

impl Far {
    pub(super) fn ask_its_folder(&self) {
        let asked = json!({"session": self.remote().session});
        if let Ok(known) = self.machine().call("session.inspect", asked) {
            let shown = ["folder_there", "current_cwd", "cwd"];
            self.hear_folder(shown.iter().find_map(|name| known[*name].as_str()));
        }
    }

    pub(super) fn hear_row(&self, row: &Value) {
        self.hear_folder(row["cwd"].as_str());
    }

    fn hear_folder(&self, folder: Option<&str>) {
        let Some(folder) = folder.map(heard::line).filter(|folder| !folder.is_empty()) else {
            return;
        };
        if self.moved_to(&folder)
            && let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
        {
            host.note_far_folder(session, folder);
        }
    }
}
