#[cfg(target_os = "linux")]
use crate::omarchy;
use crate::{
    browse::{self, Browse, Listing, Query, Sidebar, store},
    changes::{self, Change, Changed, Job},
    details::{self, DetailMode, Details},
    drag, feedback, finder, notify, onboarding,
    plans::{self, Plan, Review},
    platform, quick_look, servers,
    settings::{self, Settings},
    sidebar,
    storage::{self, Storage, Tree},
    updates, usage,
};
use monodrive_core::{
    archives, cloud, disk,
    entries::Sort,
    info, naming, ops, paths, places,
    reveal::{self, Asker},
    search::Search,
    volumes,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Deserialize)]
pub(crate) struct Request {
    pub(crate) id: u64,
    pub(crate) task: Task,
}

#[derive(Serialize)]
pub(crate) enum OpenTarget {
    #[cfg(target_os = "linux")]
    Window {
        folder: PathBuf,
    },
    Reveal {
        moves: Vec<reveal::Move>,
    },
}

impl OpenTarget {
    fn of(paths: Vec<PathBuf>, from: Asker) -> Self {
        #[cfg(target_os = "linux")]
        if from == Asker::Launch {
            return Self::Window {
                folder: monodrive_core::expand_home("~"),
            };
        }
        Self::Reveal {
            moves: reveal::targets(paths, from),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Sender {
    deliver: Arc<dyn Fn(u64, Event) + Send + Sync>,
    reviews: Arc<Mutex<HashMap<u64, Pending>>>,
}

impl Sender {
    pub(crate) fn new(deliver: impl Fn(u64, Event) + Send + Sync + 'static) -> Self {
        Self {
            deliver: Arc::new(deliver),
            reviews: Arc::default(),
        }
    }

    pub(crate) fn post(&self, id: u64, event: Event) {
        (self.deliver)(id, event)
    }

    fn hold(&self, id: u64, request: Pending) {
        self.reviews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, request);
    }

    fn take(&self, id: u64) -> Option<Pending> {
        self.reviews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }
}

enum Pending {
    Operation(ops::Request),
    Cleanup(PathBuf),
}

#[derive(Deserialize)]
pub(crate) enum SearchEdit {
    Remember { query: Query },
    Rename { name: String, to: String },
    ClearRecent,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Updates {
        task: updates::Task,
    },
    Onboarding {
        task: onboarding::Task,
    },
    Notify {
        task: notify::Task,
    },
    Usage {
        task: usage::Task,
    },
    Finder {
        task: finder::Task,
    },
    Feedback {
        task: feedback::Task,
    },
    QuickLook {
        task: quick_look::Task,
    },
    Overview {
        measure: bool,
        #[serde(skip)]
        progress: Arc<monodrive_core::storage::Progress>,
    },
    Cleanup {
        path: PathBuf,
    },
    Worktrees,
    ForgetRepo {
        path: PathBuf,
    },
    Register {
        path: PathBuf,
    },
    Open {
        path: PathBuf,
    },
    ReadArchive {
        path: PathBuf,
        folder: String,
    },
    Resolve {
        path: PathBuf,
        tab: bool,
    },
    Agents,
    ConfigureAgent {
        name: String,
        add: bool,
    },
    #[cfg(target_os = "macos")]
    Cloud {
        path: PathBuf,
        download: bool,
    },
    Handlers {
        paths: Vec<PathBuf>,
    },
    OpenWith {
        paths: Vec<PathBuf>,
        app: PathBuf,
    },
    MakeDefault {
        path: PathBuf,
        app: PathBuf,
    },
    Reveal {
        path: PathBuf,
    },
    Terminal {
        path: PathBuf,
    },
    FindDuplicates {
        folder: PathBuf,
        #[serde(skip)]
        progress: Arc<monodrive_core::storage::Progress>,
    },
    ReviewCopies {
        token: u64,
        trash: Vec<PathBuf>,
    },
    Plan {
        plan: Plan,
    },
    Confirm {
        token: u64,
        #[serde(default)]
        folders: Vec<PathBuf>,
    },
    Dismiss {
        token: u64,
    },
    Show {
        paths: Vec<PathBuf>,
        from: Asker,
    },
    Start {
        folder: String,
        chooser: bool,
    },
    #[cfg(target_os = "linux")]
    PickList {
        browse: Browse,
        picker: u64,
        filter: u64,
    },
    #[cfg(target_os = "linux")]
    Pick {
        picker: u64,
        filter: u64,
        paths: Vec<PathBuf>,
        name: Option<String>,
        replace: Option<PathBuf>,
    },
    #[cfg(target_os = "linux")]
    CancelPicker {
        picker: u64,
    },
    Observe {
        folders: Vec<PathBuf>,
    },
    Sidebar,
    List {
        browse: Browse,
    },
    Search {
        query: Query,
        limit: usize,
        #[serde(skip)]
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    Go {
        input: String,
        base: PathBuf,
    },
    Complete {
        input: String,
        hidden: bool,
    },
    Picture {
        path: PathBuf,
        edge: u32,
    },
    Details {
        path: PathBuf,
        mode: DetailMode,
    },
    Suggest {
        path: PathBuf,
    },
    Eject {
        mount: PathBuf,
    },
    Pin {
        path: PathBuf,
        add: bool,
    },
    EditSidebar {
        edit: sidebar::Edit,
    },
    PinAt {
        paths: Vec<PathBuf>,
        at: usize,
    },
    SearchHistory {
        edit: SearchEdit,
    },
    SaveSearch {
        name: String,
        query: Query,
    },
    ForgetSearch {
        name: String,
    },
    ClearRecents,
    Settings {
        settings: Settings,
    },
    Remember {
        session: String,
    },
    Change {
        change: Change,
    },
    Device {
        paths: Vec<PathBuf>,
    },
    Restorable {
        paths: Vec<PathBuf>,
    },
    Jobs,
    Connect {
        host: String,
        #[serde(skip)]
        cancel: Arc<monodrive_core::servers::Cancel>,
    },
    OpenRemote {
        source: String,
        path: String,
        purpose: servers::Purpose,
        #[serde(skip)]
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    NewRemoteFolder {
        source: String,
        folder: String,
        name: String,
    },
    RenameRemote {
        source: String,
        path: String,
        name: String,
    },
    ForgetServer {
        target: String,
    },
    Remote {
        source: String,
        path: String,
        hidden: bool,
        sort: Sort,
    },
    Disconnect {
        source: String,
    },
}

#[derive(Serialize)]
pub(crate) enum OpenKind {
    Folder,
    Archive,
    File,
}

#[derive(Serialize)]
pub(crate) enum Event {
    Updates {
        event: updates::Event,
    },
    Onboarding {
        event: onboarding::Event,
    },
    Notify {
        event: notify::Event,
    },
    Usage {
        event: usage::Event,
    },
    Finder {
        event: finder::Event,
    },
    #[cfg(target_os = "linux")]
    Omarchy {
        theme: Option<omarchy::Theme>,
    },
    Appearance {
        light: bool,
    },
    Drag {
        drag: drag::Dragged,
    },
    Handlers {
        handlers: platform::handlers::Handlers,
    },
    Notice {
        message: String,
    },
    Archive {
        archive: crate::archive::Archive,
    },
    Agents {
        agents: Vec<crate::agents::Agent>,
    },
    Resolved {
        path: PathBuf,
        kind: OpenKind,
        tab: bool,
    },
    Overview {
        storage: Storage,
    },
    Worktrees {
        trees: Vec<Tree>,
    },
    Duplicates {
        groups: Vec<plans::DuplicateGroup>,
    },
    Review {
        review: Review,
    },
    OpenWindow {
        target: OpenTarget,
    },
    HandedOff,
    #[cfg(target_os = "linux")]
    Picker {
        dialog: platform::Dialog,
    },
    #[cfg(target_os = "linux")]
    PickerClosed {
        picker: u64,
    },
    #[cfg(target_os = "linux")]
    Overwrite {
        path: PathBuf,
    },
    Started {
        folder: PathBuf,
        home: PathBuf,
        settings: Settings,
        session: Option<String>,
        warning: Option<String>,
    },
    Sidebar {
        sidebar: Sidebar,
    },
    Listed {
        listing: Listing,
    },
    Access,
    Destination {
        path: PathBuf,
        select: Option<PathBuf>,
    },
    Completions {
        paths: Vec<PathBuf>,
    },
    #[serde(skip)]
    Picture(Option<details::Picture>),
    Details {
        details: Details,
    },
    Suggested {
        name: String,
    },
    Changed {
        changed: Changed,
    },
    Device {
        device: Option<u64>,
    },
    Restorable {
        paths: Vec<PathBuf>,
    },
    Jobs {
        jobs: Vec<Job>,
    },
    Connected {
        server: servers::Connected,
    },
    OpenedRemote {
        opened: servers::Opened,
    },
    RemoteChanged {
        source: String,
        path: String,
    },
    Disconnected {
        source: String,
    },
    Remote {
        path: String,
        listing: Listing,
    },
    FolderChanged {
        path: PathBuf,
    },
    Indexing {
        progress: String,
    },
    PlacesChanged,
    /// What a cloud folder's provider says is left.
    CloudSpace {
        path: PathBuf,
        free: Option<u64>,
    },
    /// A saved server connects, or couldn't for `reason`.
    Link {
        source: String,
        link: servers::Link,
        reason: &'static str,
    },
    JournalChanged,
    Done,
    Failed {
        error: String,
    },
}

#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) gate: Arc<onboarding::IndexGate>,
    pub(crate) updates: Arc<updates::State>,
    pub(crate) usage: Arc<usage::State>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            gate: onboarding::IndexGate::system(),
            updates: Arc::default(),
            usage: Arc::default(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Worker {
    shared: Shared,
    instance: Option<platform::Instance>,
    appearance: Option<platform::appearance::Watch>,
    #[cfg(target_os = "linux")]
    omarchy: Option<monodrive_core::omarchy::Watching>,
    #[cfg(target_os = "linux")]
    dialogs: Option<platform::Dialogs>,
    scans: std::collections::HashMap<u64, plans::DuplicateScan>,
    client: Option<ops::Client>,
    servers: Option<servers::Session>,
    journal: Option<disk::Watch>,
    favorites: Option<disk::Watch>,
    folders: std::collections::HashMap<PathBuf, disk::Watch>,
    volumes: Option<volumes::Watch>,
}

impl Worker {
    pub(crate) fn new(shared: Shared) -> Self {
        let mut worker = Self::default();
        worker.shared = shared;
        worker
    }
    fn client(&mut self) -> Result<&mut ops::Client, String> {
        match self.client {
            Some(ref mut client) => Ok(client),
            None => Ok(self.client.insert(changes::client()?)),
        }
    }

    fn servers(&mut self) -> Result<&mut servers::Session, String> {
        match self.servers {
            Some(ref mut session) => Ok(session),
            None => Ok(self.servers.insert(servers::Session::user()?)),
        }
    }

    fn watch(&mut self, tx: &Sender) {
        let appearance = tx.clone();
        self.appearance = platform::appearance::watch(move |light| {
            appearance.post(0, Event::Appearance { light });
        })
        .ok();
        #[cfg(target_os = "linux")]
        {
            let desktop = tx.clone();
            self.omarchy = omarchy::watch(move |theme| desktop.post(0, Event::Omarchy { theme }));
            if self.omarchy.is_some() {
                let desktop = tx.clone();
                std::thread::spawn(move || {
                    let theme = omarchy::read();
                    desktop.post(0, Event::Omarchy { theme });
                });
            }
        }
        let jobs = tx.clone();
        self.journal = self.client().ok().and_then(|client| {
            client
                .watch(move || jobs.post(0, Event::JournalChanged))
                .ok()
        });
        let places = tx.clone();
        self.favorites = store().ok().and_then(|store| {
            store
                .watch(move || places.post(0, Event::PlacesChanged))
                .ok()
        });
        let volumes = tx.clone();
        self.volumes = volumes::watch(move || volumes.post(0, Event::PlacesChanged)).ok();
    }

    pub(crate) fn run(&mut self, id: u64, task: Task, tx: &Sender) -> Result<Event, String> {
        let result = match task {
            Task::Updates { task } => self.shared.updates.run(id, task, tx)?,
            Task::Onboarding { task } => self.shared.gate.run(task, tx)?,
            Task::Notify { task } => notify::run(task, &self.shared.gate)?,
            Task::Usage { task } => self.shared.usage.run(task)?,
            Task::Finder { task } => finder::run(task),
            Task::Feedback { task } => {
                feedback::run(task);
                Event::Done
            }
            Task::QuickLook { task } => {
                quick_look::run(task);
                Event::Done
            }
            Task::Show { paths, from } => Event::OpenWindow {
                target: OpenTarget::of(paths, from),
            },
            Task::Start { folder, chooser } => {
                monodrive_core::seed_dev_support();
                // Without the slash `~` can leave, so it compares equal to its own paths.
                let home: PathBuf = monodrive_core::expand_home("~").components().collect();
                let session = if folder.is_empty() && !chooser {
                    settings::session()
                } else {
                    None
                };
                let explicit = !folder.is_empty();
                let folder = if folder.is_empty() {
                    home.clone()
                } else {
                    let path = monodrive_core::expand_home(&folder);
                    paths::tidy(&std::path::absolute(path).map_err(|e| e.to_string())?)
                };
                let notifier = tx.clone();
                let receive = move |paths, from| {
                    notifier.post(
                        0,
                        Event::OpenWindow {
                            target: OpenTarget::of(paths, from),
                        },
                    )
                };
                let instance = if chooser {
                    #[cfg(target_os = "linux")]
                    {
                        platform::register_chooser(receive)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        return Err("File chooser requires Linux.".into());
                    }
                } else {
                    platform::register(explicit.then(|| folder.clone()), receive)
                };
                match instance {
                    Ok(None) => return Ok(Event::HandedOff),
                    Ok(instance) => self.instance = instance,
                    Err(error) if chooser => return Err(error),
                    Err(error) => eprintln!("monodrive: {error}"),
                }
                #[cfg(target_os = "linux")]
                if self.instance.is_some() {
                    let open = tx.clone();
                    let close = tx.clone();
                    self.dialogs = Some(platform::dialogs(
                        move |dialog| open.post(0, Event::Picker { dialog }),
                        move |picker| close.post(0, Event::PickerClosed { picker }),
                    ));
                }
                let (settings, warning) = match settings::load() {
                    Ok(settings) => (settings, None),
                    Err(error) => (Settings::default(), Some(error)),
                };
                notify::listen(tx.clone());
                let onboarding_version: u64 = settings.get("onboarding_version");
                let launch =
                    self.shared
                        .gate
                        .configure_launch(explicit, chooser, onboarding_version);
                if !self.shared.gate.held() && !chooser {
                    self.shared.gate.spawn_start(tx.clone());
                }
                tx.post(0, Event::Onboarding { event: launch });
                self.watch(tx);
                Event::Started {
                    folder,
                    home,
                    settings,
                    session,
                    warning,
                }
            }
            #[cfg(target_os = "linux")]
            Task::PickList {
                browse,
                picker,
                filter,
            } => {
                let pattern = self.dialogs.as_ref().and_then(|d| d.filter(picker, filter));
                let listing = match pattern {
                    Some(pattern) => {
                        let keep = |entry: &monodrive_core::entries::Entry| {
                            entry.kind == monodrive_core::entries::Kind::Dir
                                || pattern.takes(&entry.name)
                        };
                        browse.list_filtered(Some(&keep))?
                    }
                    None => browse.list()?,
                };
                match listing {
                    Some(listing) => Event::Listed { listing },
                    None => Event::Access,
                }
            }
            #[cfg(target_os = "linux")]
            Task::Pick {
                picker,
                filter,
                mut paths,
                name,
                replace,
            } => {
                let dialogs = self.dialogs.as_ref().ok_or("File chooser unavailable.")?;
                if !dialogs.is_pending(picker) {
                    return Ok(Event::PickerClosed { picker });
                }
                if let Some(name) = name {
                    disk::check_name(&name)?;
                    let [folder] = paths.as_slice() else {
                        return Err("Choose a folder.".into());
                    };
                    let path = folder.join(name);
                    if replace.as_ref() != Some(&path)
                        && path.try_exists().map_err(|e| e.to_string())?
                    {
                        return Ok(Event::Overwrite { path });
                    }
                    paths = vec![path];
                }
                dialogs.answer(picker, paths, filter)?;
                Event::PickerClosed { picker }
            }
            #[cfg(target_os = "linux")]
            Task::CancelPicker { picker } => {
                if let Some(dialogs) = &self.dialogs {
                    dialogs.cancel(picker);
                }
                Event::PickerClosed { picker }
            }
            Task::Overview { measure: false, .. } => Event::Overview {
                storage: storage::overview()?,
            },
            Task::Overview { progress, .. } => {
                storage::measure_overview(&progress, |storage| {
                    tx.post(id, Event::Overview { storage })
                })?;
                Event::Done
            }
            Task::Cleanup { path } => {
                let review = Review {
                    title: "Move to Trash?".into(),
                    detail: storage::check_cleanup(&path)?,
                    confirm: "Move to Trash".into(),
                    renames: Vec::new(),
                    items: vec![path.display().to_string()],
                    folders: Vec::new(),
                };
                tx.hold(id, Pending::Cleanup(path));
                Event::Review { review }
            }
            Task::Worktrees => Event::Worktrees {
                trees: storage::worktrees()?,
            },
            Task::ForgetRepo { path } => {
                store()?.forget_repository(&path)?;
                Event::Worktrees {
                    trees: storage::worktrees()?,
                }
            }
            Task::Register { path } => {
                storage::register(&path)?;
                Event::Worktrees {
                    trees: storage::worktrees()?,
                }
            }
            Task::ReadArchive { path, folder } => Event::Archive {
                archive: crate::archive::read(&path, &folder)?,
            },
            Task::Agents => Event::Agents {
                agents: crate::agents::list(),
            },
            Task::ConfigureAgent { name, add } => Event::Agents {
                agents: crate::agents::apply(&name, add)?,
            },
            #[cfg(target_os = "macos")]
            Task::Cloud { path, download } => {
                if download {
                    cloud::download(&path)?;
                } else {
                    cloud::remove_download(&path)?;
                }
                Event::FolderChanged {
                    path: path.parent().ok_or("Choose a file.")?.to_owned(),
                }
            }
            Task::Resolve { path, tab } => {
                let real = path
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let directory = real.is_dir();
                Event::Resolved {
                    path,
                    kind: if directory && !info::is_package(&real) {
                        OpenKind::Folder
                    } else if !directory && archives::named_archive(&real) {
                        OpenKind::Archive
                    } else {
                        OpenKind::File
                    },
                    tab,
                }
            }
            Task::Handlers { paths } => Event::Handlers {
                handlers: platform::handlers::list(&paths)?,
            },
            Task::OpenWith { paths, app } => {
                platform::handlers::open_with(&paths, &app)?;
                let recents = store()?;
                for path in paths {
                    recents.opened(&path)?;
                }
                Event::Done
            }
            Task::MakeDefault { path, app } => {
                platform::handlers::set_default(&app, &path)?;
                Event::Notice {
                    message: "Default application changed".into(),
                }
            }
            Task::Open { path } => {
                cloud::refuse_placeholder(&path)?;
                platform::open(&path)?;
                store()?.opened(&path)?;
                Event::Done
            }
            Task::Terminal { path } => {
                platform::terminal(&path)?;
                Event::Done
            }
            Task::Reveal { path } => {
                platform::reveal(&path)?;
                Event::Done
            }
            Task::FindDuplicates { folder, progress } => {
                let scan = plans::find_duplicates(&folder, &progress)?;
                let groups = scan.groups();
                if !groups.is_empty() {
                    self.scans.insert(id, scan);
                }
                Event::Duplicates { groups }
            }
            Task::ReviewCopies { token, trash } => {
                let scan = self.scans.remove(&token).ok_or("This scan has expired.")?;
                let (review, request) = scan.prepare(trash)?;
                tx.hold(id, Pending::Operation(request));
                Event::Review { review }
            }
            Task::Plan { plan } => {
                let (review, request) = plans::prepare(plan)?;
                tx.hold(id, Pending::Operation(request));
                Event::Review { review }
            }
            Task::Confirm { token, folders } => {
                let changed = match tx.take(token).ok_or("This review has expired.")? {
                    Pending::Operation(mut request) => {
                        plans::select_folders(&mut request, &folders)?;
                        changes::submit(self.client()?, request)?
                    }
                    Pending::Cleanup(path) => {
                        changes::outcome(storage::clean(&path, self.client()?)?, true)
                    }
                };
                Event::Changed { changed }
            }
            Task::Dismiss { token } => {
                self.scans.remove(&token);
                tx.take(token);
                Event::Done
            }
            Task::Observe { folders } => {
                self.folders.retain(|dir, _| folders.contains(dir));
                for dir in folders {
                    if self.folders.contains_key(&dir) {
                        continue;
                    }
                    let sender = tx.clone();
                    let path = dir.clone();
                    if let Ok(watch) = disk::watch_folder(&dir, move || {
                        sender.post(0, Event::FolderChanged { path: path.clone() });
                    }) {
                        self.folders.insert(dir, watch);
                    }
                }
                Event::Done
            }
            Task::Sidebar => {
                let sidebar = browse::sidebar()?;
                if sidebar.locations.iter().any(|place| place.reports) {
                    let space = tx.clone();
                    std::thread::spawn(move || {
                        for (path, free) in sidebar::cloud_space() {
                            space.post(0, Event::CloudSpace { path, free });
                        }
                    });
                }
                Event::Sidebar { sidebar }
            }
            Task::List { browse } => match browse.list()? {
                Some(listing) => Event::Listed { listing },
                None => Event::Access,
            },
            Task::Search {
                query,
                limit,
                cancel,
            } => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(Event::Done);
                }
                let query = Search::try_from(query)?;
                let index = self.shared.gate.for_search()?;
                match index.status().progress {
                    monodrive_core::index::Progress::Ready { .. } => Event::Listed {
                        listing: browse::search(index, &query, limit)?,
                    },
                    progress => Event::Indexing {
                        progress: progress.to_string(),
                    },
                }
            }
            Task::Go { input, base } => {
                let dest = paths::destination(&input, &base)?;
                Event::Destination {
                    path: dest.folder,
                    select: dest.select,
                }
            }
            Task::Complete { input, hidden } => Event::Completions {
                paths: paths::completions(&input, hidden, 8)
                    .into_iter()
                    .filter(|p| p.to_str().is_some())
                    .collect(),
            },
            Task::Picture { path, edge } => Event::Picture(details::image(&path, edge)),
            Task::Details { path, mode } => Event::Details {
                details: details::read(&path, mode)?,
            },
            Task::Suggest { path } => Event::Suggested {
                name: naming::suggest(&path, Default::default())?,
            },
            Task::Eject { mount } => {
                let result = self
                    .client()?
                    .eject(&mount, &monodrive_core::Origin::Window);
                tx.post(0, Event::PlacesChanged);
                Event::Notice { message: result? }
            }
            Task::EditSidebar { edit } => {
                sidebar::edit(edit)?;
                Event::PlacesChanged
            }
            Task::PinAt { paths, at } => {
                store()?.pin_before(&paths, at, &volumes::list())?;
                Event::PlacesChanged
            }
            Task::Pin { path, add } => {
                let volumes = volumes::list();
                if add {
                    store()?.pin(&path, None, &volumes)?;
                } else {
                    store()?.unpin(&path, &volumes)?;
                }
                Event::PlacesChanged
            }
            Task::SearchHistory { edit } => {
                match edit {
                    SearchEdit::Remember { query } => {
                        let search = Search::try_from(query)?;
                        let _ = store().and_then(|store| {
                            store.searched(places::RecentSearch {
                                query: search.stored()?,
                                scope: search.scope,
                            })
                        });
                        return Ok(Event::Done);
                    }
                    SearchEdit::ClearRecent => store()?.clear_recent_searches()?,
                    SearchEdit::Rename { name, to } => store()?.rename_search(&name, &to)?,
                }
                Event::PlacesChanged
            }
            Task::SaveSearch { name, query } => {
                let search = Search::try_from(query)?;
                store()?.save_search(
                    places::SavedSearch {
                        name,
                        query: search.stored()?,
                        scope: search.scope,
                    },
                    None,
                )?;
                Event::PlacesChanged
            }
            Task::ForgetSearch { name } => {
                store()?.remove_search(&name)?;
                Event::PlacesChanged
            }
            Task::ClearRecents => {
                store()?.clear_recents()?;
                Event::Changed {
                    changed: changes::cleared(),
                }
            }
            Task::Settings { settings } => {
                settings::save(settings)?;
                Event::Done
            }
            Task::Remember { session } => {
                settings::remember(&session)?;
                Event::Done
            }
            Task::Change { change } => Event::Changed {
                changed: changes::submit(self.client()?, change.request()?)?,
            },
            Task::Device { paths } => {
                let device = |path: &PathBuf| {
                    if monodrive_core::sizes::needs_consent(path) {
                        return None;
                    }
                    disk::volume(path).ok()
                };
                Event::Device {
                    device: paths
                        .first()
                        .and_then(device)
                        .filter(|d| paths.iter().skip(1).all(|path| device(path) == Some(*d))),
                }
            }
            Task::Restorable { paths } => {
                let origins = self.client()?.origins(&paths)?;
                Event::Restorable {
                    paths: paths
                        .into_iter()
                        .zip(origins)
                        .filter_map(|(path, origin)| origin.map(|_| path))
                        .collect(),
                }
            }
            Task::Jobs => Event::Jobs {
                jobs: changes::jobs(self.client()?)?,
            },
            Task::Connect { host, cancel } => Event::Connected {
                server: self.servers()?.connect(&store()?, &host, &cancel)?,
            },
            Task::OpenRemote {
                source,
                path,
                purpose,
                cancel,
            } => Event::OpenedRemote {
                opened: self.servers()?.open(source, path, purpose, &cancel)?,
            },
            Task::NewRemoteFolder {
                source,
                folder,
                name,
            } => {
                let path = self.servers()?.create_folder(&source, &folder, &name)?;
                Event::RemoteChanged { source, path }
            }
            Task::RenameRemote { source, path, name } => {
                let path = self.servers()?.rename(&source, &path, &name)?;
                Event::RemoteChanged { source, path }
            }
            Task::ForgetServer { target } => {
                self.servers()?.forget(&store()?, &target)?;
                tx.post(0, Event::Disconnected { source: target });
                Event::PlacesChanged
            }
            Task::Remote {
                source,
                path,
                hidden,
                sort,
            } => {
                let say = |link, reason| {
                    let source = source.clone();
                    tx.post(
                        0,
                        Event::Link {
                            source,
                            link,
                            reason,
                        },
                    );
                };
                if !self.servers()?.connections.is_connected(&source) {
                    say(servers::Link::Connecting, "");
                }
                let (path, listing) =
                    self.servers()?
                        .list(&source, &path, hidden, sort)
                        .map_err(|error| {
                            say(servers::Link::Failed, servers::short_reason(&error));
                            String::from(error)
                        })?;
                say(servers::Link::Connected, "");
                Event::Remote { path, listing }
            }
            Task::Disconnect { source } => {
                self.servers()?.disconnect(&source);
                tx.post(0, Event::Disconnected { source });
                Event::Done
            }
        };
        Ok(result)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(dialogs) = self.dialogs.take() {
            dialogs.wait_sent(std::time::Duration::from_secs(2));
        }
    }
}
