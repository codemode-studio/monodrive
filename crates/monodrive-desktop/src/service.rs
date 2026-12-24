#[cfg(target_os = "linux")]
use crate::omarchy;
use crate::{
    browse::{self, Browse, Listing, Query, RemoteSource, Row, Sidebar, store},
    changes::{self, Change, Changed, Job},
    details::{self, DetailMode, Details, FolderSizeDto},
    drag,
    edits::{self, EditEvent, EditTask},
    feedback, file_icons, finder, localsend,
    media::{self, MediaState, MediaTask},
    notify, onboarding, palette_search,
    plans::{self, Plan, Review},
    platform, quick_look, servers,
    settings::{self, Settings},
    sharing, sidebar,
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
    Fingerprint(monodrive_core::ops::rename::Fingerprint),
}

#[derive(Deserialize)]
pub(crate) enum PagesTask {
    Overview {
        measure: bool,
        #[serde(skip)]
        progress: Arc<monodrive_core::storage::Progress>,
    },
    OverviewScan {
        mount: PathBuf,
        #[serde(skip)]
        progress: Arc<monodrive_core::storage::Progress>,
    },
    OverviewClean {
        path: PathBuf,
    },
    OverviewTrashRow {
        path: PathBuf,
    },
    OverviewRemoveDownload {
        path: PathBuf,
    },
    WorktreesScan {
        #[serde(default)]
        suggested: Vec<PathBuf>,
    },
    WorktreeStatus {
        path: PathBuf,
    },
    AskRemoveWorktree {
        repo: PathBuf,
        path: PathBuf,
    },
    ScanDuplicates {
        folder: PathBuf,
        smaller: bool,
        #[serde(skip)]
        progress: Arc<monodrive_core::storage::Progress>,
    },
    ReviewDuplicates {
        token: u64,
        trash: Vec<PathBuf>,
    },
    ProposeOrganize {
        folder: PathBuf,
    },
    PreviewBatch {
        paths: Vec<PathBuf>,
        rule: monodrive_core::ops::rename::Rule,
        folder: PathBuf,
    },
    SuggestBatch {
        paths: Vec<PathBuf>,
        sentence_case: bool,
    },
    ApplyBatch {
        preview_token: u64,
        paths: Vec<PathBuf>,
        rule: monodrive_core::ops::rename::Rule,
        skip_problems: bool,
    },
    ArchivePage {
        path: PathBuf,
        folder: String,
        sort: Sort,
    },
    EmptyTrashCard,
    CloudDownload {
        path: PathBuf,
    },
    CloudProgress {
        paths: Vec<PathBuf>,
    },
    CloudRemove {
        path: PathBuf,
    },
}

#[derive(Serialize)]
pub(crate) enum PagesEvent {
    Overview {
        data: storage::OverviewData,
    },
    Worktrees {
        data: storage::WorktreesData,
    },
    WorktreeStatus {
        path: String,
        detail: String,
        error: bool,
    },
    WorktreeAsk {
        ask: storage::WorktreeAsk,
    },
    DuplicatesProgress {
        items: u64,
        read: u64,
        reading: bool,
    },
    DuplicatesFound {
        data: plans::DuplicatePageData,
    },
    DuplicatesReview {
        review: plans::DupReviewData,
    },
    OrganizeProposal {
        data: plans::OrganizeData,
    },
    BatchPreview {
        preview: plans::BatchPreviewData,
    },
    BatchSuggestions {
        rows: Vec<plans::SuggestedName>,
    },
    ArchivePage {
        data: crate::archive::ArchivePageData,
    },
    EmptyTrashCard {
        data: plans::EmptyTrashData,
    },
    CloudUpdates {
        updates: Vec<changes::CloudUpdate>,
    },
}

#[derive(Deserialize)]
pub(crate) enum SearchEdit {
    Remember { query: Query },
    Rename { name: String, to: String },
    ClearRecent,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Pages {
        task: PagesTask,
    },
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
        #[serde(default)]
        terminal: Option<String>,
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
    PaletteFiles {
        query: String,
    },
    PaletteRecents,
    AddRemote {
        host: String,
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
    Icon {
        art: file_icons::Art,
        pixels: u32,
    },
    Details {
        path: PathBuf,
        mode: DetailMode,
    },
    MeasureFolder {
        path: PathBuf,
        #[serde(skip)]
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    ForgetSizes,
    PdfPage {
        path: PathBuf,
        page: u32,
        edge: u32,
    },
    OpenUrl {
        url: String,
    },
    Media {
        task: MediaTask,
    },
    Edit {
        task: EditTask,
    },
    Suggest {
        path: PathBuf,
        #[serde(default)]
        sentence_case: bool,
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
    SettingsOp {
        op: settings::SettingsTask,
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
    LocalSend {
        task: localsend::Task,
    },
    Share {
        task: sharing::Task,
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
    Pages {
        event: PagesEvent,
    },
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
    SettingsOp {
        ev: settings::SettingsEvent,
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
        paths: Vec<PathBuf>,
    },
    #[cfg(target_os = "linux")]
    PickerFolder {
        path: PathBuf,
    },
    Started {
        folder: PathBuf,
        home: PathBuf,
        settings: Settings,
        session: Option<String>,
        warning: Option<String>,
        reduce_motion: bool,
    },
    Sidebar {
        sidebar: Sidebar,
    },
    Listed {
        listing: Listing,
    },
    PaletteFiles {
        query: String,
        rows: Vec<Row>,
    },
    PaletteRecents {
        rows: Vec<Row>,
    },
    RemoteAdded {
        source: RemoteSource,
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
    #[serde(skip)]
    VideoFrame(media::VideoFrame),
    Details {
        details: Box<Details>,
    },
    FolderSize {
        size: FolderSizeDto,
    },
    Media {
        state: MediaState,
    },
    Edit {
        event: EditEvent,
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
    LocalSend {
        event: localsend::Event,
    },
    Share {
        event: sharing::Event,
    },
    Done,
    Failed {
        error: String,
    },
}

/// What every queue's worker works on together.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) sizes: Arc<monodrive_core::sizes::Sizes>,
    pub(crate) localsend: Arc<localsend::Service>,
    pub(crate) gate: Arc<onboarding::IndexGate>,
    pub(crate) updates: Arc<updates::State>,
    pub(crate) usage: Arc<usage::State>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            sizes: Arc::default(),
            localsend: Arc::default(),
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
    media: media::Controller,
}

impl Worker {
    pub(crate) fn new(shared: &Shared) -> Self {
        let mut worker = Self::default();
        worker.shared.clone_from(shared);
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

    fn run_pages(&mut self, id: u64, task: PagesTask, tx: &Sender) -> Result<Event, String> {
        let pages = |event: PagesEvent| Event::Pages { event };
        let event = match task {
            PagesTask::Overview { measure: false, .. } => pages(PagesEvent::Overview {
                data: storage::overview_page()?,
            }),
            PagesTask::Overview {
                measure: true,
                progress,
            } => {
                storage::measure_overview_page(&progress, |data| {
                    tx.post(id, pages(PagesEvent::Overview { data }));
                })?;
                Event::Done
            }
            PagesTask::OverviewScan { mount, progress } => pages(PagesEvent::Overview {
                data: storage::scan_overview_location(&mount, &progress)?,
            }),
            PagesTask::OverviewClean { path } => Event::Changed {
                changed: changes::outcome(storage::clean(&path, self.client()?)?, true),
            },
            PagesTask::OverviewTrashRow { path } => Event::Changed {
                changed: changes::outcome(
                    storage::trash_overview_scan_row(&path, self.client()?)?,
                    true,
                ),
            },
            PagesTask::OverviewRemoveDownload { path } => Event::Notice {
                message: storage::remove_overview_download(&path)?,
            },
            PagesTask::WorktreesScan { suggested } => pages(PagesEvent::Worktrees {
                data: storage::worktrees_page(&suggested)?,
            }),
            PagesTask::WorktreeStatus { path } => {
                let shown = path.display().to_string();
                match storage::worktree_status_line(&path) {
                    Ok(detail) => pages(PagesEvent::WorktreeStatus {
                        path: shown,
                        detail,
                        error: false,
                    }),
                    Err(detail) => pages(PagesEvent::WorktreeStatus {
                        path: shown,
                        detail,
                        error: true,
                    }),
                }
            }
            PagesTask::AskRemoveWorktree { repo, path } => {
                let (ask, request) = storage::ask_remove_worktree(&repo, &path);
                if let Some(request) = request {
                    tx.hold(id, Pending::Operation(request));
                }
                pages(PagesEvent::WorktreeAsk { ask })
            }
            PagesTask::ScanDuplicates {
                folder,
                smaller,
                progress,
            } => {
                let tx_read = tx.clone();
                let progress_read = progress.clone();
                let (scan, data) =
                    plans::scan_duplicates_page(&folder, smaller, &progress, || {
                        tx_read.post(
                            id,
                            Event::Pages {
                                event: PagesEvent::DuplicatesProgress {
                                    items: progress_read.items(),
                                    read: progress_read.read(),
                                    reading: true,
                                },
                            },
                        );
                    })?;
                if !data.groups.is_empty() {
                    self.scans.insert(id, scan);
                }
                pages(PagesEvent::DuplicatesFound { data })
            }
            PagesTask::ReviewDuplicates { token, trash } => {
                let scan = self.scans.get(&token).ok_or("This scan has expired.")?;
                let (review, request) = scan.review_card(&trash)?;
                tx.hold(id, Pending::Operation(request));
                pages(PagesEvent::DuplicatesReview { review })
            }
            PagesTask::ProposeOrganize { folder } => {
                let (data, request) = plans::propose_organize_page(folder)?;
                tx.hold(id, Pending::Operation(request));
                pages(PagesEvent::OrganizeProposal { data })
            }
            PagesTask::PreviewBatch {
                paths,
                rule,
                folder,
            } => {
                let (preview, fp) = plans::preview_batch_rename(&paths, &rule, &folder)?;
                tx.hold(id, Pending::Fingerprint(fp));
                pages(PagesEvent::BatchPreview { preview })
            }
            PagesTask::SuggestBatch {
                paths,
                sentence_case,
            } => pages(PagesEvent::BatchSuggestions {
                rows: plans::suggest_batch_names(&paths, sentence_case),
            }),
            PagesTask::ApplyBatch {
                preview_token,
                paths,
                rule,
                skip_problems,
            } => {
                let preview = match tx.take(preview_token) {
                    Some(Pending::Fingerprint(fp)) => Some(fp),
                    _ => None,
                };
                let request = ops::Request::RenameMany {
                    paths,
                    rule,
                    preview,
                    skip_problems,
                };
                Event::Changed {
                    changed: changes::submit(self.client()?, request)?,
                }
            }
            PagesTask::ArchivePage { path, folder, sort } => pages(PagesEvent::ArchivePage {
                data: crate::archive::list_page(&path, &folder, sort)?,
            }),
            PagesTask::EmptyTrashCard => {
                let (data, request) = plans::prepare_empty_trash_card()?;
                tx.hold(id, Pending::Operation(request));
                pages(PagesEvent::EmptyTrashCard { data })
            }
            PagesTask::CloudDownload { path } => {
                let update = changes::cloud_download(&path);
                if update.state == "done"
                    && let Some(parent) = path.parent()
                {
                    tx.post(
                        0,
                        Event::FolderChanged {
                            path: parent.to_path_buf(),
                        },
                    );
                }
                pages(PagesEvent::CloudUpdates {
                    updates: vec![update],
                })
            }
            PagesTask::CloudProgress { paths } => {
                let updates = changes::cloud_progress(&paths);
                let mut refreshed = std::collections::HashSet::new();
                for (path, update) in paths.iter().zip(&updates) {
                    if update.state == "done"
                        && let Some(parent) = path.parent()
                        && refreshed.insert(parent.to_path_buf())
                    {
                        tx.post(
                            0,
                            Event::FolderChanged {
                                path: parent.to_path_buf(),
                            },
                        );
                    }
                }
                pages(PagesEvent::CloudUpdates { updates })
            }
            PagesTask::CloudRemove { path } => {
                let message = changes::cloud_remove(&path)?;
                if let Some(parent) = path.parent() {
                    tx.post(
                        0,
                        Event::FolderChanged {
                            path: parent.to_path_buf(),
                        },
                    );
                }
                Event::Notice { message }
            }
        };
        Ok(event)
    }

    pub(crate) fn run(&mut self, id: u64, task: Task, tx: &Sender) -> Result<Event, String> {
        let result = match task {
            Task::Pages { task } => self.run_pages(id, task, tx)?,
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
                    Ok(instance) => {
                        self.instance = instance;
                        #[cfg(target_os = "macos")]
                        if let Ok(saved) = settings::load() {
                            crate::app_icon::apply(crate::app_icon::chosen(&saved), true);
                        }
                    }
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
                self.shared.localsend.follow_settings(&settings, tx);
                Event::Started {
                    folder,
                    home,
                    settings,
                    session,
                    warning,
                    reduce_motion: platform::reduce_motion(),
                }
            }
            #[cfg(target_os = "linux")]
            Task::PickList {
                browse,
                picker,
                filter,
            } => {
                let folders = self.dialogs.as_ref().is_some_and(|d| d.is_folders(picker));
                let pattern = self.dialogs.as_ref().and_then(|d| d.filter(picker, filter));
                let dims = |entry: &monodrive_core::entries::Entry| {
                    if entry.kind == monodrive_core::entries::Kind::Dir {
                        false
                    } else if folders {
                        true
                    } else {
                        pattern
                            .as_ref()
                            .is_some_and(|pattern| !pattern.takes(&entry.name))
                    }
                };
                match browse.list_dimmed(Some(&dims))? {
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
                    if path.is_dir() {
                        return Ok(Event::PickerFolder { path });
                    }
                    if replace.as_ref() != Some(&path) && std::fs::symlink_metadata(&path).is_ok() {
                        return Ok(Event::Overwrite { paths: vec![path] });
                    }
                    paths = vec![path];
                } else if let [folder] = paths.as_slice()
                    && let Some(targets) = dialogs.save_files_targets(picker, folder)
                {
                    let taken: Vec<PathBuf> = targets
                        .into_iter()
                        .filter(|p| std::fs::symlink_metadata(p).is_ok())
                        .collect();
                    if !taken.is_empty() && replace.as_ref() != Some(folder) {
                        return Ok(Event::Overwrite { paths: taken });
                    }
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
                Event::Pages {
                    event: PagesEvent::Worktrees {
                        data: storage::worktrees_page(&[])?,
                    },
                }
            }
            Task::Register { path } => {
                storage::register(&path)?;
                Event::Pages {
                    event: PagesEvent::Worktrees {
                        data: storage::worktrees_page(&[])?,
                    },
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
            Task::Terminal { path, terminal } => {
                platform::terminal(&path, terminal.as_deref())?;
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
                    Pending::Fingerprint(_) => {
                        return Err("This review has expired.".into());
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
                    let sizes = self.shared.sizes.clone();
                    if let Ok(watch) = disk::watch_folder(&dir, move || {
                        sizes.invalidate(&path);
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
            Task::PaletteFiles { query } => {
                let rows = palette_search::palette_files(self.shared.gate.running(), &query);
                Event::PaletteFiles { query, rows }
            }
            Task::PaletteRecents => Event::PaletteRecents {
                rows: palette_search::palette_recents()?,
            },
            Task::AddRemote { host } => {
                let source = palette_search::add_remote(&host)?;
                tx.post(0, Event::PlacesChanged);
                Event::RemoteAdded { source }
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
            Task::PdfPage { path, page, edge } => {
                // The window counts pages from 0.
                Event::Picture(details::pdf_page(&path, page + 1, edge))
            }
            Task::Icon { art, pixels } => Event::Picture(file_icons::render(&art, pixels)),
            Task::Details { path, mode } => Event::Details {
                details: Box::new(details::read(&path, mode, &self.shared.sizes)?),
            },
            Task::MeasureFolder { path, cancel } => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(Event::Done);
                }
                let real = paths::canonical(&path).unwrap_or(path);
                let size = monodrive_core::sizes::measure(&real, &cancel, None)?;
                if cancel.load(std::sync::atomic::Ordering::Relaxed) || !size.complete {
                    return Ok(Event::Done);
                }
                Event::FolderSize {
                    size: FolderSizeDto::from(size),
                }
            }
            Task::ForgetSizes => {
                self.shared.sizes.invalidate(std::path::Path::new("/"));
                Event::Done
            }
            Task::OpenUrl { url } => {
                details::open_url(&url)?;
                Event::Done
            }
            Task::Media { task } => self.media.handle(task, tx)?,
            Task::Edit { task } => match task {
                EditTask::Open { path } => Event::Edit {
                    event: edits::open(&path)?,
                },
                EditTask::Render {
                    path,
                    steps,
                    max_edge,
                } => {
                    let core_steps: Vec<_> = steps.into_iter().map(Into::into).collect();
                    Event::Picture(Some(edits::render_picture(&path, &core_steps, max_edge)?))
                }
                EditTask::SavePicture {
                    path,
                    opened,
                    steps,
                    save,
                } => {
                    let core_steps: Vec<_> = steps.into_iter().map(Into::into).collect();
                    Event::Edit {
                        event: edits::save_picture(
                            self.client()?,
                            &path,
                            &opened,
                            &core_steps,
                            save,
                        )?,
                    }
                }
                EditTask::SaveMedia {
                    path,
                    opened,
                    clips,
                    audio_only,
                    save,
                    cancel,
                } => {
                    let core_clips: Vec<_> = clips.into_iter().map(Into::into).collect();
                    Event::Edit {
                        event: edits::save_media(
                            self.client()?,
                            &path,
                            &opened,
                            &core_clips,
                            audio_only,
                            save,
                            &cancel,
                        )?,
                    }
                }
                EditTask::SaveFrame {
                    path,
                    opened,
                    seconds,
                } => Event::Edit {
                    event: edits::save_frame(self.client()?, &path, &opened, seconds)?,
                },
                EditTask::FreezeFrame {
                    path,
                    seconds,
                    turns,
                } => Event::Picture(Some(edits::freeze_frame(&path, seconds, turns)?)),
                EditTask::Filmstrip {
                    path,
                    count,
                    height,
                } => Event::Picture(Some(edits::filmstrip(&path, count, height)?)),
            },
            Task::Suggest {
                path,
                sentence_case,
            } => Event::Suggested {
                name: naming::suggest(
                    &path,
                    if sentence_case {
                        naming::Style::Sentence
                    } else {
                        naming::Style::Hyphens
                    },
                )?,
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
                #[cfg(target_os = "macos")]
                let shown = settings::load()
                    .ok()
                    .map(|was| crate::app_icon::chosen(&was));
                settings::save(settings)?;
                #[cfg(target_os = "macos")]
                if let Ok(saved) = settings::load() {
                    let icon = crate::app_icon::chosen(&saved);
                    if shown.is_none_or(|was| was != icon) {
                        crate::app_icon::apply(icon, false);
                    }
                }
                if let Ok(saved) = settings::load()
                    && self.shared.localsend.follow_settings(&saved, tx)
                {
                    tx.post(0, Event::PlacesChanged);
                }
                Event::Done
            }
            Task::SettingsOp { op } => settings::run(op)?,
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
            Task::LocalSend { task } => self.shared.localsend.run(task, tx)?,
            Task::Share { task } => sharing::run(task, tx)?,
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
