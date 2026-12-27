use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use paneflow_home::links::real_path_even_if_missing;

use super::SandboxPlan;
use super::workdir::worktree_holding;

const MOST_LINKS_MACOS_FOLLOWS: usize = 32;

pub(super) fn quoted(path: &Path) -> String {
    let mut out = String::from("\"");
    for character in path.display().to_string().chars() {
        if matches!(character, '"' | '\\') {
            out.push('\\');
        }
        out.push(character);
    }
    out.push('"');
    out
}

fn named(path: &Path) -> Vec<PathBuf> {
    let mut forms = vec![path.to_path_buf()];
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let beside = real_path_even_if_missing(parent).join(name);
        if beside != path {
            forms.push(beside);
        }
    }
    forms
}

fn named_or_reached(path: &Path) -> Vec<PathBuf> {
    let mut forms = named(path);
    let reached = real_path_even_if_missing(path);
    if !forms.contains(&reached) {
        forms.push(reached);
    }
    forms
}

fn steps_of(path: &Path) -> impl DoubleEndedIterator<Item = OsString> {
    path.components().map(|step| step.as_os_str().to_owned())
}

fn links_crossed_to(path: &Path) -> Vec<PathBuf> {
    let mut links = Vec::new();
    let mut ahead: VecDeque<OsString> = steps_of(path).collect();
    let mut reached = PathBuf::new();
    while let Some(step) = ahead.pop_front() {
        if step == Component::ParentDir.as_os_str() {
            reached.pop();
            continue;
        }
        if step == Component::CurDir.as_os_str() {
            continue;
        }
        reached.push(&step);
        if !reached.is_symlink() {
            continue;
        }
        let Ok(target) = std::fs::read_link(&reached) else {
            continue;
        };
        links.push(reached.clone());
        if links.len() == MOST_LINKS_MACOS_FOLLOWS {
            break;
        }
        reached.pop();
        for step in steps_of(&target).rev() {
            ahead.push_front(step);
        }
    }
    links
}

pub(super) fn profile(plan: &SandboxPlan) -> String {
    let mut rules = vec!["(version 1)".to_string(), "(allow default)".to_string()];
    let panes = paneflow_home::panes_dir_in(&plan.home);
    for form in named_or_reached(&panes) {
        rules.push(format!(
            "(deny network-outbound (remote unix-socket (subpath {})))",
            quoted(&form)
        ));
    }
    for form in named(&plan.pane_dir) {
        rules.push(format!(
            "(allow network-outbound (remote unix-socket (subpath {})))",
            quoted(&form)
        ));
    }
    for endpoint in &plan.shared_endpoints {
        for form in named_or_reached(endpoint) {
            rules.push(format!(
                "(deny network-outbound (remote unix-socket (path-literal {})))",
                quoted(&form)
            ));
        }
    }
    let closed = [
        Some(&*plan.home),
        Some(&*panes),
        plan.session_data_dir.parent(),
    ];
    for form in closed.into_iter().flatten().flat_map(named_or_reached) {
        let rule = format!("(deny file-write* (subpath {}))", quoted(&form));
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    let mut writable = named(&plan.pane_dir);
    writable.extend(named(&plan.session_data_dir));
    if worktree_holding(&plan.home, &plan.cwd).is_some() {
        writable.push(plan.cwd.clone());
    }
    for dir in writable {
        rules.push(format!("(allow file-write* (subpath {}))", quoted(&dir)));
    }
    for form in named(&plan.pane_dir) {
        rules.push(format!(
            "(deny file-write-create file-write-unlink (literal {}))",
            quoted(&form)
        ));
    }
    let mut fixed: Vec<PathBuf> = Vec::new();
    let anchors = plan
        .shared_endpoints
        .iter()
        .chain(std::iter::once(&plan.home))
        .chain(panes.is_symlink().then_some(&panes));
    let forms = anchors.flat_map(|anchor| {
        let links = links_crossed_to(anchor);
        named_or_reached(anchor).into_iter().chain(links)
    });
    for form in forms {
        for path in form.ancestors().filter(|path| path.parent().is_some()) {
            if !fixed.iter().any(|known| known == path) {
                fixed.push(path.to_path_buf());
            }
        }
    }
    for path in fixed {
        rules.push(format!("(deny file-write* (literal {}))", quoted(&path)));
    }
    for operation in ["signal", "process-info*"] {
        rules.push(format!("(deny {operation})"));
        rules.push(format!("(allow {operation} (target same-sandbox))"));
    }
    rules.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_home::links::link_directory;

    fn closes(profile: &str, folder: &Path) -> Option<usize> {
        profile.find(&format!("(deny file-write* (subpath {}))", quoted(folder)))
    }

    fn opened(profile: &str) -> Vec<String> {
        let rule = |line: &str| {
            line.strip_prefix("(allow file-write* (subpath ")
                .map(str::to_owned)
        };
        profile.lines().filter_map(rule).collect()
    }

    fn plan_in(home: &Path) -> SandboxPlan {
        SandboxPlan::new(home, "s-1", home, [home.join("host.sock")])
    }

    #[test]
    fn a_linked_home_is_closed_under_its_link_and_its_real_path() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_path_buf();
        let real = root.join("disk").join("home");
        std::fs::create_dir_all(&real).unwrap();
        let linked = root.join("linked");
        link_directory(&real, &linked).unwrap();
        let real = real.canonicalize().unwrap();
        for panes_exist in [false, true] {
            if panes_exist {
                std::fs::create_dir(paneflow_home::panes_dir_in(&real)).unwrap();
            }
            let plan = plan_in(&linked);
            let profile = profile(&plan);
            let own_in = |home: &Path| {
                let own = quoted(&paneflow_home::pane_dir_in(home, "s-1"));
                profile.find(&format!("(allow file-write* (subpath {own}))"))
            };
            for home in [&linked, &real] {
                let closed =
                    closes(&profile, home).unwrap_or_else(|| panic!("{home:?}: {profile}"));
                assert!(
                    own_in(home).is_some_and(|open| closed < open),
                    "{home:?}: {profile}"
                );
                let network = quoted(&paneflow_home::panes_dir_in(home));
                let network =
                    format!("(deny network-outbound (remote unix-socket (subpath {network})))");
                assert!(profile.contains(&network), "{home:?}: {profile}");
            }
            assert_eq!(opened(&profile).len(), 4, "{profile}");
        }
    }

    #[test]
    fn a_link_inside_the_home_is_closed_where_it_leads_and_opens_only_the_own_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_path_buf();
        let (home, panes, own) = (
            root.join("home"),
            root.join("panes-elsewhere"),
            root.join("x"),
        );
        for folder in [&home, &panes, &own] {
            std::fs::create_dir(folder).unwrap();
        }
        link_directory(&panes, &paneflow_home::panes_dir_in(&home)).unwrap();
        let name = paneflow_home::pane_dir_in(&home, "s-1");
        let name = name.file_name().unwrap();
        link_directory(&own, &panes.join(name)).unwrap();
        let (panes, own) = (panes.canonicalize().unwrap(), own.canonicalize().unwrap());
        let plan = plan_in(&home);
        let profile = profile(&plan);
        assert!(closes(&profile, &panes).is_some(), "{profile}");
        let opened = opened(&profile);
        assert!(
            opened.contains(&format!("{}))", quoted(&panes.join(name)))),
            "{profile}"
        );
        assert!(
            !opened.contains(&format!("{}))", quoted(&own))),
            "{profile}"
        );
    }

    #[test]
    fn every_link_on_the_way_to_the_home_and_its_panes_is_fixed_in_place() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let folder = |parent: &Path, name: &str| {
            let folder = parent.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        let (dotfiles, disk) = (folder(root, "dotfiles"), folder(root, "disk"));
        let (home, panes) = (folder(&disk, "home"), folder(&disk, "panes"));
        let first = root.join("linked");
        let middle = dotfiles.join("pf");
        link_directory(&home, &middle).unwrap();
        link_directory(&middle, &first).unwrap();
        let middle_of_the_panes = dotfiles.join("panes");
        link_directory(&panes, &middle_of_the_panes).unwrap();
        let linked_panes = paneflow_home::panes_dir_in(&home);
        link_directory(&middle_of_the_panes, &linked_panes).unwrap();
        let profile = profile(&plan_in(&first));
        let real = if cfg!(windows) {
            root.to_path_buf()
        } else {
            root.canonicalize().unwrap()
        };
        let reached = [
            &first,
            &middle,
            &dotfiles,
            &middle_of_the_panes,
            &linked_panes,
            &disk,
        ]
        .map(|path| real.join(path.strip_prefix(root).unwrap()));
        for fixed in reached.iter().chain([&first]) {
            let rule = format!("(deny file-write* (literal {}))", quoted(fixed));
            assert!(profile.contains(&rule), "{fixed:?}: {profile}");
        }
    }

    #[test]
    fn links_that_lead_back_to_themselves_are_followed_a_bounded_number_of_times() {
        let scratch = tempfile::tempdir().unwrap();
        let (one, other) = (scratch.path().join("one"), scratch.path().join("other"));
        link_directory(&other, &one).unwrap();
        link_directory(&one, &other).unwrap();
        assert_eq!(links_crossed_to(&one).len(), MOST_LINKS_MACOS_FOLLOWS);
    }

    #[test]
    fn a_home_that_does_not_exist_yet_is_closed_under_the_real_path_it_will_have() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_path_buf();
        let disk = root.join("disk");
        std::fs::create_dir(&disk).unwrap();
        let linked = root.join("linked");
        link_directory(&disk, &linked).unwrap();
        let profile = profile(&plan_in(&linked.join("new").join("home")));
        let real = disk.canonicalize().unwrap().join("new").join("home");
        assert!(closes(&profile, &real).is_some(), "{profile}");
    }
}
