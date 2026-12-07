use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};

use super::fixture::{Layout, PaneSpec, WindowFixture, WorkspaceSpec};

const TERMINALS: &str = include_str!("changes_window.terminals.json");

const BASE: &str = "9ee6e19";
const WORK: &str = "5692fff";

pub(crate) const GRIDS: [(usize, usize); 1] = [(75, 48)];

pub(crate) const DOCK_WIDTH: f32 = 682.;
pub(crate) const OPEN_FILE: &str = "xtask/src/parity/mod.rs";
pub(crate) const TOP_FILE: (&str, f32) = ("xtask/src/differential/coverage.rs", 18.);

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let status = crate::git_fixture::command(repo, args)
        .status()
        .with_context(|| format!("running git {args:?}"))?;
    ensure!(status.success(), "git {args:?} failed: {status}");
    Ok(())
}

pub(crate) fn repository(out: &Path) -> Result<PathBuf> {
    let source = std::env::var_os("PANEFLOW_SCENE_SDK_REPO")
        .map(PathBuf::from)
        .ok_or_else(|| {
            anyhow!(
                "set PANEFLOW_SCENE_SDK_REPO to a clone of \
                 https://github.com/arthjean/claude-agent-sdk-rust"
            )
        })?;
    let repo = out.join("claude-agent-sdk-rust");
    if repo.exists() {
        std::fs::remove_dir_all(&repo)?;
    }
    let source_arg = source.to_string_lossy().into_owned();
    let repo_arg = repo.to_string_lossy().into_owned();
    let status = crate::git_fixture::command(
        out,
        &["clone", "--quiet", "--no-checkout", &source_arg, &repo_arg],
    )
    .status()?;
    ensure!(status.success(), "cloning {}", source.display());
    git(&repo, &["checkout", "--quiet", "-B", "main", BASE])?;
    git(&repo, &["checkout", WORK, "--", "."])?;
    git(&repo, &["reset", "--quiet"])?;
    Ok(repo)
}

fn workspace(
    title: &'static str,
    git: Option<(usize, usize)>,
    tab: Option<&'static str>,
) -> WorkspaceSpec {
    WorkspaceSpec {
        title,
        cwd: "/home/arthur/dev".into(),
        git,
        tab,
        expanded: true,
    }
}

pub(crate) fn fixture(repo: &Path) -> WindowFixture {
    let mut arthjean = workspace("arthjean", None, None);
    arthjean.expanded = false;
    let mut sdk = workspace(
        "claude-agent-sdk-rust",
        Some((2521, 146)),
        Some("Épic EP-010 du PRD parity-hardening"),
    );
    sdk.cwd = repo.display().to_string();
    WindowFixture {
        workspaces: vec![
            workspace("paneflow", Some((1, 0)), Some("paneflow")),
            workspace("paneflow-agent-legacy-git-backup", Some((1, 0)), None),
            workspace("paneflow-browser", Some((1, 0)), Some("Avis sur le projet")),
            workspace("paneflow-gpui-bump", Some((1, 0)), None),
            workspace("cerata", None, Some("Avis sur le projet")),
            arthjean,
            sdk,
            workspace("corpus-engineer", None, None),
            workspace("crowbot", None, None),
            workspace("mistral-vibe-rs", None, None),
            workspace("neo-compute", Some((66, 0)), None),
            workspace("pf", None, None),
            workspace(
                "rust-doctor",
                Some((251, 91)),
                Some("Certification de l'épopée EP-006 du PRD"),
            ),
        ],
        active: 6,
        layout: Layout::Single(PaneSpec {
            agent: Some("claude"),
            title: "Claude Code",
            output: super::vt::stream(TERMINALS, "claude"),
        }),
        focused: 0,
    }
}
