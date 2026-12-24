//! Bridges `chooser::Portal` requests (`chooser::Ask`) to the desktop service
//! with serializable `Dialog` payloads, withdrawal detection on portal
//! `Request.Close`, and validated answers via `chooser::Answer`.

use crate::chooser::{self, Answer, Ask, Done, Filter, Mode, Reply};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type WaitFuture = Pin<Box<dyn Future<Output = ()>>>;

/// Upper bound on concurrent unanswered portal dialogs.
const MAX_PENDING: usize = 32;

/// Serializable file-chooser dialog delivered from the XDG portal to the
/// desktop service and UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Dialog {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) accept: String,
    pub(crate) save: bool,
    pub(crate) multiple: bool,
    pub(crate) directory: bool,
    pub(crate) name: String,
    pub(crate) filters: Vec<String>,
    pub(crate) filter: u64,
}

struct Pending {
    mode: Mode,
    filters: Vec<Filter>,
    reply: Reply,
}

struct State {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    in_flight: Vec<Done>,
}

impl State {
    fn new() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            in_flight: Vec::new(),
        }
    }

    fn record_in_flight(&mut self, done: Done) {
        self.in_flight.retain(|item| !item.is_done());
        self.in_flight.push(done);
    }
}

/// Active listener over `chooser::asked()` that tracks pending portal dialogs,
/// reports portal withdrawals, and answers dialogs by `id`.
///
/// Dropping `Dialogs` cancels every unanswered dialog and joins its listener
/// thread.
pub(crate) struct Dialogs {
    state: Arc<Mutex<State>>,
    stop: Option<async_channel::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Starts listening for real XDG `chooser::Ask` requests from `chooser::Portal`.
///
/// - `notify` runs when a new dialog arrives from the portal.
/// - `closed` runs with the dialog's `id` if the asking app withdraws the
///   dialog (`Request.Close`) before it is answered or cancelled locally.
pub(crate) fn dialogs(
    notify: impl Fn(Dialog) + Send + 'static,
    closed: impl Fn(u64) + Send + 'static,
) -> Dialogs {
    Dialogs::from_receiver(chooser::asked(), notify, closed)
}

impl Dialogs {
    fn from_receiver(
        asks: async_channel::Receiver<Ask>,
        notify: impl Fn(Dialog) + Send + 'static,
        closed: impl Fn(u64) + Send + 'static,
    ) -> Self {
        let state = Arc::new(Mutex::new(State::new()));
        let (stop_tx, stop_rx) = async_channel::bounded(1);
        let shared = Arc::clone(&state);
        let notify: Box<dyn Fn(Dialog) + Send> = Box::new(notify);
        let closed: Box<dyn Fn(u64) + Send> = Box::new(closed);
        let thread = thread::Builder::new()
            .name("portal-dialogs".into())
            .spawn(move || run_loop(asks, stop_rx, shared, notify, closed))
            .expect("spawn portal-dialogs thread");
        Self {
            state,
            stop: Some(stop_tx),
            thread: Some(thread),
        }
    }

    /// Answers dialog `id` with `paths` and active `filter` index through
    /// `chooser::Answer::Chose`, validating against the dialog's mode and
    /// active filter. On validation error the dialog remains pending so the
    /// user can adjust their selection or cancel.
    ///
    /// For `SaveFiles` dialogs (`save && directory`), pass `[folder]` and this
    /// expands each requested filename inside `folder`.
    pub(crate) fn answer(&self, id: u64, paths: Vec<PathBuf>, filter: u64) -> Result<(), String> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = guard
            .pending
            .get(&id)
            .ok_or_else(|| "This dialog has already closed.".to_string())?;
        let answer = validate_answer(&pending.mode, &pending.filters, paths, filter)?;
        let pending = guard.pending.remove(&id).expect("checked above");
        let done = pending.reply.done();
        pending.reply.give(answer);
        guard.record_in_flight(done);
        Ok(())
    }

    /// Cancels dialog `id` with `chooser::Answer::Cancelled`.
    /// Returns `true` if the dialog was still pending, `false` if already closed.
    pub(crate) fn cancel(&self, id: u64) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(pending) = guard.pending.remove(&id) else {
            return false;
        };
        let done = pending.reply.done();
        pending.reply.give(Answer::Cancelled);
        guard.record_in_flight(done);
        true
    }

    /// Whether dialog `id` is still awaiting an answer.
    pub(crate) fn is_pending(&self, id: u64) -> bool {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.pending.contains_key(&id)
    }

    /// Whether `name` matches dialog `id`'s `filter` (returns `true` when the
    /// dialog has no filters or the filter index has no glob rules).
    pub(crate) fn filter(&self, id: u64, filter: u64) -> Option<Filter> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .pending
            .get(&id)?
            .filters
            .get(usize::try_from(filter).ok()?)
            .cloned()
    }

    /// Whether dialog `id` chooses folders (Open folder or SaveFiles).
    pub(crate) fn is_folders(&self, id: u64) -> bool {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.pending.get(&id).is_some_and(|pending| {
            matches!(
                pending.mode,
                Mode::Open { folders: true, .. } | Mode::SaveFiles { .. }
            )
        })
    }

    /// Expanded destination paths for a `SaveFiles` dialog in `folder`, or
    /// `None` for other modes.
    pub(crate) fn save_files_targets(
        &self,
        id: u64,
        folder: &std::path::Path,
    ) -> Option<Vec<PathBuf>> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match &guard.pending.get(&id)?.mode {
            Mode::SaveFiles { names } => Some(names.iter().map(|n| folder.join(n)).collect()),
            _ => None,
        }
    }

    pub(crate) fn wait_sent(&self, timeout: Duration) -> bool {
        let dones: Vec<Done> = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.in_flight.retain(|done| !done.is_done());
            std::mem::take(&mut guard.in_flight)
        };
        if dones.is_empty() {
            return true;
        }
        let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut futs: Vec<WaitFuture> = dones
            .into_iter()
            .map(|done| Box::pin(done.wait()) as WaitFuture)
            .collect();
        let deadline = Instant::now() + timeout;
        loop {
            let mut ix = 0;
            while ix < futs.len() {
                if futs[ix].as_mut().poll(&mut cx).is_ready() {
                    drop(futs.swap_remove(ix));
                } else {
                    ix += 1;
                }
            }
            if futs.is_empty() {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            thread::park_timeout(remaining);
        }
    }
}

impl Drop for Dialogs {
    fn drop(&mut self) {
        // Close stop first so the listener thread won't emit withdrawal
        // callbacks while pending replies cancel on drop.
        self.stop.take();
        {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.pending.clear();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn run_loop(
    asks: async_channel::Receiver<Ask>,
    stop: async_channel::Receiver<()>,
    state: Arc<Mutex<State>>,
    notify: Box<dyn Fn(Dialog) + Send>,
    closed: Box<dyn Fn(u64) + Send>,
) {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);

    let mut stop_fut = Box::pin(stop.recv());
    let mut asks_fut = Some(Box::pin(asks.recv()));
    let mut watches: Vec<(u64, WaitFuture)> = Vec::new();

    loop {
        if stop.is_closed() || stop_fut.as_mut().poll(&mut cx).is_ready() {
            break;
        }

        let mut progressed = false;

        while let Some(fut) = asks_fut.as_mut() {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(Ok(ask)) => {
                    progressed = true;
                    asks_fut = Some(Box::pin(asks.recv()));
                    let accepted = {
                        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                        if guard.pending.len() >= MAX_PENDING {
                            Err(ask)
                        } else {
                            let id = guard.next_id;
                            guard.next_id += 1;
                            let dialog = dialog_from_ask(id, &ask);
                            let done = ask.reply.done();
                            guard.pending.insert(
                                id,
                                Pending {
                                    mode: ask.mode,
                                    filters: ask.filters,
                                    reply: ask.reply,
                                },
                            );
                            Ok((id, dialog, done))
                        }
                    };
                    match accepted {
                        Ok((id, dialog, done)) => {
                            watches.push((id, Box::pin(done.wait())));
                            if !stop.is_closed() {
                                notify(dialog);
                            }
                        }
                        Err(ask) => ask.reply.give(Answer::Ended),
                    }
                }
                Poll::Ready(Err(_)) => {
                    progressed = true;
                    asks_fut = None;
                }
                Poll::Pending => break,
            }
        }

        let mut finished = Vec::new();
        let mut ix = 0;
        while ix < watches.len() {
            if watches[ix].1.as_mut().poll(&mut cx).is_ready() {
                let (id, _) = watches.swap_remove(ix);
                progressed = true;
                finished.push(id);
            } else {
                ix += 1;
            }
        }
        if !finished.is_empty() {
            let mut withdrawn = Vec::new();
            {
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                for id in finished {
                    if guard.pending.remove(&id).is_some() {
                        withdrawn.push(id);
                    }
                }
            }
            if !stop.is_closed() {
                for id in withdrawn {
                    closed(id);
                }
            }
        }

        if asks_fut.is_none() && watches.is_empty() {
            break;
        }
        if !progressed {
            thread::park();
        }
    }
}

fn dialog_from_ask(id: u64, ask: &Ask) -> Dialog {
    let (save, multiple, directory, name, default_accept) = match &ask.mode {
        Mode::Open { multiple, folders } => (
            false,
            *multiple,
            *folders,
            String::new(),
            if *folders { "Choose" } else { "Open" },
        ),
        Mode::Save { name } => (true, false, false, name.clone(), "Save"),
        Mode::SaveFiles { .. } => (true, false, true, String::new(), "Save"),
    };
    let accept = ask
        .accept
        .as_deref()
        .filter(|label| !label.is_empty())
        .unwrap_or(default_accept)
        .to_owned();
    let folder = ask.folder.clone().filter(|path| path.is_absolute());
    let filters: Vec<String> = ask.filters.iter().map(|f| f.name.clone()).collect();
    let filter = if filters.is_empty() {
        0
    } else {
        ask.filter.min(filters.len() - 1) as u64
    };
    Dialog {
        id,
        title: ask.title.clone(),
        folder,
        accept,
        save,
        multiple,
        directory,
        name,
        filters,
        filter,
    }
}

fn validate_answer(
    mode: &Mode,
    filters: &[Filter],
    paths: Vec<PathBuf>,
    filter: u64,
) -> Result<Answer, String> {
    let filter = if filters.is_empty() {
        if filter != 0 {
            return Err("Invalid filter index.".into());
        }
        0
    } else {
        let ix = usize::try_from(filter).map_err(|_| "Invalid filter index.".to_string())?;
        if ix >= filters.len() {
            return Err("Invalid filter index.".into());
        }
        ix
    };

    if paths.is_empty() {
        return Err("No path selected.".into());
    }
    for path in &paths {
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return Err(format!("{}: path must be absolute.", path.display()));
        }
    }

    match mode {
        Mode::Open {
            multiple,
            folders: false,
        } => {
            if !multiple && paths.len() > 1 {
                return Err("This dialog accepts only one file.".into());
            }
            let active = filters.get(filter);
            for path in &paths {
                if !std::fs::metadata(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    .is_file()
                {
                    return Err(format!(
                        "{}: expected a file, not a folder.",
                        path.display()
                    ));
                }
                let Some(name) = usable_file_name(path) else {
                    return Err(format!("{}: invalid file name.", path.display()));
                };
                if let Some(active) = active
                    && !active.takes(&name)
                {
                    return Err(format!(
                        "{name}: does not match the selected filter ({}).",
                        active.name
                    ));
                }
            }
            Ok(Answer::Chose { paths, filter })
        }
        Mode::Open {
            multiple,
            folders: true,
        } => {
            if !multiple && paths.len() > 1 {
                return Err("This dialog accepts only one folder.".into());
            }
            for path in &paths {
                if !path.is_dir() {
                    return Err(format!("{}: expected a folder.", path.display()));
                }
            }
            Ok(Answer::Chose { paths, filter })
        }
        Mode::Save { .. } => {
            if paths.len() != 1 {
                return Err("Save dialogs accept a single file path.".into());
            }
            let path = &paths[0];
            if usable_file_name(path).is_none() {
                return Err("Enter a valid file name.".into());
            }
            if path.is_dir() {
                return Err(format!("{}: cannot save over a folder.", path.display()));
            }
            Ok(Answer::Chose { paths, filter })
        }
        Mode::SaveFiles { names } => {
            if names.is_empty() {
                return Err("No file names to save.".into());
            }
            if paths.len() != 1 {
                return Err("Choose a single folder to save files into.".into());
            }
            let folder = &paths[0];
            if !folder.is_dir() {
                return Err(format!("{}: expected a folder.", folder.display()));
            }
            let expanded = names.iter().map(|name| folder.join(name)).collect();
            Ok(Answer::Chose {
                paths: expanded,
                filter,
            })
        }
    }
}

fn usable_file_name(path: &std::path::Path) -> Option<String> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.ends_with(b"/") || bytes.ends_with(b"/.") || bytes.ends_with(b"/..") {
        return None;
    }
    match path.components().next_back() {
        Some(Component::Normal(name)) if !name.is_empty() => {
            Some(name.to_string_lossy().into_owned())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::mpsc;

    fn make_ask(
        title: &str,
        mode: Mode,
        accept: Option<&str>,
        filters: Vec<Filter>,
        filter: usize,
        folder: Option<PathBuf>,
    ) -> (
        Ask,
        async_channel::Receiver<Answer>,
        async_channel::Sender<()>,
    ) {
        let (reply, answered, alive) = Reply::new();
        let ask = Ask {
            title: title.into(),
            mode,
            accept: accept.map(str::to_owned),
            filters,
            filter,
            folder,
            parent: None,
            reply,
        };
        (ask, answered, alive)
    }

    #[test]
    fn delivers_dialogs_validates_answers_and_roundtrips_json() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("readme.md");
        let txt = dir.path().join("notes.txt");
        let sub = dir.path().join("sub");
        std::fs::write(&md, "# hi").unwrap();
        std::fs::write(&txt, "hi").unwrap();
        std::fs::create_dir(&sub).unwrap();

        let (ask_tx, ask_rx) = async_channel::bounded(4);
        let (opened_tx, opened_rx) = mpsc::channel();
        let (closed_tx, closed_rx) = mpsc::channel();
        let dialogs = Dialogs::from_receiver(
            ask_rx,
            move |d| {
                let _ = opened_tx.send(d);
            },
            move |id| {
                let _ = closed_tx.send(id);
            },
        );

        let filters = vec![
            Filter::new("Markdown", vec!["*.md".into()]),
            Filter::new("Text", vec!["*.txt".into()]),
        ];
        let (ask, answered, alive) = make_ask(
            "Open Doc",
            Mode::Open {
                multiple: false,
                folders: false,
            },
            None,
            filters,
            0,
            Some(dir.path().to_path_buf()),
        );
        ask_tx.send_blocking(ask).unwrap();

        let dialog = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(dialog.id, 1);
        assert_eq!(dialog.title, "Open Doc");
        assert_eq!(dialog.folder, Some(dir.path().to_path_buf()));
        assert_eq!(dialog.accept, "Open");
        assert!(!dialog.save);
        assert!(!dialog.multiple);
        assert!(!dialog.directory);
        assert_eq!(dialog.name, "");
        assert_eq!(dialog.filters, vec!["Markdown", "Text"]);
        assert_eq!(dialog.filter, 0);

        let json = serde_json::to_string(&dialog).unwrap();
        let decoded: Dialog = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, dialog);

        assert!(dialogs.is_pending(dialog.id));
        assert!(
            dialogs
                .filter(dialog.id, 0)
                .is_some_and(|f| f.takes("readme.md"))
        );
        assert!(
            !dialogs
                .filter(dialog.id, 0)
                .is_some_and(|f| f.takes("notes.txt"))
        );
        assert!(
            dialogs
                .filter(dialog.id, 1)
                .is_some_and(|f| f.takes("notes.txt"))
        );

        assert!(dialogs.answer(dialog.id, vec![], 0).is_err());
        assert!(
            dialogs
                .answer(dialog.id, vec![PathBuf::from("rel.md")], 0)
                .is_err()
        );
        assert!(dialogs.answer(dialog.id, vec![sub.clone()], 0).is_err());
        assert!(dialogs.answer(dialog.id, vec![txt.clone()], 0).is_err());
        assert!(
            dialogs
                .answer(dialog.id, vec![md.clone(), md.clone()], 0)
                .is_err()
        );
        assert!(dialogs.answer(dialog.id, vec![md.clone()], 9).is_err());
        assert!(dialogs.is_pending(dialog.id));

        dialogs.answer(dialog.id, vec![txt.clone()], 1).unwrap();
        assert!(!dialogs.is_pending(dialog.id));
        assert_eq!(
            answered.try_recv(),
            Ok(Answer::Chose {
                paths: vec![txt],
                filter: 1,
            })
        );

        drop(alive);
        assert!(dialogs.wait_sent(Duration::from_secs(2)));
        assert!(closed_rx.try_recv().is_err());
    }

    #[test]
    fn save_and_save_files_enforce_rules_and_expand_names() {
        let dir = tempfile::tempdir().unwrap();
        let existing_file = dir.path().join("exists.txt");
        let existing_dir = dir.path().join("folder");
        std::fs::write(&existing_file, "x").unwrap();
        std::fs::create_dir(&existing_dir).unwrap();

        let (ask_tx, ask_rx) = async_channel::bounded(4);
        let (opened_tx, opened_rx) = mpsc::channel();
        let dialogs = Dialogs::from_receiver(
            ask_rx,
            move |d| {
                let _ = opened_tx.send(d);
            },
            |_| {},
        );

        let (save_ask, save_answered, _save_alive) = make_ask(
            "Save As",
            Mode::Save {
                name: "draft.txt".into(),
            },
            None,
            Vec::new(),
            0,
            Some(PathBuf::from("relative/ignored")),
        );
        ask_tx.send_blocking(save_ask).unwrap();
        let save_dialog = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(save_dialog.save);
        assert!(!save_dialog.directory);
        assert_eq!(save_dialog.accept, "Save");
        assert_eq!(save_dialog.name, "draft.txt");
        assert_eq!(save_dialog.folder, None);

        assert!(
            dialogs
                .answer(save_dialog.id, vec![existing_dir.clone()], 0)
                .is_err()
        );
        assert!(
            dialogs
                .answer(save_dialog.id, vec![dir.path().join(".")], 0)
                .is_err()
        );
        let dest = dir.path().join("new.txt");
        dialogs
            .answer(save_dialog.id, vec![dest.clone()], 0)
            .unwrap();
        assert_eq!(
            save_answered.try_recv(),
            Ok(Answer::Chose {
                paths: vec![dest],
                filter: 0,
            })
        );

        let (batch_ask, batch_answered, _batch_alive) = make_ask(
            "Export",
            Mode::SaveFiles {
                names: vec![OsString::from("a.png"), OsString::from("b.png")],
            },
            Some("Export"),
            Vec::new(),
            0,
            Some(dir.path().to_path_buf()),
        );
        ask_tx.send_blocking(batch_ask).unwrap();
        let batch_dialog = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(batch_dialog.save);
        assert!(batch_dialog.directory);
        assert_eq!(batch_dialog.accept, "Export");

        assert!(
            dialogs
                .answer(batch_dialog.id, vec![existing_file], 0)
                .is_err()
        );
        dialogs
            .answer(batch_dialog.id, vec![existing_dir.clone()], 0)
            .unwrap();
        assert_eq!(
            batch_answered.try_recv(),
            Ok(Answer::Chose {
                paths: vec![existing_dir.join("a.png"), existing_dir.join("b.png")],
                filter: 0,
            })
        );
    }

    #[test]
    fn portal_withdrawal_notifies_closed_and_drop_cancels_remaining() {
        let (ask_tx, ask_rx) = async_channel::bounded(4);
        let (opened_tx, opened_rx) = mpsc::channel();
        let (closed_tx, closed_rx) = mpsc::channel();
        let dialogs = Dialogs::from_receiver(
            ask_rx,
            move |d| {
                let _ = opened_tx.send(d);
            },
            move |id| {
                let _ = closed_tx.send(id);
            },
        );

        let (ask1, _ans1, alive1) = make_ask(
            "Withdrawn",
            Mode::Open {
                multiple: false,
                folders: true,
            },
            None,
            Vec::new(),
            0,
            None,
        );
        let (ask2, ans2, _alive2) = make_ask(
            "Cancelled",
            Mode::Open {
                multiple: false,
                folders: false,
            },
            None,
            Vec::new(),
            0,
            None,
        );
        let (ask3, ans3, _alive3) = make_ask(
            "Dropped",
            Mode::Open {
                multiple: false,
                folders: false,
            },
            None,
            Vec::new(),
            0,
            None,
        );
        ask_tx.send_blocking(ask1).unwrap();
        ask_tx.send_blocking(ask2).unwrap();
        ask_tx.send_blocking(ask3).unwrap();

        let d1 = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let d2 = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let d3 = opened_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(d1.accept, "Choose");

        drop(alive1);
        assert_eq!(closed_rx.recv_timeout(Duration::from_secs(2)), Ok(d1.id));
        assert!(!dialogs.is_pending(d1.id));
        assert!(
            dialogs
                .answer(d1.id, vec![PathBuf::from("/tmp")], 0)
                .is_err()
        );

        assert!(dialogs.cancel(d2.id));
        assert!(!dialogs.cancel(d2.id));
        assert_eq!(ans2.try_recv(), Ok(Answer::Cancelled));

        assert!(dialogs.is_pending(d3.id));
        drop(dialogs);
        assert_eq!(ans3.try_recv(), Ok(Answer::Cancelled));
    }
}
