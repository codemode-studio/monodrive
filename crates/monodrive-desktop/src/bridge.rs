//! How Blood asks `monodrive_core` for something: one blocking call, from any
//! of Blood's threads, answered with core's own types. Each module takes one
//! area's asks. Wording, sorting, grouping and sequencing belong to Blood.

mod overview;
mod worktrees;

use crate::{
    onboarding::IndexGate,
    platform,
    service::{Pending, Sender},
};
use monodrive_core::{ops, storage::Progress};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Deserialize)]
enum Ask {
    Overview { ask: overview::Ask },
    Worktrees { ask: worktrees::Ask },
}

/// Core's answer as JSON, or as a frame of bytes where JSON would be slow.
type Answer = Result<Vec<u8>, String>;

fn json(value: &impl Serialize) -> Answer {
    serde_json::to_vec(value).map_err(|e| e.to_string())
}

fn absolute(path: &Path) -> Result<&Path, String> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{}: paths must be absolute.", path.display()))
    }
}

/// What the calls of one attached desktop share.
pub(crate) struct Desk {
    replies: Sender,
    gate: Arc<IndexGate>,
    window: Arc<AtomicU64>,
    runs: Mutex<HashMap<u64, Arc<Progress>>>,
}

/// The window's request a call is part of, by the id it's dismissed with.
struct Run<'a> {
    id: u64,
    desk: &'a Desk,
    progress: Arc<Progress>,
}

impl Run<'_> {
    /// Keeps what the user is about to review, for a `Confirm` with this
    /// run's id. Only this copy is ever carried out.
    fn hold(&self, request: ops::Request) {
        self.desk.replies.hold(self.id, Pending::Operation(request));
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    pub(crate) fn new(replies: Sender, gate: Arc<IndexGate>, window: Arc<AtomicU64>) -> Self {
        Self {
            replies,
            gate,
            window,
            runs: Mutex::default(),
        }
    }

    pub(crate) fn cancel(&self, run: u64) {
        if let Some(progress) = lock(&self.runs).get(&run) {
            progress.cancel();
        }
    }

    /// `None` once the run is cancelled, whatever core answered.
    fn answer(&self, id: u64, ask: &[u8]) -> Option<Answer> {
        let progress = lock(&self.runs).get(&id)?.clone();
        if progress.is_cancelled() {
            return None;
        }
        let run = Run {
            id,
            desk: self,
            progress,
        };
        let answer = catch_unwind(AssertUnwindSafe(|| {
            match serde_json::from_slice(ask).map_err(|e| e.to_string())? {
                Ask::Overview { ask } => ask.answer(&run),
                Ask::Worktrees { ask } => ask.answer(&run),
            }
        }))
        .unwrap_or_else(|_| Err("The desktop service failed.".into()));
        (!run.progress.is_cancelled()).then_some(answer)
    }
}

static DESKS: Mutex<BTreeMap<u64, Arc<Desk>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(crate) fn open(desk: Arc<Desk>) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&DESKS).insert(id, desk);
    id
}

pub(crate) fn close(id: u64) {
    if let Some(desk) = lock(&DESKS).remove(&id) {
        for progress in lock(&desk.runs).values() {
            progress.cancel();
        }
    }
}

fn desk(id: u64) -> Option<Arc<Desk>> {
    lock(&DESKS).get(&id).cloned()
}

/// Blood's thread pool is as wide as the computer has cores, and a thread
/// stays taken while it's in a C call, as the window's is while it waits for
/// events. Without spare ones, background work would never run on a small
/// machine. The pool reads this when its first task starts.
#[unsafe(no_mangle)]
extern "C" fn monodrive_core_threads(least: u64) {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    if cores < least {
        // SAFETY: `main` calls this first, while the process has one thread.
        unsafe { std::env::set_var("BLOOD_THREADS", least.to_string()) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn monodrive_core_begin(desk_id: u64, run: u64) {
    if let Some(desk) = desk(desk_id) {
        lock(&desk.runs).insert(run, Arc::default());
    }
}

#[unsafe(no_mangle)]
extern "C" fn monodrive_core_end(desk_id: u64, run: u64) {
    if let Some(desk) = desk(desk_id) {
        lock(&desk.runs).remove(&run);
    }
}

/// Has the window look at what a lane posted.
#[unsafe(no_mangle)]
extern "C" fn monodrive_core_wake(desk_id: u64) {
    if let Some(desk) = desk(desk_id) {
        platform::wake(desk.window.load(Ordering::Acquire));
    }
}

const ANSWERED: u8 = 0;
const FAILED: u8 = 1;
const CANCELLED: u8 = 2;

/// Answers an ask and says where the answer is, for `monodrive_core_take`.
#[unsafe(no_mangle)]
unsafe extern "C" fn monodrive_core_call(
    desk_id: u64,
    run: u64,
    ask: *const u8,
    len: usize,
    answer: *mut u64,
    slots: usize,
) -> u8 {
    if ask.is_null() || answer.is_null() || slots != 2 {
        return CANCELLED;
    }
    // SAFETY: Blood lends both slices for this call only.
    let (ask, answer) = unsafe {
        (
            std::slice::from_raw_parts(ask, len),
            std::slice::from_raw_parts_mut(answer, slots),
        )
    };
    let (how, bytes) = match desk(desk_id).and_then(|desk| desk.answer(run, ask)) {
        Some(Ok(bytes)) => (ANSWERED, bytes),
        Some(Err(error)) => (FAILED, error.into_bytes()),
        None => (CANCELLED, Vec::new()),
    };
    answer[1] = bytes.len() as u64;
    answer[0] = Box::into_raw(bytes.into_boxed_slice()).cast::<u8>() as u64;
    how
}

/// Copies an answer out and frees it. Takes each answer exactly once.
#[unsafe(no_mangle)]
unsafe extern "C" fn monodrive_core_take(answer: u64, out: *mut u8, len: usize) {
    // SAFETY: `answer` and `len` are what one `monodrive_core_call` gave, and
    // Blood lends `out`, of that length, for this call only.
    let bytes =
        unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(answer as *mut u8, len)) };
    if len > 0 {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, len) };
    }
}

#[cfg(test)]
mod tests;
