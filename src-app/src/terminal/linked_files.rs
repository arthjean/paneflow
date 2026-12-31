use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{AnyWindowHandle, BackgroundExecutor, Context, Task};

use super::element::{detect_remote_paths, file_of_a_local_url, files_named_on_line};
use super::link_fallback::{
    LooseLinkScope, link_index, link_is_ambiguous, loose_link_zones, workspace_root,
};
use super::types::{GridLineText, HyperlinkSource, HyperlinkZone};
use super::view::{HoverLinkResolver, TerminalEvent, TerminalView};

const PATIENCE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LinkedFile {
    Here {
        path: PathBuf,
        line: Option<u32>,
        col: Option<u32>,
    },
    OnItsHost(String),
}

impl LinkedFile {
    fn names_the_file_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Here { path, .. }, Self::Here { path: other, .. }) => path == other,
            _ => self == other,
        }
    }
}

struct Found {
    row: i32,
    column: usize,
    file: LinkedFile,
}

struct Screen {
    lines: Vec<GridLineText>,
    addresses: Option<Receiver<Vec<HyperlinkZone>>>,
}

impl Screen {
    fn addresses(&mut self) -> Vec<HyperlinkZone> {
        self.addresses
            .take()
            .and_then(|answer| answer.recv_timeout(PATIENCE).ok())
            .unwrap_or_default()
    }
}

fn in_reading_order(mut found: Vec<Found>) -> Vec<LinkedFile> {
    found.sort_by_key(|found| (found.row, found.column));
    let mut files: Vec<LinkedFile> = Vec::new();
    for found in found {
        if !files.iter().any(|file| file.names_the_file_of(&found.file)) {
            files.push(found.file);
        }
    }
    files
}

fn found_at(zone: &HyperlinkZone, file: LinkedFile) -> Found {
    Found {
        row: zone.start.line.0,
        column: zone.start.column.0,
        file,
    }
}

async fn files_here(
    mut screen: Screen,
    resolver: HoverLinkResolver,
    scope: LooseLinkScope,
    executor: BackgroundExecutor,
) -> Vec<LinkedFile> {
    let mut found = Vec::new();
    for zone in screen.addresses() {
        if let Some(path) = file_of_a_local_url(&zone.uri) {
            let file = LinkedFile::Here {
                path,
                line: None,
                col: None,
            };
            found.push(found_at(&zone, file));
        }
    }
    let cwd = scope.cwd.clone();
    let mut is_indexed = true;
    for line in &screen.lines {
        let columns = &line.char_to_column;
        let mut zones = resolver(&line.text, line.line, columns, cwd.as_deref());
        if is_indexed {
            let loose = loose_link_zones(
                &line.text,
                line.line,
                columns,
                scope.clone(),
                executor.clone(),
            )
            .await;
            zones.extend(loose.zones);
            is_indexed = loose.settled;
        }
        for zone in &zones {
            let is_a_file = match zone.source {
                HyperlinkSource::FilePath => true,
                HyperlinkSource::CodePath => !link_is_ambiguous(zone),
                _ => false,
            };
            if is_a_file {
                let file = LinkedFile::Here {
                    path: PathBuf::from(&zone.uri),
                    line: zone.line,
                    col: zone.col,
                };
                found.push(found_at(zone, file));
            }
        }
        for (start, path) in files_named_on_line(&line.text, cwd.as_deref()) {
            let letter = line.text[..start].chars().count();
            found.push(Found {
                row: line.line.0,
                column: columns.get(letter).copied().unwrap_or_default(),
                file: LinkedFile::Here {
                    path,
                    line: None,
                    col: None,
                },
            });
        }
    }
    in_reading_order(found)
}

fn zones_on_the_host(mut screen: Screen) -> Vec<HyperlinkZone> {
    let mut zones = screen.addresses();
    for line in &screen.lines {
        zones.extend(detect_remote_paths(
            &line.text,
            line.line,
            &line.char_to_column,
        ));
    }
    zones
}

impl TerminalView {
    pub(crate) fn quick_look(&self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        let files = self.files_on_screen(cx);
        cx.spawn(async move |this, cx| {
            let files = files.await;
            let _ = this.update(cx, |_, cx| {
                cx.emit(TerminalEvent::QuickLook { files, window });
            });
        })
        .detach();
    }

    fn files_on_screen(&self, cx: &mut Context<Self>) -> Task<Vec<LinkedFile>> {
        if self.terminal.on_another_host {
            return Task::ready(Vec::new());
        }
        let backend = self.terminal.session_backend();
        let screen = Screen {
            lines: backend.lines_on_screen(),
            addresses: backend.request_links_on_screen(),
        };
        let executor = cx.background_executor().clone();
        if self.terminal.remote {
            let zones = executor.spawn(async move { zones_on_the_host(screen) });
            return cx.spawn(async move |this, cx| {
                let zones = zones.await;
                this.update(cx, |view, _| {
                    let found = zones
                        .iter()
                        .filter_map(|zone| {
                            let path = view.path_on_its_host(zone)?;
                            Some(found_at(zone, LinkedFile::OnItsHost(path)))
                        })
                        .collect();
                    in_reading_order(found)
                })
                .unwrap_or_default()
            });
        }
        let root = workspace_root(self.launch_workspace_id(), cx);
        let scope = LooseLinkScope {
            cwd: self.terminal.current_cwd.as_deref().map(PathBuf::from),
            index: link_index(root.as_deref(), cx),
            root,
        };
        let resolver = self.hover_link_resolver;
        executor
            .clone()
            .spawn(files_here(screen, resolver, scope, executor))
    }
}
