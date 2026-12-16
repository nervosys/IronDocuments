// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use dewey::prelude::*;
use irondocuments::{doc::PageSize, engine::DisplayList};

use super::{App, Session, canvas};

#[derive(Default)]
pub(super) struct PageView {
    pub numbers: bool,
    pub margins: bool,
    pub details: bool,
    file: Option<FileLookup>,
}

impl PageView {
    pub(super) fn clear_file_details(&mut self) {
        self.file = None;
    }
}

struct FileLookup {
    path: PathBuf,
    details: Option<FileDetails>,
}

pub(super) struct FileDetails {
    created: Option<String>,
    modified: Option<String>,
    git: Option<GitChange>,
}

struct GitChange {
    committed: String,
    author: String,
}

fn file_date(time: std::io::Result<SystemTime>) -> Option<String> {
    let timestamp = jiff::Timestamp::try_from(time.ok()?).ok()?;
    Some(timestamp.strftime("%F %T UTC").to_string())
}

fn last_git_change(path: &Path) -> Option<GitChange> {
    let mut git = std::process::Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        git.creation_flags(0x08000000);
    }
    let output = git
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(path.parent()?)
        .args(["log", "-1", "--follow", "--format=%cI%x00%an", "--"])
        .arg(path.file_name()?)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (committed, author) = text.trim_end().split_once('\0')?;
    Some(GitChange {
        committed: committed.replace('T', " "),
        author: author.to_owned(),
    })
}

impl FileDetails {
    pub(super) fn read(path: &Path) -> Self {
        let metadata = std::fs::metadata(path).ok();
        Self {
            created: metadata
                .as_ref()
                .and_then(|metadata| file_date(metadata.created())),
            modified: metadata
                .as_ref()
                .and_then(|metadata| file_date(metadata.modified())),
            git: last_git_change(path),
        }
    }
}

impl App {
    pub(super) fn update_file_details(&mut self) {
        if !self.page_view.details || !self.inspector_open {
            return;
        }
        let Some(path) = self.session().and_then(Session::source_path) else {
            return;
        };
        if self
            .page_view
            .file
            .as_ref()
            .is_some_and(|lookup| lookup.path == path)
        {
            return;
        }
        if let Some(backend) = &self.backend {
            let path = path.to_owned();
            backend.request_file_details(path.clone());
            self.page_view.file = Some(FileLookup {
                path,
                details: None,
            });
        }
    }

    pub(super) fn finish_file_details(&mut self, path: PathBuf, details: FileDetails) {
        if let Some(lookup) = self
            .page_view
            .file
            .as_mut()
            .filter(|lookup| lookup.path == path)
        {
            lookup.details = Some(details);
        }
    }

    pub(super) fn toggle_document_details(&mut self) {
        self.page_view.details = !self.page_view.details;
        self.page_view.clear_file_details();
        if self.page_view.details {
            self.inspector_open = true;
            self.update_file_details();
        }
    }

    /// Who last changed the selected cell or block, as Details rows.
    pub(super) fn attribution_rows(&self, session: &Session) -> Vec<(&'static str, String)> {
        let who = |name: String, agent: bool, at: u64| {
            if at == 0 {
                "the imported file".to_string()
            } else if agent {
                format!("agent {name}")
            } else {
                "you".to_string()
            }
        };
        if let Some((sheet, row, column)) = self.active_cell() {
            let answer = session
                .cell_author(sheet as u32, row, column)
                .unwrap_or_default();
            let author = if answer["known"] == true {
                who(
                    answer["author"].as_str().unwrap_or("unknown").to_string(),
                    answer["by_agent"] == true,
                    answer["timestamp"].as_u64().unwrap_or(0),
                )
            } else {
                "not recorded".to_string()
            };
            return vec![
                ("Cell", irondocuments::sheet::a1(row, column)),
                ("Last changed by", author),
            ];
        }
        if let Some((id, place, _)) = self.selected_child() {
            let label = match place.kind {
                irondocuments::adf::oplog::ChildKind::ListItem => "Item last changed by",
                irondocuments::adf::oplog::ChildKind::TableCell => "Cell last changed by",
                irondocuments::adf::oplog::ChildKind::TableRow => "Row last changed by",
            };
            return session
                .attribution(id)
                .map(|(name, agent, at)| vec![(label, who(name, agent, at))])
                .unwrap_or_default();
        }
        let block = self.selected_block();
        block
            .and_then(|(id, _)| session.attribution(id))
            .map(|(name, agent, at)| vec![("Block last changed by", who(name, agent, at))])
            .unwrap_or_default()
    }

    pub(super) fn document_detail_rows(&self, session: &Session) -> Vec<(&'static str, String)> {
        let mut rows = Vec::new();
        if let Some((width, height)) = session.page_dimensions() {
            rows.push((
                "Page size",
                format!(
                    "{width:.1} × {height:.1} pt ({:.2} × {:.2} in)",
                    width / 72.0,
                    height / 72.0
                ),
            ));
        }
        let metadata = session.metadata();
        let lookup = self
            .page_view
            .file
            .as_ref()
            .filter(|lookup| session.source_path() == Some(lookup.path.as_path()));
        let file = lookup.and_then(|lookup| lookup.details.as_ref());
        for (label, value) in [
            ("Document author", metadata.author.as_ref()),
            (
                "Created",
                metadata
                    .creation_date
                    .as_ref()
                    .or_else(|| file.and_then(|file| file.created.as_ref())),
            ),
            (
                "Modified",
                metadata
                    .modification_date
                    .as_ref()
                    .or_else(|| file.and_then(|file| file.modified.as_ref())),
            ),
        ] {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                rows.push((label, value.clone()));
            }
        }
        match lookup.map(|lookup| lookup.details.as_ref()) {
            Some(Some(file)) => match &file.git {
                Some(change) => {
                    rows.push(("Last Git change", change.committed.clone()));
                    rows.push(("Git author", change.author.clone()));
                }
                None => rows.push(("Git history", "No history available".into())),
            },
            Some(None) => rows.push(("Git history", "Loading…".into())),
            None => {}
        }
        rows
    }

    pub(super) fn draw_page_marks(
        &self,
        list: &DisplayList,
        transform: canvas::Transform,
        viewport: Rect,
        pagination: (usize, usize),
        layout: Option<PageSize>,
        frame: &mut Frame<'_>,
    ) {
        if !self.page_view.margins && !self.page_view.numbers {
            return;
        }
        let page = transform.page_rect(list);
        let Some(visible) = page.intersection(&viewport) else {
            return;
        };
        frame.painter().push_clip(visible);
        if self.page_view.margins
            && let Some(layout) = layout
        {
            let top_left = transform.point(layout.margin_left, layout.height - layout.margin_top);
            let bottom_right =
                transform.point(layout.width - layout.margin_right, layout.margin_bottom);
            let bounds = Rect::new(
                top_left.x,
                top_left.y,
                bottom_right.x - top_left.x,
                bottom_right.y - top_left.y,
            );
            let mut guide = self.palette().accent;
            guide.a = 0.42;
            frame.painter().stroke_rect(bounds, guide, 1.0, 0.0);
        }
        if self.page_view.numbers {
            let (page_number, count) = pagination;
            let text = format!("Page {page_number} of {count}");
            let style = Style::new()
                .fg(Color::BLACK)
                .text_size(11.0)
                .resolved_text();
            let width = frame.painter().measure_text(&text, &style).width;
            let origin = Position::new(
                (page.right() - width - 10.0).max(page.x + 4.0),
                page.bottom() - 18.0,
            );
            frame.painter().text(origin, &text, &style);
        }
        frame.painter().pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn file_details_use_the_imported_path_and_its_git_author() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let output = Command::new("git")
                .current_dir(directory.path())
                .env("GIT_COMMITTER_DATE", "2026-08-17T09:10:11Z")
                .env("GIT_AUTHOR_DATE", "2026-08-16T05:00:00Z")
                .args(arguments)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        let path = directory.path().join("my notes.md");
        std::fs::write(&path, "A document").unwrap();
        git(&["add", "--", "my notes.md"]);
        git(&[
            "-c",
            "user.name=Test Committer",
            "-c",
            "user.email=committer@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Add notes",
            "--author=Test Author <author@example.invalid>",
        ]);
        let session = Session::open_file(&path).unwrap();
        let source = session.source_path().unwrap();
        assert_eq!(source.extension().unwrap(), "md");
        assert_eq!(session.save_path().unwrap().extension().unwrap(), "adf");
        let details = FileDetails::read(source);
        assert!(details.modified.is_some());
        let change = details.git.unwrap();
        assert_eq!(change.author, "Test Author");
        assert!(change.committed.starts_with("2026-08-17 09:10:11"));
    }
}
