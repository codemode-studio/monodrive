use crate::{
    bridge::plans,
    browse::store,
    changes::{self, Change, Changed, Job},
    details::{self, DetailMode, Details, FolderSizeDto},
    drag,
    edits::{self, EditEvent, EditTask},
    feedback, file_icons, finder, localsend,
    media::{self, MediaState, MediaTask},
    notify, onboarding, platform, quick_look,
    settings::{self, Settings},
    sharing, storage,
};
use monodrive_core::{
    archives, cloud, disk, info, naming, ops, paths,
    reveal::{self, Asker},
    storage::{Duplicates, Report},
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

    pub(crate) fn hold(&self, id: u64, request: Pending) {
        self.reviews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, request);
    }

    pub(crate) fn take(&self, id: u64) -> Option<Pending> {
        self.reviews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }

    pub(crate) fn duplicates(&self, id: u64) -> Option<Arc<Duplicates>> {
        let reviews = self.reviews.lock().unwrap_or_else(|e| e.into_inner());
        match reviews.get(&id)? {
            Pending::Duplicates(found) => Some(Arc::clone(found)),
            Pending::Operation(_) | Pending::Met(_) => None,
        }
    }
}

pub(crate) enum Pending {
    Operation(ops::Request),
    Met(Report),
    Duplicates(Arc<Duplicates>),
}

#[derive(Deserialize)]
pub(crate) enum PagesTask {
    OverviewClean { path: PathBuf },
    OverviewTrashRow { path: PathBuf },
    OverviewRemoveDownload { path: PathBuf },
    CloudDownload { path: PathBuf },
    CloudProgress { paths: Vec<PathBuf> },
    CloudRemove { path: PathBuf },
}

#[derive(Serialize)]
pub(crate) enum PagesEvent {
    DuplicatesProgress { items: u64, read: u64 },
    CloudUpdates { updates: Vec<changes::CloudUpdate> },
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Pages {
        task: PagesTask,
    },
    Notify {
        task: notify::Task,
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
    ForgetRepo {
        path: PathBuf,
    },
    Register {
        path: PathBuf,
    },
    Open {
        path: PathBuf,
    },
    Resolve {
        path: PathBuf,
        tab: bool,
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
    Confirm {
        token: u64,
        #[serde(default)]
        folders: Vec<PathBuf>,
        #[serde(default)]
        skip_problems: bool,
    },
    Dismiss {
        token: u64,
    },
    Start {
        folder: String,
        chooser: bool,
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
    SettingsOp {
        op: settings::PictureTask,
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
pub(crate) enum UpdateProgress {
    Progress { fraction: f32 },
}

#[derive(Serialize)]
pub(crate) enum Event {
    Pages {
        event: PagesEvent,
    },
    Updates {
        event: UpdateProgress,
    },
    Onboarding {
        event: onboarding::Event,
    },
    Notify {
        event: notify::Event,
    },
    Finder {
        event: finder::Event,
    },
    #[cfg(target_os = "linux")]
    OmarchyChanged,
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
    Resolved {
        path: PathBuf,
        kind: OpenKind,
        tab: bool,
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
    FolderChanged {
        path: PathBuf,
    },
    PlacesChanged,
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
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            sizes: Arc::default(),
            localsend: Arc::default(),
            gate: onboarding::IndexGate::system(),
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
    client: Option<ops::Client>,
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

    fn watch(&mut self, tx: &Sender) {
        let appearance = tx.clone();
        self.appearance = platform::appearance::watch(move |light| {
            appearance.post(0, Event::Appearance { light });
        })
        .ok();
        #[cfg(target_os = "linux")]
        {
            let desktop = tx.clone();
            self.omarchy = monodrive_core::omarchy::watch(move || {
                desktop.post(0, Event::OmarchyChanged);
            });
            if self.omarchy.is_some() {
                tx.post(0, Event::OmarchyChanged);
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

    fn run_pages(&mut self, task: PagesTask, tx: &Sender) -> Result<Event, String> {
        let pages = |event: PagesEvent| Event::Pages { event };
        let event = match task {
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

    pub(crate) fn run(&mut self, task: Task, tx: &Sender) -> Result<Event, String> {
        let result = match task {
            Task::Pages { task } => self.run_pages(task, tx)?,
            Task::Notify { task } => notify::run(task, &self.shared.gate)?,
            Task::Finder { task } => finder::run(task),
            Task::Feedback { task } => {
                feedback::run(task);
                Event::Done
            }
            Task::QuickLook { task } => {
                quick_look::run(task);
                Event::Done
            }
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
            Task::ForgetRepo { path } => {
                store()?.forget_repository(&path)?;
                Event::Done
            }
            Task::Register { path } => {
                storage::register(&path)?;
                Event::Done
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
            Task::Confirm {
                token,
                folders,
                skip_problems,
            } => {
                let Some(Pending::Operation(mut request)) = tx.take(token) else {
                    return Err("This review has expired.".into());
                };
                plans::settle(&mut request, &folders, skip_problems)?;
                Event::Changed {
                    changed: changes::submit(self.client()?, request)?,
                }
            }
            Task::Dismiss { token } => {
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
            Task::SettingsOp { op } => settings::run_picture(op),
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
