use crate::localsend;
use crate::service::{Event, PagesTask, Request, Sender, Shared, Task, Worker};
use monodrive_core::{servers::Cancel, storage::Progress};
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Serialize)]
struct Reply {
    id: u64,
    event: Event,
}

fn encode(id: u64, event: Event) -> Vec<u8> {
    // Pixel frames use tag 0 (picture) or tag 2 (video frame), little-endian ID/window, width, height and RGBA8.
    if let Event::Picture(bitmap) = event {
        let (w, h, rgba) = bitmap
            .map(|p| (p.width, p.height, p.rgba))
            .unwrap_or_default();
        let mut frame = Vec::with_capacity(17 + rgba.len());
        frame.push(0);
        frame.extend_from_slice(&id.to_le_bytes());
        frame.extend_from_slice(&w.to_le_bytes());
        frame.extend_from_slice(&h.to_le_bytes());
        frame.extend_from_slice(&rgba);
        frame
    } else if let Event::VideoFrame(vf) = event {
        let mut frame = Vec::with_capacity(17 + vf.rgba.len());
        frame.push(2);
        frame.extend_from_slice(&vf.window.to_le_bytes());
        frame.extend_from_slice(&vf.width.to_le_bytes());
        frame.extend_from_slice(&vf.height.to_le_bytes());
        frame.extend_from_slice(&vf.rgba);
        frame
    } else if let Event::Listed { listing } = &event
        && let Some(frame) = listing.frame(id)
    {
        frame
    } else {
        serde_json::to_vec(&Reply { id, event }).unwrap_or_else(|_| {
            format!(
                r#"{{"id":{id},"event":{{"Failed":{{"error":"Couldn’t encode the reply."}}}}}}"#
            )
            .into_bytes()
        })
    }
}

struct Queue {
    submit: mpsc::Sender<Request>,
    thread: thread::JoinHandle<()>,
}

impl Queue {
    fn open(name: &str, replies: Sender, shared: &Shared) -> io::Result<Self> {
        let (submit, requests) = mpsc::channel::<Request>();
        let shared = shared.clone();
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let mut worker = Worker::new(&shared);
            for request in requests {
                let event = catch_unwind(AssertUnwindSafe(|| {
                    worker.run(request.id, request.task, &replies)
                }))
                .unwrap_or_else(|_| Err("The desktop service failed.".into()))
                .unwrap_or_else(|error| Event::Failed { error });
                replies.post(request.id, event);
            }
        })?;
        Ok(Self { submit, thread })
    }
}

enum Cancellation {
    Scan(Weak<Progress>),
    Connect(Weak<Cancel>),
    Fetch(Weak<AtomicBool>),
}

impl Cancellation {
    fn active(&self) -> bool {
        match self {
            Self::Scan(scan) => scan.strong_count() > 0,
            Self::Connect(mount) => mount.strong_count() > 0,
            Self::Fetch(flag) => flag.strong_count() > 0,
        }
    }
    fn cancel(&self) {
        match self {
            Self::Scan(scan) => {
                if let Some(scan) = scan.upgrade() {
                    scan.cancel();
                }
            }
            Self::Connect(mount) => {
                if let Some(mount) = mount.upgrade() {
                    mount.cancel();
                }
            }
            Self::Fetch(flag) => {
                if let Some(flag) = flag.upgrade() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

struct Desktop {
    browse: Queue,
    search: Queue,
    preview: Queue,
    pictures: Queue,
    media: Queue,
    sizes: Queue,
    icons: Queue,
    operations: Queue,
    network: Queue,
    launcher: Queue,
    analysis: Queue,
    localsend: Arc<localsend::Service>,
    replies: mpsc::Receiver<Vec<u8>>,
    pending: Option<Vec<u8>>,
    running: HashMap<u64, Cancellation>,
    window: Arc<AtomicU64>,
}

impl Desktop {
    fn open() -> io::Result<Self> {
        let window = Arc::new(AtomicU64::new(0));
        let (tx, replies) = mpsc::channel();
        let wake = window.clone();
        let sender = Sender::new(move |id, event| {
            if tx.send(encode(id, event)).is_err() {
                return;
            }
            let host = wake.load(Ordering::Acquire);
            if host != 0 {
                const EV_TICK: u64 = 1;
                crate::platform::post_event(host, EV_TICK, 0, 0);
            }
        });
        crate::drag::listen(Some(sender.clone()));
        let shared = Shared::default();
        Ok(Self {
            browse: Queue::open("folders", sender.clone(), &shared)?,
            search: Queue::open("search", sender.clone(), &shared)?,
            pictures: Queue::open("pictures", sender.clone(), &shared)?,
            icons: Queue::open("icons", sender.clone(), &shared)?,
            preview: Queue::open("preview", sender.clone(), &shared)?,
            media: Queue::open("media", sender.clone(), &shared)?,
            sizes: Queue::open("sizes", sender.clone(), &shared)?,
            operations: Queue::open("operations", sender.clone(), &shared)?,
            analysis: Queue::open("analysis", sender.clone(), &shared)?,
            launcher: Queue::open("launch", sender.clone(), &shared)?,
            network: Queue::open("servers", sender, &shared)?,
            localsend: Arc::clone(&shared.localsend),
            replies,
            pending: None,
            running: HashMap::new(),
            window,
        })
    }

    fn send(&mut self, request: Request) -> bool {
        let cancel = match &request.task {
            Task::FindDuplicates { progress, .. }
            | Task::Overview {
                measure: true,
                progress,
            }
            | Task::Pages {
                task:
                    PagesTask::Overview {
                        measure: true,
                        progress,
                    }
                    | PagesTask::OverviewScan { progress, .. }
                    | PagesTask::ScanDuplicates { progress, .. },
            } => Some(Cancellation::Scan(Arc::downgrade(progress))),
            Task::Connect { cancel, .. } => Some(Cancellation::Connect(Arc::downgrade(cancel))),
            Task::OpenRemote { cancel, .. }
            | Task::Search { cancel, .. }
            | Task::MeasureFolder { cancel, .. }
            | Task::Edit {
                task: crate::edits::EditTask::SaveMedia { cancel, .. },
            } => Some(Cancellation::Fetch(Arc::downgrade(cancel))),
            Task::Dismiss { token } => {
                if let Some(request) = self.running.remove(token) {
                    request.cancel();
                }
                None
            }
            _ => None,
        };
        if let Some(cancel) = cancel {
            self.running.retain(|_, request| request.active());
            self.running.insert(request.id, cancel);
        }
        let queue = match &request.task {
            Task::Observe { .. }
            | Task::Show { .. }
            | Task::List { .. }
            | Task::Device { .. }
            | Task::Resolve { .. }
            | Task::Go { .. }
            | Task::Complete { .. }
            | Task::PaletteRecents
            | Task::Sidebar => &self.browse,
            Task::Handlers { .. }
            | Task::OpenWith { .. }
            | Task::MakeDefault { .. }
            | Task::Open { .. }
            | Task::OpenUrl { .. }
            | Task::Reveal { .. }
            | Task::Terminal { .. }
            | Task::Share { .. }
            | Task::Finder { .. }
            | Task::Feedback { .. }
            | Task::QuickLook { .. }
            | Task::Updates {
                task: crate::updates::Task::Restart | crate::updates::Task::OpenUrl { .. },
            }
            | Task::Onboarding {
                task:
                    crate::onboarding::Task::OpenPrivacySettings | crate::onboarding::Task::Relaunch,
            }
            | Task::Notify {
                task:
                    crate::notify::Task::Post { .. }
                    | crate::notify::Task::Dismiss { .. }
                    | crate::notify::Task::OpenSettings
                    | crate::notify::Task::Status,
            }
            | Task::LocalSend {
                task:
                    localsend::Task::ChooseFiles { .. }
                    | localsend::Task::ChooseFolder
                    | localsend::Task::ReadPicture { .. },
            } => &self.launcher,
            Task::SettingsOp { op } if op.is_picture() => &self.pictures,
            Task::SettingsOp { .. } => &self.launcher,
            Task::Picture { .. }
            | Task::PdfPage { .. }
            | Task::Edit {
                task:
                    crate::edits::EditTask::Render { .. }
                    | crate::edits::EditTask::FreezeFrame { .. }
                    | crate::edits::EditTask::Filmstrip { .. },
            } => &self.pictures,
            Task::Icon { .. } => &self.icons,
            Task::Media { .. } => &self.media,
            Task::MeasureFolder { .. } | Task::ForgetSizes => &self.sizes,
            Task::ReadArchive { .. }
            | Task::Details { .. }
            | Task::Edit {
                task: crate::edits::EditTask::Open { .. },
            }
            | Task::Suggest { .. }
            | Task::Pages {
                task:
                    PagesTask::ArchivePage { .. }
                    | PagesTask::PreviewBatch { .. }
                    | PagesTask::SuggestBatch { .. },
            } => &self.preview,
            Task::Search { .. } | Task::PaletteFiles { .. } | Task::Onboarding { .. } => {
                &self.search
            }
            Task::Overview { .. }
            | Task::Cleanup { .. }
            | Task::Worktrees
            | Task::ForgetRepo { .. }
            | Task::Register { .. }
            | Task::Plan { .. }
            | Task::FindDuplicates { .. }
            | Task::ReviewCopies { .. }
            | Task::Dismiss { .. }
            | Task::Notify {
                task: crate::notify::Task::CheckStorage,
            }
            | Task::Pages {
                task:
                    PagesTask::Overview { .. }
                    | PagesTask::OverviewScan { .. }
                    | PagesTask::WorktreesScan { .. }
                    | PagesTask::WorktreeStatus { .. }
                    | PagesTask::AskRemoveWorktree { .. }
                    | PagesTask::ScanDuplicates { .. }
                    | PagesTask::ReviewDuplicates { .. }
                    | PagesTask::ProposeOrganize { .. }
                    | PagesTask::EmptyTrashCard,
            } => &self.analysis,
            Task::Pages {
                task:
                    PagesTask::CloudDownload { .. }
                    | PagesTask::CloudProgress { .. }
                    | PagesTask::CloudRemove { .. }
                    | PagesTask::OverviewRemoveDownload { .. },
            } => &self.launcher,
            Task::Connect { .. }
            | Task::Remote { .. }
            | Task::Disconnect { .. }
            | Task::NewRemoteFolder { .. }
            | Task::RenameRemote { .. }
            | Task::OpenRemote { .. }
            | Task::AddRemote { .. }
            | Task::ForgetServer { .. }
            | Task::Updates { .. } => &self.network,
            _ => &self.operations,
        };
        queue.submit.send(request).is_ok()
    }

    fn receive(&mut self, out: &mut [u8], wait: bool, window: u64) -> usize {
        if self.pending.is_none() {
            self.pending = if wait {
                self.replies.recv().ok()
            } else {
                self.window.store(window, Ordering::Release);
                self.replies.try_recv().ok()
            };
        }
        let Some(bytes) = self.pending.as_ref() else {
            return 0;
        };
        let size = bytes.len();
        if size <= out.len() {
            out[..size].copy_from_slice(bytes);
            self.pending = None;
        }
        size
    }

    fn close(self) {
        self.localsend.shutdown();
        for request in self.running.values() {
            request.cancel();
        }
        crate::drag::listen(None);
        self.window.store(0, Ordering::Release);
        for queue in [
            self.operations,
            self.search,
            self.network,
            self.launcher,
            self.media,
        ] {
            drop(queue.submit);
            let _ = queue.thread.join();
        }
    }
}

thread_local! {
    static DESKTOP: RefCell<Option<Desktop>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
extern "C" fn monodrive_attach() -> u8 {
    let Ok(desktop) = Desktop::open() else {
        return 0;
    };
    DESKTOP.set(Some(desktop));
    1
}

#[unsafe(no_mangle)]
extern "C" fn monodrive_detach() {
    if let Some(desktop) = DESKTOP.take() {
        desktop.close();
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn monodrive_send(bytes: *const u8, len: usize) -> u8 {
    if bytes.is_null() {
        return 0;
    }
    // Blood lends an immutable [u8] for this call only. Deserialization owns the request.
    let input = unsafe { std::slice::from_raw_parts(bytes, len) };
    let request = match serde_json::from_slice(input) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("monodrive: invalid request: {error}");
            return 0;
        }
    };
    u8::from(DESKTOP.with_borrow_mut(|d| d.as_mut().is_some_and(|desktop| desktop.send(request))))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn monodrive_receive(bytes: *mut u8, len: usize, wait: u8, window: u64) -> usize {
    if bytes.is_null() {
        return 0;
    }
    // Blood lends an exclusive, initialized [u8]. A larger return value requests a retry.
    let out = unsafe { std::slice::from_raw_parts_mut(bytes, len) };
    DESKTOP.with_borrow_mut(|d| {
        d.as_mut()
            .map_or(0, |desktop| desktop.receive(out, wait != 0, window))
    })
}
