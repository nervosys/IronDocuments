// SPDX-License-Identifier: AGPL-3.0-or-later
//! The native event loop submits work without blocking on the document engine.
use super::{App, RecoveryStore, Session, desktop_details::FileDetails, desktop_edit::Draft};
use std::time::{Duration, Instant};
use std::{io, path::PathBuf, sync::mpsc, thread};
use tokio::sync::mpsc as queue;

const QUEUE_CAPACITY: usize = 8;
const EDIT_QUEUE_CAPACITY: usize = 2;
type Job = Box<dyn FnOnce() -> Completion + Send>;

pub(super) struct Backend {
    jobs: Option<queue::Sender<Job>>,
    edit_jobs: Option<queue::Sender<Job>>,
    done: mpsc::Receiver<Completion>,
    worker: Option<thread::JoinHandle<()>>,
    runtime: tokio::runtime::Handle,
    outgoing: mpsc::Sender<Completion>,
    deferred_opens: std::collections::VecDeque<Vec<Opened>>,
}

enum Completion {
    Open(Vec<Opened>),
    Tab(Box<TabCompletion>),
    Preview(Box<PreviewCompletion>),
    FileDetails(PathBuf, FileDetails),
}

struct Opened {
    path: String,
    canonical: Option<PathBuf>,
    session: Result<Session, String>,
}

struct PreviewCompletion {
    origin: String,
    revision: Option<irondocuments::command::Revision>,
    name: String,
    pdf: Result<Session, String>,
}

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Read,
    Edit,
    LiveEdit,
    Recovery,
    Save { close_after: bool },
    Autosave,
}

struct TabCompletion {
    id: String,
    session: Session,
    activity: Activity,
    report: Result<String, String>,
    retry: Option<Draft>,
    checkpoint: Checkpoint,
}

enum Checkpoint {
    Unchanged,
    Written(serde_json::Value),
    Removed,
    Failed(String),
}

async fn run_jobs(mut incoming: queue::Receiver<Job>, outgoing: mpsc::Sender<Completion>) {
    while let Some(job) = incoming.recv().await {
        let outgoing = outgoing.clone();
        // Each lane preserves FIFO order. Synchronous document work in one
        // lane can run in parallel with work in the other lane.
        let _ = tokio::task::spawn_blocking(move || {
            let _ = outgoing.send(job());
        })
        .await;
    }
}

impl Backend {
    pub(super) fn start() -> io::Result<Self> {
        let (jobs, incoming) = queue::channel::<Job>(QUEUE_CAPACITY);
        let (edit_jobs, edits) = queue::channel::<Job>(EDIT_QUEUE_CAPACITY);
        let (outgoing, done) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let handle = runtime.handle().clone();
        let completed = outgoing.clone();
        let worker = thread::Builder::new()
            .name("irondocuments-backend".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let background = tokio::spawn(run_jobs(incoming, outgoing.clone()));
                    run_jobs(edits, outgoing).await;
                    let _ = background.await;
                });
            })?;
        Ok(Self {
            jobs: Some(jobs),
            edit_jobs: Some(edit_jobs),
            done,
            worker: Some(worker),
            runtime: handle,
            outgoing: completed,
            deferred_opens: Default::default(),
        })
    }

    pub(super) fn request_file_details(&self, path: PathBuf) {
        let outgoing = self.outgoing.clone();
        drop(self.runtime.spawn_blocking(move || {
            let details = FileDetails::read(&path);
            let _ = outgoing.send(Completion::FileDetails(path, details));
        }));
    }

    fn reserve(&self, activity: Activity) -> Result<queue::Permit<'_, Job>, &'static str> {
        let incoming = if matches!(activity, Activity::LiveEdit) {
            &self.edit_jobs
        } else {
            &self.jobs
        };
        incoming
            .as_ref()
            .expect("backend is running")
            .try_reserve()
            .map_err(|error| match error {
                queue::error::TrySendError::Full(_) => "The backend is busy. Try again shortly.",
                queue::error::TrySendError::Closed(_) => "The document backend has stopped.",
            })
    }

    fn stop(&mut self) {
        // Finish already accepted edits, saves and recovery writes on shutdown.
        self.jobs.take();
        self.edit_jobs.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let Some(mut backend) = self.backend.take() else {
            return;
        };
        backend.stop();
        self.inline_exit = None;
        // Apply the final worker result and any buffered keystrokes before
        // saving deferred recovery records during an orderly window close.
        while let Ok(completion) = backend.done.try_recv() {
            if matches!(completion, Completion::Tab(_)) {
                self.finish_background(completion);
            }
        }
        let inline_tab = self
            .inline_active()
            .then(|| self.tabs.active_index())
            .flatten();
        self.flush_inline();
        if let Some(store) = &self.recovery {
            for (index, tab) in self.tabs.iter().enumerate() {
                if (tab.recovery_due.is_some() || inline_tab == Some(index))
                    && let Some(session) = tab.session().filter(|session| session.is_dirty())
                {
                    let _ = store.checkpoint(tab.recovery_id(), session);
                }
            }
        }
    }
}

fn checkpoint(
    store: Option<&RecoveryStore>,
    id: &str,
    previous: Option<serde_json::Value>,
    session: &Session,
) -> Checkpoint {
    let Some(store) = store else {
        return Checkpoint::Unchanged;
    };
    if session.is_dirty() {
        let revision = serde_json::json!(irondocuments::command::revision(session.log()));
        if previous.as_ref() == Some(&revision) {
            return Checkpoint::Unchanged;
        }
        match store.checkpoint(id, session) {
            Ok(()) => Checkpoint::Written(revision),
            Err(error) => Checkpoint::Failed(error.to_string()),
        }
    } else if previous.is_some() {
        match store.remove(id) {
            Ok(()) => Checkpoint::Removed,
            Err(error) => Checkpoint::Failed(error.to_string()),
        }
    } else {
        Checkpoint::Unchanged
    }
}

impl App {
    pub(super) fn queue_open(&mut self, paths: &[String]) -> bool {
        if paths.is_empty() {
            return true;
        }
        let Some(backend) = &self.backend else {
            return false;
        };
        match backend.reserve(Activity::Read) {
            Ok(permit) => {
                let paths = paths.to_vec();
                permit.send(Box::new(move || {
                    Completion::Open(
                        paths
                            .into_iter()
                            .map(|path| {
                                let canonical = std::path::Path::new(&path).canonicalize().ok();
                                let session = Session::open_file(std::path::Path::new(&path))
                                    .inspect(|session| {
                                        session.page_count();
                                    })
                                    .map_err(|error| error.to_string());
                                Opened {
                                    path,
                                    canonical,
                                    session,
                                }
                            })
                            .collect(),
                    )
                }));
                self.status = "Opening files…".into();
            }
            Err(error) => self.status = error.into(),
        }
        true
    }

    /// The tab lends its session to the worker. The queue slot is reserved
    /// before ownership moves, so a full queue cannot strand a session.
    pub(super) fn submit_tab(
        &mut self,
        index: usize,
        activity: Activity,
        retry: Option<Draft>,
        work: impl FnOnce(&mut Session, Option<&Draft>) -> Result<String, String> + Send + 'static,
    ) -> bool {
        let Some(backend) = &self.backend else {
            return false;
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return false;
        };
        let permit = match backend.reserve(activity) {
            Ok(permit) => permit,
            Err(error) => {
                if let Some(draft) = retry {
                    self.draft = Some(draft);
                }
                if !matches!(activity, Activity::Autosave | Activity::Recovery) {
                    self.status = error.into();
                }
                return false;
            }
        };
        let Some(mut session) = tab.begin_background() else {
            if let Some(draft) = retry {
                self.draft = Some(draft);
            }
            self.status = "This tab is working. Try again shortly.".into();
            return false;
        };
        let id = tab.recovery_id.clone();
        let previous = tab.checkpoint_revision.clone();
        let store = self.recovery.clone();
        permit.send(Box::new(move || {
            let report = work(&mut session, retry.as_ref());
            let checkpoint =
                if report.is_ok() && !matches!(activity, Activity::Read | Activity::LiveEdit) {
                    checkpoint(store.as_ref(), &id, previous, &session)
                } else {
                    Checkpoint::Unchanged
                };
            let retry = if report.is_err() || matches!(activity, Activity::LiveEdit) {
                retry
            } else {
                None
            };
            Completion::Tab(Box::new(TabCompletion {
                id,
                session,
                activity,
                report,
                retry,
                checkpoint,
            }))
        }));
        if !matches!(
            activity,
            Activity::Autosave | Activity::LiveEdit | Activity::Recovery
        ) {
            self.status = "Working…".into();
        }
        true
    }

    pub(super) fn checkpoint_due_tabs(&mut self, now: Instant) {
        for index in 0..self.tabs.len() {
            let due = self.tabs.get(index).is_some_and(|tab| {
                !tab.is_busy() && tab.recovery_due.is_some_and(|due| now >= due)
            });
            if due && self.submit_tab(index, Activity::Recovery, None, |_, _| Ok(String::new())) {
                self.tabs
                    .get_mut(index)
                    .expect("tab still exists")
                    .recovery_due = None;
            }
        }
    }

    pub(super) fn queue_source_preview(&mut self) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let Some(session) = tab.session() else { return };
        let Some(format) = session.typesetting_source() else {
            self.status = "Open a Typst or LaTeX source document first.".into();
            return;
        };
        let Some(backend) = &self.backend else {
            self.status = "The preview needs the desktop background worker.".into();
            return;
        };
        let permit = match backend.reserve(Activity::Read) {
            Ok(permit) => permit,
            Err(error) => {
                self.status = error.into();
                return;
            }
        };
        let text = match session.export(format.id()) {
            Ok(text) => text,
            Err(error) => {
                self.status = error.to_string();
                return;
            }
        };
        let origin = tab.recovery_id.clone();
        let revision = irondocuments::command::revision(session.log());
        let description = if format == irondocuments::detect::Format::Latex {
            "translated PDF preview"
        } else {
            "PDF preview"
        };
        let name = format!("{} · {description}", tab.title());
        permit.send(Box::new(move || {
            Completion::Preview(Box::new(PreviewCompletion {
                origin,
                revision,
                name,
                pdf: irondoc_reader::desktop_source::compile(&text, format),
            }))
        }));
        self.status = "Compiling PDF preview…".into();
    }

    pub(super) fn poll_backend(&mut self) {
        while self.draft.is_none()
            && let Some(files) = self
                .backend
                .as_mut()
                .and_then(|backend| backend.deferred_opens.pop_front())
        {
            self.finish_background(Completion::Open(files));
        }
        while let Some(completion) = self
            .backend
            .as_ref()
            .and_then(|backend| backend.done.try_recv().ok())
        {
            match completion {
                Completion::Open(opened) if self.draft.is_some() => {
                    if let Some(backend) = &mut self.backend {
                        backend.deferred_opens.push_back(opened);
                    }
                }
                completion => self.finish_background(completion),
            }
        }
    }

    fn finish_background(&mut self, completion: Completion) {
        match completion {
            Completion::FileDetails(path, details) => self.finish_file_details(path, details),
            Completion::Open(opened) => {
                let first_new = self.tabs.len();
                for file in opened {
                    if !self.activate_open_file(file.canonical.as_deref(), &file.path) {
                        self.finish_open(&file.path, file.session);
                    }
                }
                if self.tabs.len() > first_new && self.tabs.activate(first_new) {
                    self.sync_active_tab();
                }
            }
            Completion::Preview(preview) => {
                let PreviewCompletion {
                    origin,
                    revision,
                    name,
                    pdf,
                } = *preview;
                let Some(source_index) =
                    self.tabs.iter().position(|tab| tab.recovery_id() == origin)
                else {
                    return;
                };
                let Some(session) = self.tabs.get(source_index).and_then(crate::Tab::session)
                else {
                    self.status =
                        "Source is being edited. Preview again when the edit finishes.".into();
                    return;
                };
                if !irondocuments::command::revision_matches(session.log(), revision) {
                    self.status =
                        "Source changed during compilation. Preview again to use the latest text."
                            .into();
                    return;
                }
                self.status = match pdf {
                    Ok(pdf) => {
                        let before = self.tabs.active_index();
                        let mut tab = crate::Tab::new(pdf, RecoveryStore::new_id());
                        tab.preview_title = Some(name.clone());
                        self.tabs.push(tab);
                        if let Some(index) = before
                            && (index != source_index
                                || self.draft.is_some()
                                || self.confirm_close.is_some())
                        {
                            self.tabs.activate(index);
                        } else {
                            self.sync_active_tab();
                        }
                        format!("Opened {name}.")
                    }
                    Err(error) => error,
                };
            }
            Completion::Tab(result) => {
                let TabCompletion {
                    id,
                    session,
                    activity,
                    report,
                    retry,
                    checkpoint,
                } = *result;
                let Some(index) = self.tabs.iter().position(|tab| tab.recovery_id() == id) else {
                    return;
                };
                let active = self.tabs.active_index() == Some(index);
                let tab = self.tabs.get_mut(index).expect("tab index was just found");
                tab.finish_background(session);
                let saved = report.is_ok();
                let mut status = report.unwrap_or_else(|error| error);
                match activity {
                    Activity::Save { .. } | Activity::Autosave if saved => {
                        tab.autosave.saved();
                        if active {
                            self.page_view.clear_file_details();
                        }
                    }
                    Activity::Autosave => {
                        let wait = tab.autosave.failed(std::time::Instant::now());
                        status.push_str(&format!(" Retrying in {} s.", wait.as_secs()));
                    }
                    _ => {}
                }
                match checkpoint {
                    Checkpoint::Unchanged => {}
                    Checkpoint::Written(revision) => {
                        tab.checkpoint_revision = Some(revision);
                        tab.recovery_due = None;
                    }
                    Checkpoint::Removed => {
                        tab.checkpoint_revision = None;
                        tab.recovery_due = None;
                        tab.recovery_id = RecoveryStore::new_id();
                    }
                    Checkpoint::Failed(error) => {
                        if matches!(activity, Activity::Recovery) {
                            tab.recovery_due = Some(Instant::now() + Duration::from_secs(5));
                            self.status = format!("Recovery unavailable: {error}");
                            self.window_chrome.borrow_mut().take();
                            return;
                        }
                        status.push_str(&format!(" — Recovery unavailable: {error}"))
                    }
                }
                if matches!(activity, Activity::Recovery) {
                    return;
                }
                if matches!(activity, Activity::LiveEdit) {
                    if saved && self.recovery.is_some() {
                        tab.recovery_due = Some(Instant::now() + Duration::from_millis(650));
                    }
                    if !saved {
                        self.status = status;
                        self.window_chrome.borrow_mut().take();
                    }
                    if let Some(submitted) = retry {
                        self.inline_completed(index, &submitted, saved);
                    }
                    return;
                }
                if let Some(draft) = retry {
                    if active && self.draft.is_none() {
                        self.draft = Some(draft);
                    } else {
                        self.failed_drafts.insert(tab.recovery_id.clone(), draft);
                    }
                }
                if saved && matches!(activity, Activity::Save { close_after: true }) {
                    self.close_clean(index);
                }
                self.status = status;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Msg;
    use dewey::prelude::Model;
    use irondoc_reader::dialogs::Scripted;
    use irondocuments::sheet::Value;
    use std::time::Duration;

    fn app() -> App {
        let mut app = App::with_dialogs(Box::new(Scripted::default()));
        app.backend = Some(Backend::start().unwrap());
        app.update(Msg::New("spreadsheet"));
        app
    }

    fn finish(app: &mut App) {
        let completion = app
            .backend
            .as_ref()
            .unwrap()
            .done
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        app.finish_background(completion);
    }

    #[test]
    fn the_window_can_switch_tabs_during_work_and_the_result_returns_to_its_own_tab() {
        let mut app = app();
        let (started, in_progress) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        assert!(app.submit_tab(0, Activity::Read, None, move |_, _| {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok("Workbook ready.".into())
        }));
        in_progress.recv_timeout(Duration::from_secs(10)).unwrap();
        app.update(Msg::New("document"));
        assert_eq!(app.tabs.active_index(), Some(1));
        assert!(app.tabs.get(0).unwrap().is_busy());
        app.update(Msg::CloseTabAt(0));
        assert_eq!(app.tabs.len(), 2);
        release.send(()).unwrap();
        finish(&mut app);
        assert_eq!(app.tabs.active_index(), Some(1));
        assert!(
            app.tabs
                .get(0)
                .unwrap()
                .session()
                .unwrap()
                .workbook()
                .is_some()
        );
    }

    #[test]
    fn live_typing_commits_while_another_tabs_background_job_is_blocked() {
        let mut app = app();
        let (started, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        assert!(app.submit_tab(0, Activity::Read, None, move |_, _| {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(String::new())
        }));
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        app.open_session(
            Session::open_with_hint(b"A paragraph.".to_vec(), Some("page.md")).unwrap(),
        );
        app.update(Msg::EditPageText);
        app.update(Msg::DraftText(" Edited.".into()));
        finish(&mut app);
        assert!(app.tabs.get(0).unwrap().is_busy());
        assert_eq!(
            app.session().unwrap().export("markdown").unwrap().trim(),
            "A paragraph. Edited."
        );
        release.send(()).unwrap();
        finish(&mut app);
    }

    #[test]
    fn live_typing_buffers_keys_and_commits_them_before_save() {
        let mut app = app();
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("page.md");
        std::fs::write(&source, "A paragraph.").unwrap();
        // An imported file's first Save asks where.
        app.dialogs = Box::new(irondoc_reader::dialogs::Scripted::answering_save(
            source.with_extension("adf"),
        ));
        app.open_path(source.to_str().unwrap());

        app.update(Msg::EditPageText);
        app.update(Msg::DraftText(" First.".into()));
        assert!(app.tabs.active().unwrap().is_busy());
        app.update(Msg::DraftText(" Second.".into()));
        app.update(Msg::FinishInline(Some(Box::new(Msg::Save))));
        while app.tabs.active().is_some_and(|tab| tab.is_busy()) {
            finish(&mut app);
        }
        assert!(!app.inline_active());

        let reopened = Session::open_file(&source.with_extension("adf")).unwrap();
        assert_eq!(
            reopened.export("markdown").unwrap().trim(),
            "A paragraph. First. Second."
        );
    }

    #[test]
    fn idle_recovery_saves_the_latest_accepted_typing() {
        let mut app = app();
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("page.md");
        std::fs::write(&source, "A paragraph.").unwrap();
        let store = RecoveryStore::new(folder.path().join("recovery"));
        app.recovery = Some(store.clone());
        app.open_path(source.to_str().unwrap());
        let index = app.tabs.active_index().unwrap();
        let id = app.tabs.get(index).unwrap().recovery_id.clone();

        app.update(Msg::EditPageText);
        for text in [" First.", " Second."] {
            app.update(Msg::DraftText(text.into()));
            finish(&mut app);
            assert!(store.list().unwrap().is_empty());
        }
        let due = app.tabs.get(index).unwrap().recovery_due.unwrap();
        app.checkpoint_due_tabs(due);
        finish(&mut app);

        let restored = store.restore(&id).unwrap();
        assert_eq!(
            restored.export("markdown").unwrap().trim(),
            "A paragraph. First. Second."
        );
    }

    #[test]
    fn closing_the_window_keeps_typing_that_is_still_buffered() {
        let mut app = app();
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("page.md");
        std::fs::write(&source, "A paragraph.").unwrap();
        let store = RecoveryStore::new(folder.path().join("recovery"));
        app.recovery = Some(store.clone());
        app.open_path(source.to_str().unwrap());
        let id = app.tabs.active().unwrap().recovery_id.clone();
        app.update(Msg::EditPageText);
        app.update(Msg::DraftText(" First.".into()));
        app.update(Msg::DraftText(" Buffered.".into()));
        drop(app);

        let restored = store.restore(&id).unwrap();
        assert_eq!(
            restored.export("markdown").unwrap().trim(),
            "A paragraph. First. Buffered."
        );
    }

    #[test]
    fn the_replace_button_opens_a_dialog_and_replace_all_is_one_undo_step() {
        let mut app = app();
        app.open_session(
            Session::open_with_hint(b"red fish\n\nblue fish\n".to_vec(), Some("fish.md")).unwrap(),
        );
        app.update(Msg::Ribbon("doc_replace"));
        app.update(Msg::DraftText("fish\ncrab".into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        assert!(
            app.status.starts_with("Replaced 2 match(es) in 2 block(s)"),
            "{}",
            app.status
        );
        let text = app.session().unwrap().export("markdown").unwrap();
        assert!(
            text.contains("red crab") && text.contains("blue crab"),
            "{text}"
        );
        app.update(Msg::Undo);
        finish(&mut app);
        let text = app.session().unwrap().export("markdown").unwrap();
        assert!(
            text.contains("red fish") && text.contains("blue fish"),
            "{text}"
        );
    }

    #[test]
    fn replace_one_takes_the_first_match_from_the_selected_block() {
        let mut app = app();
        app.open_session(
            Session::open_with_hint(
                b"red fish

blue fish

old fish
"
                .to_vec(),
                Some("fish.md"),
            )
            .unwrap(),
        );
        app.update(Msg::SelectBlock(1));
        app.update(Msg::Ribbon("doc_replace"));
        app.update(Msg::DraftText(
            "fish
crab"
                .into(),
        ));
        app.update(Msg::ReplaceOne);
        finish(&mut app);
        assert!(
            app.status.starts_with("Replaced 1 match(es)"),
            "{}",
            app.status
        );
        let text = app.session().unwrap().export("markdown").unwrap();
        assert!(
            text.contains("red fish") && text.contains("blue crab") && text.contains("old fish"),
            "{text}"
        );
    }

    #[test]
    fn the_text_inserts_add_blocks_that_survive_save_and_reopen() {
        let mut app = app();
        app.open_session(
            Session::open_with_hint(
                b"One
"
                .to_vec(),
                Some("a.md"),
            )
            .unwrap(),
        );
        for id in [
            "doc_insert_paragraph",
            "doc_insert_heading_1",
            "doc_insert_heading_2",
            "doc_insert_heading_3",
            "doc_insert_list",
        ] {
            app.update(Msg::Ribbon(id));
            assert!(app.status.ends_with("inserted."), "{id}: {}", app.status);
        }
        let folder = tempfile::tempdir().unwrap();
        let saved = folder.path().join("a.adf");
        app.session_mut().unwrap().save_file(Some(&saved)).unwrap();
        let text = Session::open_file(&saved)
            .unwrap()
            .export("markdown")
            .unwrap();
        for part in [
            "New paragraph",
            "# Heading",
            "## Heading",
            "### Heading",
            "- List item",
        ] {
            assert!(text.contains(part), "{part} missing from {text}");
        }
    }

    #[test]
    fn word_export_refuses_what_it_cannot_write_and_names_it() {
        let mut app = app();
        app.open_session(
            Session::open_with_hint(
                b"One
"
                .to_vec(),
                Some("a.md"),
            )
            .unwrap(),
        );
        app.update(Msg::Ribbon("doc_divider"));
        let folder = tempfile::tempdir().unwrap();
        let out = folder.path().join("a.docx");
        app.dialogs = Box::new(irondoc_reader::dialogs::Scripted::answering_save(&out));
        app.update(Msg::Export("docx".into()));
        finish(&mut app);
        assert!(
            app.status.starts_with("Could not export:"),
            "{}",
            app.status
        );
        assert!(
            app.status.to_lowercase().contains("divider"),
            "{}",
            app.status
        );
        assert!(!out.exists());
        for (to, name) in [("html", "a.html"), ("text", "a.txt")] {
            let out = folder.path().join(name);
            app.dialogs = Box::new(irondoc_reader::dialogs::Scripted::answering_save(&out));
            app.update(Msg::Export(to.into()));
            finish(&mut app);
            assert!(
                std::fs::read_to_string(&out).unwrap().contains("One"),
                "{to}: {}",
                app.status
            );
        }
    }

    #[test]
    fn insert_buttons_add_real_blocks_after_the_selection_and_undo_one_at_a_time() {
        use irondocuments::doc::Block;
        let mut app = app();
        app.open_session(
            Session::open_with_hint(
                b"One

Two
"
                .to_vec(),
                Some("a.md"),
            )
            .unwrap(),
        );
        let kinds = |app: &App| -> Vec<&'static str> {
            app.session()
                .unwrap()
                .blocks()
                .into_iter()
                .map(|(_, block)| match block {
                    Block::Paragraph { .. } => "p",
                    Block::Divider => "divider",
                    Block::Quote { .. } => "quote",
                    Block::Code { .. } => "code",
                    Block::PageBreak => "break",
                    Block::Frame(_) => "frame",
                    _ => "other",
                })
                .collect()
        };
        for id in [
            "doc_divider",
            "doc_insert_quote",
            "doc_insert_code",
            "doc_page_break",
        ] {
            app.update(Msg::Ribbon(id));
            assert!(app.status.ends_with("inserted."), "{id}: {}", app.status);
        }
        let all = kinds(&app);
        assert_eq!(all.len(), 6, "{all:?}");
        for kind in ["divider", "quote", "code", "break"] {
            assert!(all.contains(&kind), "{kind} missing from {all:?}");
        }
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(kinds(&app).len(), 5);
    }

    #[test]
    fn number_format_covers_the_selection_and_rename_sheet_is_one_undo_step() {
        let mut app = app();
        app.update(Msg::WorkbookCommands);
        app.update(Msg::DraftText(r#"[
            {"command":"set_cell","sheet":0,"cell":{"row":0,"column":0,"value":{"type":"number","value":0.5}}},
            {"command":"set_cell","sheet":0,"cell":{"row":1,"column":0,"value":{"type":"number","value":0.25}}}
        ]"#.into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        app.update(Msg::ExtendCell(1, 0));
        app.update(Msg::Ribbon("cell_num_percent"));
        finish(&mut app);
        let format = |app: &App, row: u32| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .cell(row, 0)
                .and_then(|c| serde_json::to_value(c).ok())
                .map(|c| c["number_format"].clone())
        };
        assert_eq!(
            format(&app, 0),
            Some(serde_json::json!("0%")),
            "{}",
            app.status
        );
        assert_eq!(format(&app, 1), Some(serde_json::json!("0%")));
        app.update(Msg::Undo);
        finish(&mut app);
        assert_ne!(format(&app, 0), Some(serde_json::json!("0%")));

        app.update(Msg::Ribbon("cell_rename_sheet"));
        app.update(Msg::DraftText("Budget".into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        let name = |app: &App| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .name
                .clone()
        };
        assert_eq!(name(&app), "Budget", "{}", app.status);
        app.update(Msg::Undo);
        finish(&mut app);
        assert_ne!(name(&app), "Budget");
    }

    #[test]
    fn a_style_button_styles_the_whole_selection_in_one_undo_step() {
        let mut app = app();
        app.update(Msg::ExtendCell(1, 1));
        app.update(Msg::Ribbon("cell_bold"));
        finish(&mut app);
        let bold = |app: &App, row: u32, column: u32| {
            let session = app.session().unwrap();
            let book = session.workbook().unwrap();
            serde_json::to_value(book.effective_style(0, row, column)).unwrap()["font"]["bold"]
                == true
        };
        for (row, column) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            assert!(bold(&app, row, column), "{row},{column}: {}", app.status);
        }
        assert!(!bold(&app, 2, 2));
        app.update(Msg::Undo);
        finish(&mut app);
        assert!(!bold(&app, 0, 0) && !bold(&app, 1, 1));
    }

    #[test]
    fn shift_arrows_select_a_range_and_merge_is_one_undo_step() {
        let mut app = app();
        let merges = |app: &App| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .merges
                .len()
        };
        // A single cell is not a merge.
        app.update(Msg::Ribbon("cell_merge"));
        assert!(
            app.status.starts_with("Select two or more"),
            "{}",
            app.status
        );
        app.update(Msg::ExtendCell(0, 2));
        app.update(Msg::ExtendCell(1, 0));
        let (_, range) = app.selection_range().unwrap();
        assert_eq!(
            (
                range.first_row,
                range.first_column,
                range.last_row,
                range.last_column
            ),
            (0, 0, 1, 2)
        );
        app.update(Msg::Ribbon("cell_merge"));
        finish(&mut app);
        assert_eq!(merges(&app), 1, "{}", app.status);
        app.update(Msg::Ribbon("cell_unmerge"));
        finish(&mut app);
        assert_eq!(merges(&app), 0, "{}", app.status);
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(merges(&app), 1);
        // Picking a single cell drops the range.
        app.update(Msg::SelectCell(4, 4));
        assert_eq!(app.tabs.active().unwrap().extent, None);
    }

    #[test]
    fn row_column_and_sheet_buttons_are_one_undo_step_each() {
        let mut app = app();
        app.update(Msg::WorkbookCommands);
        app.update(Msg::DraftText(r#"[
            {"command":"set_cell","sheet":0,"cell":{"row":0,"column":0,"value":{"type":"number","value":5}}}
        ]"#.into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        let a1 = |app: &App| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .cell(0, 0)
                .map(|c| c.value.clone())
        };
        let b1 = |app: &App| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .cell(0, 1)
                .map(|c| c.value.clone())
        };
        let sheets = |app: &App| app.session().unwrap().workbook().unwrap().sheets.len();

        // Inserting a column at the active cell (A1) pushes its value to B1.
        app.update(Msg::Ribbon("cell_insert_column"));
        finish(&mut app);
        assert!(
            a1(&app).is_none() && b1(&app) == Some(Value::Number(5.0)),
            "{}",
            app.status
        );
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(a1(&app), Some(Value::Number(5.0)));

        // Deleting the row removes the value; one undo gives it back.
        app.update(Msg::Ribbon("cell_delete_row"));
        finish(&mut app);
        assert!(a1(&app).is_none(), "{}", app.status);
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(a1(&app), Some(Value::Number(5.0)));

        // Sheets: add, then delete, each one undo step.
        let before = sheets(&app);
        app.update(Msg::Ribbon("cell_add_sheet"));
        finish(&mut app);
        assert_eq!(sheets(&app), before + 1, "{}", app.status);
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(sheets(&app), before);
    }

    #[test]
    fn enter_and_tab_apply_the_typed_cell_and_move_and_undo_restores() {
        use dewey::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        let mut app = app();
        let press = |app: &mut App, code, modifiers| {
            let event = Event::Key(KeyEvent {
                code,
                modifiers,
                kind: KeyEventKind::Press,
            });
            if let Some(msg) = app.handle_event(event) {
                app.update(msg);
                finish(app);
            }
        };
        let none = KeyModifiers::empty();
        let cell = |app: &App| app.active_cell().map(|(_, row, column)| (row, column));
        let value = |app: &App, row, column| {
            app.session().unwrap().workbook().unwrap().sheets[0]
                .cell(row, column)
                .map(|c| c.value.clone())
        };
        for (text, key) in [("2", KeyCode::Tab), ("=A1*3", KeyCode::Enter)] {
            app.update(Msg::EditCell(Some(String::new())));
            app.update(Msg::DraftText(text.into()));
            press(&mut app, key, none);
            assert!(app.draft.is_none(), "{}", app.status);
        }
        assert_eq!(value(&app, 0, 0), Some(Value::Number(2.0)));
        assert_eq!(
            value(&app, 0, 1),
            Some(Value::Number(6.0)),
            "the formula was recalculated"
        );
        assert_eq!(cell(&app), Some((1, 1)));

        app.update(Msg::EditCell(None));
        app.update(Msg::DraftText("7".into()));
        press(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(cell(&app), Some((0, 1)));
        app.update(Msg::EditCell(None));
        press(&mut app, KeyCode::Tab, KeyModifiers::SHIFT);
        assert_eq!(cell(&app), Some((0, 0)));

        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(value(&app, 1, 1), None, "{}", app.status);
        app.update(Msg::Undo);
        finish(&mut app);
        assert_eq!(value(&app, 0, 1), None);
        assert_eq!(value(&app, 0, 0), Some(Value::Number(2.0)));
    }

    #[test]
    fn the_sheet_layout_buttons_resize_move_hide_and_unhide_and_undo() {
        let mut app = app();
        let book = |app: &App| app.session().unwrap().workbook().unwrap().clone();
        let act = |app: &mut App, id: &'static str, typed: Option<&str>| {
            app.update(Msg::Ribbon(id));
            if let Some(typed) = typed {
                // Ctrl+A, so that the typed text replaces what the field holds.
                app.update(Msg::DraftKey(dewey::event::KeyCode::Char('a')));
                app.update(Msg::DraftText(typed.into()));
                app.update(Msg::CommitDraft);
            }
            // A button that only says why starts no work to wait for.
            if app.is_busy() {
                finish(app);
            }
        };
        app.update(Msg::ExtendCell(1, 0));
        act(&mut app, "cell_row_height", Some("30"));
        assert_eq!(
            book(&app).sheets[0].row_heights,
            [30.0, 30.0],
            "{}",
            app.status
        );
        act(&mut app, "cell_col_width", Some("24"));
        assert_eq!(book(&app).sheets[0].column_widths, [24.0], "{}", app.status);
        act(&mut app, "cell_col_width", Some("wide"));
        assert!(app.status.starts_with("Type a number"), "{}", app.status);
        app.update(Msg::CancelDraft);

        act(&mut app, "cell_hide_sheet", None);
        assert!(
            app.status.contains("at least one visible"),
            "the only sheet stays: {}",
            app.status
        );
        act(&mut app, "cell_unhide_sheet", None);
        assert_eq!(app.status, "No sheet is hidden.");

        act(&mut app, "cell_add_sheet", None);
        let first = book(&app).sheets[0].name.clone();
        act(&mut app, "cell_sheet_left", None);
        assert_eq!(app.status, "This is already the first sheet.");
        act(&mut app, "cell_sheet_right", None);
        assert_eq!(book(&app).sheets[1].name, first, "{}", app.status);
        assert_eq!(
            app.active_cell().map(|(sheet, _, _)| sheet),
            Some(1),
            "the view stays on the sheet moved"
        );
        act(&mut app, "cell_hide_sheet", None);
        assert!(book(&app).sheets[1].hidden, "{}", app.status);
        assert_eq!(app.active_cell().map(|(sheet, _, _)| sheet), Some(0));
        app.update(Msg::Ribbon("cell_unhide_sheet"));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        assert!(!book(&app).sheets[1].hidden, "{}", app.status);

        // Unhide, hide, move, add, width, height: each is one undo step.
        for _ in 0..6 {
            app.update(Msg::Undo);
            finish(&mut app);
        }
        let undone = book(&app);
        assert_eq!(undone.sheets.len(), 1, "{}", app.status);
        assert!(
            undone.sheets[0].row_heights.is_empty() && undone.sheets[0].column_widths.is_empty()
        );
    }

    #[test]
    fn calculator_reads_formulas_without_editing_and_workbook_code_undoes_as_one_change() {
        let mut app = app();
        app.update(Msg::WorkbookCommands);
        app.update(Msg::DraftText(r#"[
            {"command":"set_cell","sheet":0,"cell":{"row":0,"column":0,"value":{"type":"number","value":5}}},
            {"command":"set_cell","sheet":0,"cell":{"row":0,"column":1,"value":{"type":"empty"},"formula":"A1*3"}}
        ]"#.into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        let session = app.session().unwrap();
        assert_eq!(
            session.workbook().unwrap().sheets[0]
                .cell(0, 1)
                .unwrap()
                .value,
            Value::Number(15.0)
        );
        let revision = irondocuments::command::revision(session.log());
        app.update(Msg::FormulaCalculator);
        app.update(Msg::DraftText("=SUM(A1:B1)+1".into()));
        app.update(Msg::CommitDraft);
        finish(&mut app);
        assert_eq!(app.status, "Result: 21");
        assert_eq!(
            irondocuments::command::revision(app.session().unwrap().log()),
            revision
        );
        app.update(Msg::Undo);
        finish(&mut app);
        let sheet = &app.session().unwrap().workbook().unwrap().sheets[0];
        assert!(sheet.cell(0, 0).is_none());
        assert!(sheet.cell(0, 1).is_none());
    }
}
