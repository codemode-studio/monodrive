//! Other apps' Open and Save dialogs. Apps ask xdg-desktop-portal for them,
//! and the portal hands each to the FileChooser backend `portals.conf`
//! names. While Monodrive is the default file browser it's first there, and
//! each dialog is a window with a bar that answers it (`browser/chooser.rs`).

use monodrive_core::apps;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use zbus::object_server::ResponseDispatchNotifier;
use zbus::zvariant::{DeserializeDict, OwnedObjectPath, SerializeDict, Type};

/// Where every portal backend serves its interfaces.
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// The asking app's window, by the identifier the XDG desktop portal passes
/// for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForeignParent {
    /// The handle `zxdg_exporter_v2` gave the other app for its toplevel.
    Wayland(String),
    /// The other window's X11 id.
    X11(u32),
}

/// A dialog an app asked for.
pub struct Ask {
    /// What the app calls the dialog.
    pub title: String,
    pub mode: Mode,
    /// The accept button's label, when the app names it.
    pub accept: Option<String>,
    pub filters: Vec<Filter>,
    /// Which of `filters` applies at first.
    pub filter: usize,
    /// Where it opens.
    pub folder: Option<PathBuf>,
    /// The asking app's window, which the dialog's floats over.
    pub parent: Option<ForeignParent>,
    pub reply: Reply,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Open {
        multiple: bool,
        folders: bool,
    },
    Save {
        name: String,
    },
    /// A folder to save these files in, each a name and nothing more.
    SaveFiles {
        names: Vec<OsString>,
    },
}

/// Which files a dialog offers: files whose names match any of its patterns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub name: String,
    globs: Vec<String>,
}

impl Filter {
    pub fn new(name: impl Into<String>, globs: Vec<String>) -> Self {
        Self {
            name: name.into(),
            globs,
        }
    }

    pub fn globs(&self) -> &[String] {
        &self.globs
    }

    pub fn takes(&self, name: &str) -> bool {
        self.globs.iter().any(|glob| apps::name_matches(glob, name))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// `filter` is the index of the filter in use.
    Chose {
        paths: Vec<PathBuf>,
        filter: usize,
    },
    Cancelled,
    /// The app stopped asking.
    Ended,
}

/// Where a dialog's answer goes. Dropped unanswered, it cancels.
pub struct Reply {
    answer: async_channel::Sender<Answer>,
    /// Closes once the app has its answer, or stopped asking.
    done: async_channel::Receiver<()>,
}

impl Reply {
    /// A reply, where its answer arrives, and what closes it once dropped.
    pub fn new() -> (
        Self,
        async_channel::Receiver<Answer>,
        async_channel::Sender<()>,
    ) {
        let (answer, answered) = async_channel::bounded(1);
        let (alive, done) = async_channel::bounded(1);
        (Self { answer, done }, answered, alive)
    }

    pub fn give(&self, answer: Answer) {
        let _ = self.answer.try_send(answer);
    }

    /// What says once the app has its answer or stopped asking, when the
    /// dialog's window goes.
    pub fn done(&self) -> Done {
        Done(self.done.clone())
    }
}

/// Whether a dialog's answer is on its way to the app.
pub struct Done(async_channel::Receiver<()>);

impl Done {
    pub fn is_done(&self) -> bool {
        self.0.is_closed()
    }

    pub async fn wait(self) {
        let _ = self.0.recv().await;
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.give(Answer::Cancelled);
    }
}

static ASKS: LazyLock<(async_channel::Sender<Ask>, async_channel::Receiver<Ask>)> =
    LazyLock::new(async_channel::unbounded);

/// The dialogs apps ask for, as they arrive.
pub fn asked() -> async_channel::Receiver<Ask> {
    ASKS.1.clone()
}

/// A portal filter as it travels: its name, and patterns (0) or MIME types
/// (1).
type WireFilter = (String, Vec<(u32, String)>);
/// A choice an app offers: its ID, label, options and the default.
type Choice = (String, String, Vec<(String, String)>, String);

#[derive(Default, DeserializeDict, Type)]
#[zvariant(signature = "a{sv}", crate = "zbus::zvariant")]
struct Options {
    accept_label: Option<String>,
    multiple: Option<bool>,
    directory: Option<bool>,
    filters: Option<Vec<WireFilter>>,
    current_filter: Option<WireFilter>,
    choices: Option<Vec<Choice>>,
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

/// The portal's FileChooser backend.
pub struct Portal;

#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl Portal {
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        let mode = Mode::Open {
            multiple: options.multiple.unwrap_or(false),
            folders: options.directory.unwrap_or(false),
        };
        let folder = options.current_folder.as_deref().map(path_of);
        ask(handle, title, parent_window, mode, folder, options, bus).await
    }

    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        let file = options.current_file.as_deref().map(path_of);
        let name = options
            .current_name
            .clone()
            .or_else(|| Some(file.as_ref()?.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let folder = options
            .current_folder
            .as_deref()
            .map(path_of)
            .or_else(|| Some(file?.parent()?.to_path_buf()));
        ask(
            handle,
            title,
            parent_window,
            Mode::Save { name },
            folder,
            options,
            bus,
        )
        .await
    }

    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        _app_id: &str,
        parent_window: &str,
        title: String,
        options: Options,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> ResponseDispatchNotifier<(u32, Results)> {
        let names: Option<Vec<OsString>> = options
            .files
            .iter()
            .flatten()
            .map(|name| file_name(&path_of(name)))
            .collect();
        // A name that's a path would land outside the folder chosen.
        let Some(names) = names else {
            return ended();
        };
        let folder = options.current_folder.as_deref().map(path_of);
        ask(
            handle,
            title,
            parent_window,
            Mode::SaveFiles { names },
            folder,
            options,
            bus,
        )
        .await
    }
}

/// The portal's handle on one dialog, which it closes when the app stops
/// asking.
struct Request {
    answer: async_channel::Sender<Answer>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    fn close(&self) {
        let _ = self.answer.try_send(Answer::Ended);
    }
}

/// Opens a dialog and answers the portal once it's answered: 0 with what was
/// chosen, 1 when the person cancelled, 2 when the app stopped asking.
async fn ask(
    handle: OwnedObjectPath,
    title: String,
    parent_window: &str,
    mode: Mode,
    folder: Option<PathBuf>,
    options: Options,
    bus: &zbus::Connection,
) -> ResponseDispatchNotifier<(u32, Results)> {
    let server = bus.object_server();
    let (reply, answered, alive) = Reply::new();
    let request = Request {
        answer: reply.answer.clone(),
    };
    // Another request on this handle would take its Close.
    if !server.at(&handle, request).await.unwrap_or(false) {
        return ended();
    }
    let mut wire = options.filters.unwrap_or_default();
    let filter = match options.current_filter {
        Some(current) if wire.is_empty() => {
            wire.push(current);
            0
        }
        Some(current) => wire.iter().position(|f| *f == current).unwrap_or(0),
        None => 0,
    };
    // Reads the MIME database, on zbus's thread.
    let filters = wire.iter().map(decode).collect();
    let ask = Ask {
        title,
        mode,
        accept: options.accept_label.as_deref().map(without_mnemonic),
        parent: parent_of(parent_window),
        filters,
        filter,
        folder,
        reply,
    };
    let answer = match ASKS.0.send(ask).await {
        Ok(()) => answered.recv().await.unwrap_or(Answer::Cancelled),
        Err(_) => Answer::Ended,
    };
    let _ = server.remove::<Request, _>(&handle).await;
    let (code, results) = match answer {
        Answer::Chose { paths, filter } => {
            let uris = paths
                .iter()
                .filter_map(|path| url::Url::from_file_path(path).ok())
                .map(String::from)
                .collect();
            let choices = options
                .choices
                .unwrap_or_default()
                .into_iter()
                .map(|(id, _, _, default)| (id, default))
                .collect();
            let results = Results {
                uris: Some(uris),
                choices: Some(choices),
                current_filter: wire.into_iter().nth(filter),
            };
            (0, results)
        }
        Answer::Cancelled => (1, Results::default()),
        Answer::Ended => (2, Results::default()),
    };
    // The window closes once the reply is on its way: a launch just for the
    // dialog quits with its last window.
    let (reply, sent) = ResponseDispatchNotifier::new((code, results));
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

fn decode((name, rules): &WireFilter) -> Filter {
    let globs = rules
        .iter()
        .flat_map(|(kind, rule)| match kind {
            0 => vec![rule.clone()],
            _ => apps::globs_for(rule),
        })
        .collect();
    Filter::new(name.clone(), globs)
}

/// The asking app's window, from the identifier the portal passes:
/// `wayland:<handle>` or `x11:<hex id>`, or nothing.
fn parent_of(window: &str) -> Option<ForeignParent> {
    match window.split_once(':')? {
        ("wayland", handle) if !handle.is_empty() => Some(ForeignParent::Wayland(handle.into())),
        ("x11", id) => u32::from_str_radix(id, 16).ok().map(ForeignParent::X11),
        _ => None,
    }
}

/// `path` when it's one file name, with no folder or `..` in it.
fn file_name(path: &Path) -> Option<OsString> {
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) => Some(name.to_owned()),
        _ => None,
    }
}

/// The reply to a request that can't be shown.
fn ended() -> ResponseDispatchNotifier<(u32, Results)> {
    ResponseDispatchNotifier::new((2, Results::default())).0
}

/// A path the portal sends as bytes, which may end in a NUL.
fn path_of(bytes: &[u8]) -> PathBuf {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_lose_their_mnemonics() {
        assert_eq!(without_mnemonic("_Open"), "Open");
        assert_eq!(without_mnemonic("Save __As"), "Save _As");
    }

    #[test]
    fn the_asking_window_is_read_as_the_portal_names_it() {
        assert_eq!(
            parent_of("wayland:abc-123"),
            Some(ForeignParent::Wayland("abc-123".into()))
        );
        assert_eq!(
            parent_of("x11:4a0000c"),
            Some(ForeignParent::X11(0x4a0000c))
        );
        assert_eq!(parent_of(""), None);
        assert_eq!(parent_of("x11:not-hex"), None);
        assert_eq!(parent_of("wayland:"), None);
    }

    #[test]
    fn names_to_save_are_names_and_never_paths() {
        assert_eq!(file_name(Path::new("a.txt")), Some(OsString::from("a.txt")));
        assert_eq!(file_name(Path::new("/etc/passwd")), None);
        assert_eq!(file_name(Path::new("../a.txt")), None);
        assert_eq!(file_name(Path::new("sub/a.txt")), None);
        assert_eq!(file_name(Path::new("..")), None);
        assert_eq!(file_name(Path::new("")), None);
    }

    #[test]
    fn paths_drop_the_nul_they_travel_with() {
        assert_eq!(path_of(b"/home/me\0"), PathBuf::from("/home/me"));
        assert_eq!(path_of(b"/home/me"), PathBuf::from("/home/me"));
    }
}
