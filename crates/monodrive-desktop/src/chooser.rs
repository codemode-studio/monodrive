//! Other apps' Open and Save dialogs, which xdg-desktop-portal hands to this
//! FileChooser backend while Monodrive is the default file browser. Each opens a
//! window whose tray answers it (`app/chooser.blood`).

use crate::service::{Event, Sender};
use monodrive_core::{apps, disk};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::future::Future;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{
    Arc, LazyLock, Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::task::{Context, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};
use zbus::object_server::ResponseDispatchNotifier;
use zbus::zvariant::{DeserializeDict, OwnedObjectPath, SerializeDict, Type};

/// Where every portal backend serves its interfaces.
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// Upper bound on concurrent unanswered portal dialogs.
const MAX_PENDING: usize = 32;

/// A portal filter as it travels: its name, and patterns (0) or MIME types
/// (1).
type WireFilter = (String, Vec<(u32, String)>);
/// A choice an app offers: its ID, label, options and the default.
type WireChoice = (String, String, Vec<(String, String)>, String);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Open,
    Save,
    /// Asks for a folder to save files the app names in.
    SaveFiles,
}

/// A dialog as its window shows it.
#[derive(Clone, Serialize)]
pub(crate) struct Dialog {
    id: u64,
    title: String,
    folder: Option<PathBuf>,
    accept: String,
    save: bool,
    multiple: bool,
    directory: bool,
    name: String,
    filters: Vec<String>,
    /// The patterns each of `filters` takes.
    globs: Vec<Vec<String>>,
    /// Which of `filters` applies at first.
    filter: usize,
}

/// What someone chose in a dialog's window.
#[derive(Deserialize)]
pub(crate) struct Choice {
    filter: usize,
    paths: Vec<PathBuf>,
    /// What to call the file being saved.
    name: Option<String>,
    /// The file, or the folder of files, they said to replace.
    replace: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) enum Picked {
    Answered,
    /// The name is a folder's, so the window goes in it.
    Folder {
        path: PathBuf,
    },
    /// These are there already.
    Taken {
        paths: Vec<PathBuf>,
    },
}

#[derive(Default, DeserializeDict, Type)]
#[zvariant(signature = "a{sv}", crate = "zbus::zvariant")]
struct Options {
    accept_label: Option<String>,
    multiple: Option<bool>,
    directory: Option<bool>,
    filters: Option<Vec<WireFilter>>,
    current_filter: Option<WireFilter>,
    choices: Option<Vec<WireChoice>>,
    current_folder: Option<Vec<u8>>,
    current_name: Option<String>,
    current_file: Option<Vec<u8>>,
    files: Option<Vec<Vec<u8>>>,
}

#[derive(Default, SerializeDict, Type)]
#[zvariant(signature = "a{sv}", crate = "zbus::zvariant")]
struct Results {
    uris: Option<Vec<String>>,
    choices: Option<Vec<(String, String)>>,
    current_filter: Option<WireFilter>,
}

struct Pending {
    asked: Asked,
    answer: async_channel::Sender<(u32, Results)>,
    done: async_channel::Receiver<()>,
}

/// A dialog and what its answer says back.
#[derive(Clone)]
struct Asked {
    dialog: Dialog,
    /// What the files being saved are called.
    names: Vec<String>,
    filters: Vec<WireFilter>,
    choices: Vec<(String, String)>,
}

#[derive(Default)]
struct Table {
    sender: Option<Sender>,
    pending: HashMap<u64, Pending>,
    in_flight: Vec<async_channel::Receiver<()>>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(Mutex::default);

fn lock() -> std::sync::MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Connects the D-Bus portal backend to the desktop event sender.
pub(crate) fn listen(tx: Sender) {
    lock().sender = Some(tx);
}

/// Answers dialog `picker` with `choice`, unless something has to be settled
/// first.
pub(crate) fn pick(picker: u64, choice: Choice) -> Result<Picked, String> {
    // One the app stopped asking has closed already.
    let Some(asked) = lock()
        .pending
        .get(&picker)
        .map(|dialog| dialog.asked.clone())
    else {
        return Ok(Picked::Answered);
    };
    let filter = choice.filter;
    let paths = match asked.settle(choice)? {
        Ok(paths) => paths,
        Err(unsettled) => return Ok(unsettled),
    };
    let uris = paths
        .iter()
        .filter_map(|path| url::Url::from_file_path(path).ok())
        .map(String::from)
        .collect();
    let results = Results {
        uris: Some(uris),
        choices: Some(asked.choices),
        current_filter: asked.filters.into_iter().nth(filter),
    };
    reply(picker, 0, results);
    Ok(Picked::Answered)
}

pub(crate) fn cancel(picker: u64) {
    reply(picker, 1, Results::default());
}

fn reply(id: u64, code: u32, results: Results) {
    let mut table = lock();
    if let Some(pending) = table.pending.remove(&id) {
        let _ = pending.answer.try_send((code, results));
        table.in_flight.retain(|d| !d.is_closed());
        table.in_flight.push(pending.done);
    }
}

fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

impl Asked {
    /// The paths `choice` answers with, or what has to be settled before it can.
    fn settle(&self, choice: Choice) -> Result<Result<Vec<PathBuf>, Picked>, String> {
        let Choice {
            filter,
            paths,
            name,
            replace,
        } = choice;
        let dialog = &self.dialog;
        if filter >= dialog.filters.len().max(1) {
            return Err("Invalid filter index.".into());
        }
        if let Some(path) = paths.iter().find(|path| !path.is_absolute()) {
            return Err(format!("{}: path must be absolute.", path.display()));
        }
        if !dialog.multiple && paths.len() > 1 {
            let what = if dialog.directory { "folder" } else { "file" };
            return Err(format!("This dialog accepts only one {what}."));
        }
        let first = paths.first().ok_or("No path selected.")?;
        if !dialog.save {
            for path in &paths {
                self.check(path, filter)?;
            }
            return Ok(Ok(paths));
        }
        if !first.is_dir() {
            return Err(format!("{}: expected a folder.", first.display()));
        }
        if dialog.directory {
            let paths: Vec<_> = self.names.iter().map(|name| first.join(name)).collect();
            if paths.is_empty() {
                return Err("No file names to save.".into());
            }
            let taken: Vec<_> = paths
                .iter()
                .filter(|path| is_there(path))
                .cloned()
                .collect();
            return Ok(if taken.is_empty() || replace.as_ref() == Some(first) {
                Ok(paths)
            } else {
                Err(Picked::Taken { paths: taken })
            });
        }
        let name = name.ok_or("Enter a valid file name.")?;
        disk::check_name(&name)?;
        let path = first.join(name);
        Ok(if path.is_dir() {
            Err(Picked::Folder { path })
        } else if is_there(&path) && replace.as_ref() != Some(&path) {
            Err(Picked::Taken { paths: vec![path] })
        } else {
            Ok(vec![path])
        })
    }

    /// Whether an Open dialog takes `path`, or why not.
    fn check(&self, path: &Path, filter: usize) -> Result<(), String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if self.dialog.directory {
            return match meta.is_dir() {
                true => Ok(()),
                false => Err(format!("{}: expected a folder.", path.display())),
            };
        }
        if !meta.is_file() {
            let path = path.display();
            return Err(format!("{path}: expected a file, not a folder."));
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(globs) = self.dialog.globs.get(filter) else {
            return Ok(());
        };
        if globs.iter().any(|glob| apps::name_matches(glob, &name)) {
            return Ok(());
        }
        let filter = &self.dialog.filters[filter];
        Err(format!(
            "{name}: does not match the selected filter ({filter})."
        ))
    }
}

/// Cancels any unanswered portal dialogs and waits up to `timeout` for replies
/// already handed to zbus to finish dispatching.
pub(crate) fn shutdown(timeout: Duration) {
    let dones = {
        let mut table = lock();
        table.sender = None;
        let pending = std::mem::take(&mut table.pending);
        for (_, pending) in pending {
            let _ = pending.answer.try_send((1, Results::default()));
            table.in_flight.push(pending.done);
        }
        table.in_flight.retain(|d| !d.is_closed());
        std::mem::take(&mut table.in_flight)
    };
    if dones.is_empty() {
        return;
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
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut futs: Vec<Pin<Box<dyn Future<Output = ()>>>> = dones
        .into_iter()
        .map(|done| {
            Box::pin(async move {
                let _ = done.recv().await;
            }) as Pin<Box<dyn Future<Output = ()>>>
        })
        .collect();
    let deadline = Instant::now() + timeout;
    loop {
        let mut i = 0;
        while i < futs.len() {
            if futs[i].as_mut().poll(&mut cx).is_ready() {
                drop(futs.swap_remove(i));
            } else {
                i += 1;
            }
        }
        if futs.is_empty() {
            return;
        }
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        if left.is_zero() {
            return;
        }
        thread::park_timeout(left);
    }
}

/// The portal's FileChooser D-Bus interface.
pub struct Portal;

#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl Portal {
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        _parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        dispatch(Kind::Open, handle, title, options, bus).await
    }

    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        _parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        dispatch(Kind::Save, handle, title, options, bus).await
    }

    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        _parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        dispatch(Kind::SaveFiles, handle, title, options, bus).await
    }
}

struct Request {
    id: u64,
    answer: async_channel::Sender<(u32, Results)>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    fn close(&self) {
        let sender = {
            let mut table = lock();
            if table.pending.remove(&self.id).is_some() {
                table.sender.clone()
            } else {
                None
            }
        };
        let _ = self.answer.try_send((2, Results::default()));
        if let Some(tx) = sender {
            tx.post(0, Event::PickerClosed { picker: self.id });
        }
    }
}

fn ended() -> ResponseDispatchNotifier<(u32, Results)> {
    ResponseDispatchNotifier::new((2, Results::default())).0
}

/// Reads what an app asks for, or `None` when it can't be shown. Reads the
/// MIME database, on zbus's thread.
fn read(id: u64, kind: Kind, title: String, options: Options) -> Option<Asked> {
    let file = options.current_file.as_deref().map(path_of);
    let folder = options.current_folder.as_deref().map(path_of);
    let folder = folder.or_else(|| Some(file.as_ref()?.parent()?.to_path_buf()));
    let named = options.current_name.or_else(|| {
        let name = file.as_ref()?.file_name()?;
        Some(name.to_string_lossy().into_owned())
    });
    // A name that's a path would land outside the folder chosen.
    let names = options
        .files
        .iter()
        .flatten()
        .map(|name| file_name(&path_of(name)))
        .collect::<Option<Vec<_>>>()?;
    let mut filters = options.filters.unwrap_or_default();
    let filter = match options.current_filter {
        Some(current) if filters.is_empty() => {
            filters.push(current);
            0
        }
        Some(current) => filters.iter().position(|f| *f == current).unwrap_or(0),
        None => 0,
    };
    let directory = match kind {
        Kind::Open => options.directory.unwrap_or(false),
        Kind::Save => false,
        Kind::SaveFiles => true,
    };
    let accept = options.accept_label.as_deref().map(without_mnemonic);
    let accept = accept.filter(|label| !label.is_empty());
    Some(Asked {
        dialog: Dialog {
            id,
            title,
            folder: folder.filter(|folder| folder.is_absolute() && folder.to_str().is_some()),
            accept: accept.unwrap_or_else(|| {
                let label = match (kind, directory) {
                    (Kind::Open, false) => "Open",
                    (Kind::Open, true) => "Choose",
                    _ => "Save",
                };
                label.into()
            }),
            save: kind != Kind::Open,
            multiple: kind == Kind::Open && options.multiple.unwrap_or(false),
            directory,
            name: named.filter(|_| kind == Kind::Save).unwrap_or_default(),
            filters: filters.iter().map(|(name, _)| name.clone()).collect(),
            globs: filters.iter().map(patterns).collect(),
            filter,
        },
        names,
        filters,
        choices: options
            .choices
            .into_iter()
            .flatten()
            .map(|(id, _, _, default)| (id, default))
            .collect(),
    })
}

/// The names a portal filter takes.
fn patterns((_, rules): &WireFilter) -> Vec<String> {
    let globs = |(kind, rule): &(u32, String)| match kind {
        0 => vec![rule.clone()],
        _ => apps::globs_for(rule),
    };
    rules.iter().flat_map(globs).collect()
}

/// A path the portal sends as bytes, which may end in a NUL.
fn path_of(bytes: &[u8]) -> PathBuf {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    PathBuf::from(OsStr::from_bytes(bytes))
}

/// `path` when it's one file name, with no folder or `..` in it.
fn file_name(path: &Path) -> Option<String> {
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) => Some(name.to_str()?.to_owned()),
        _ => None,
    }
}

/// A GTK label without its mnemonic underscores: `_Open` is Open, and `__`
/// one underscore.
fn without_mnemonic(label: &str) -> String {
    let mut plain = String::with_capacity(label.len());
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        match c {
            '_' => plain.extend(chars.next()),
            c => plain.push(c),
        }
    }
    plain
}

async fn dispatch(
    kind: Kind,
    handle: OwnedObjectPath,
    title: String,
    options: Options,
    bus: &zbus::Connection,
) -> ResponseDispatchNotifier<(u32, Results)> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let Some(asked) = read(id, kind, title, options) else {
        return ended();
    };
    let dialog = asked.dialog.clone();
    let (answer_tx, answer_rx) = async_channel::bounded(1);
    let (alive, done) = async_channel::bounded(1);
    let server = bus.object_server();
    let request = Request {
        id,
        answer: answer_tx.clone(),
    };
    if !server.at(&handle, request).await.unwrap_or(false) {
        return ended();
    }
    let sender = {
        let mut table = lock();
        if table.pending.len() >= MAX_PENDING {
            None
        } else if let Some(tx) = table.sender.clone() {
            table.pending.insert(
                id,
                Pending {
                    asked,
                    answer: answer_tx,
                    done,
                },
            );
            Some(tx)
        } else {
            None
        }
    };
    let Some(tx) = sender else {
        let _ = server.remove::<Request, _>(&handle).await;
        return ended();
    };
    tx.post(0, Event::Picker { dialog });
    let result = answer_rx.recv().await.unwrap_or((1, Results::default()));
    let _ = server.remove::<Request, _>(&handle).await;
    let (reply, sent) = ResponseDispatchNotifier::new(result);
    bus.executor()
        .spawn(
            async move {
                sent.await;
                drop(alive);
            },
            "chooser reply",
        )
        .detach();
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(kind: Kind, options: Options) -> Asked {
        read(1, kind, "Title".into(), options).unwrap()
    }

    fn choice(paths: &[&Path], name: Option<&str>, replace: Option<&Path>) -> Choice {
        Choice {
            filter: 0,
            paths: paths.iter().map(|path| path.to_path_buf()).collect(),
            name: name.map(str::to_owned),
            replace: replace.map(Path::to_path_buf),
        }
    }

    #[test]
    fn a_dialog_reads_as_the_portal_sends_it() {
        let png = ("PNG".to_string(), vec![(0, "*.png".to_string())]);
        let save = asked(
            Kind::Save,
            Options {
                accept_label: Some("_Save __As".into()),
                current_file: Some(b"/home/me/report.pdf\0".to_vec()),
                current_filter: Some(png),
                ..Options::default()
            },
        )
        .dialog;
        assert_eq!((&*save.accept, &*save.name), ("Save _As", "report.pdf"));
        assert_eq!(save.folder.as_deref(), Some(Path::new("/home/me")));
        assert_eq!(save.globs, [["*.png"]]);

        let named = |name: &[u8]| Options {
            files: Some(vec![name.to_vec()]),
            ..Options::default()
        };
        assert_eq!(asked(Kind::SaveFiles, named(b"a.txt\0")).names, ["a.txt"]);
        for path in ["/etc/passwd", "../a.txt", "sub/a.txt", "..", ""] {
            let options = named(path.as_bytes());
            assert!(read(1, Kind::SaveFiles, String::new(), options).is_none());
        }
    }

    #[test]
    fn an_open_dialog_takes_only_what_the_app_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let [image, text] = ["a.PNG", "b.txt"].map(|name| dir.path().join(name));
        std::fs::write(&image, "").unwrap();
        std::fs::write(&text, "").unwrap();
        let filters = vec![("PNG".to_string(), vec![(0, "*.png".to_string())])];
        let open = asked(
            Kind::Open,
            Options {
                filters: Some(filters),
                ..Options::default()
            },
        );
        let settle = |paths: &[&Path]| open.settle(choice(paths, None, None));
        assert_eq!(settle(&[&image]), Ok(Ok(vec![image.clone()])));
        assert!(settle(&[&text]).unwrap_err().contains("(PNG)"));
        assert!(
            settle(&[&image, &text])
                .unwrap_err()
                .contains("only one file")
        );
        assert!(settle(&[dir.path()]).unwrap_err().contains("not a folder"));
        assert!(settle(&[Path::new("a.png")]).is_err());
        assert!(settle(&[]).is_err());
    }

    #[test]
    fn saving_asks_before_it_replaces_anything() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, taken) = (dir.path(), dir.path().join("a.txt"));
        std::fs::write(&taken, "").unwrap();
        std::fs::create_dir(folder.join("sub")).unwrap();
        let one = asked(Kind::Save, Options::default());
        let settle = |name, replace| one.settle(choice(&[folder], Some(name), replace)).unwrap();
        assert_eq!(settle("new.txt", None), Ok(vec![folder.join("new.txt")]));
        let paths = vec![taken.clone()];
        assert_eq!(settle("a.txt", None), Err(Picked::Taken { paths }));
        assert_eq!(settle("a.txt", Some(&taken)), Ok(vec![taken.clone()]));
        let path = folder.join("sub");
        assert_eq!(settle("sub", None), Err(Picked::Folder { path }));
        assert!(one.settle(choice(&[folder], Some("a/b"), None)).is_err());

        let files = Some(vec![b"a.txt".to_vec(), b"b.txt".to_vec()]);
        let several = asked(
            Kind::SaveFiles,
            Options {
                files,
                ..Options::default()
            },
        );
        let settle = |replace| several.settle(choice(&[folder], None, replace)).unwrap();
        let paths = vec![taken.clone()];
        assert_eq!(settle(None), Err(Picked::Taken { paths }));
        assert_eq!(settle(Some(folder)), Ok(vec![taken, folder.join("b.txt")]));
    }
}
