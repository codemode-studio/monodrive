//! LocalSend for every window: the receiver, the look for devices nearby and
//! the sends under way, which `monodrive_core::localsend` runs. What they say
//! waits for `Next`; what the windows show of it is Blood's.

use super::{Answer, Run, json, lock};
use monodrive_core::localsend::{
    Cancel, Device, Event, Identity, Kind, Messages, Nearby, Offer, Outgoing, Progress, Receiver,
    SendError, Unstarted, Update, spawn_send,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct State {
    tell: mpsc::Sender<Heard>,
    heard: Mutex<mpsc::Receiver<Heard>>,
    identity: Mutex<Option<Arc<Identity>>>,
    receiving: Arc<Receiving>,
    nearby: Arc<Mutex<Option<Nearby>>>,
    sends: Arc<Mutex<HashMap<u64, Cancel>>>,
    /// The picture last read off the clipboard, by its file's name.
    picture: Mutex<Option<(String, Vec<u8>)>>,
}

#[derive(Default)]
struct Receiving {
    /// Which start or stop is the latest, so an older one gives way.
    generation: AtomicU64,
    /// Held while one receiver stops and the next starts, so a new one never
    /// starts while an old one keeps the port.
    turning: Mutex<()>,
    live: Mutex<Option<Receiver>>,
    folder: Mutex<PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        let (tell, heard) = mpsc::channel();
        Self {
            tell,
            heard: Mutex::new(heard),
            identity: Mutex::default(),
            receiving: Arc::default(),
            nearby: Arc::default(),
            sends: Arc::default(),
            picture: Mutex::default(),
        }
    }
}

#[derive(Deserialize)]
pub(super) enum Ask {
    /// The name other devices see, once this computer's key is read or made.
    Alias,
    /// Starts receiving once the receiver before has let go of its port.
    Receive {
        generation: u64,
        folder: PathBuf,
        pin: Option<String>,
    },
    StopReceiving {
        generation: u64,
    },
    /// Where the next accepted offer goes.
    SaveTo {
        folder: PathBuf,
    },
    /// Tells devices nearby this computer is here.
    Announce,
    Answer {
        id: String,
        accept: bool,
    },
    CancelReceive {
        id: String,
    },
    Look,
    StopLooking,
    Scan,
    Send {
        key: u64,
        device: Device,
        outgoing: Sending,
        pin: Option<String>,
    },
    CancelSend {
        key: u64,
    },
    Messages,
    KeepMessage {
        from: String,
        text: String,
    },
    ForgetMessage {
        at: u64,
    },
    ClearMessages,
    /// Keeps the picture on the clipboard to send, and says its name and size.
    ReadPicture,
    /// Waits for what happens next.
    Next,
    Shutdown,
}

#[derive(Deserialize)]
pub(super) enum Sending {
    Files { paths: Vec<PathBuf> },
    Text { text: String },
    Picture {},
}

#[derive(Serialize)]
enum Heard {
    /// LocalSend is shutting down.
    Woken,
    Receiving {
        generation: u64,
        now: Now,
    },
    Offered {
        generation: u64,
        offer: Offered,
    },
    Withdrawn {
        generation: u64,
        id: String,
    },
    Started {
        generation: u64,
        id: String,
        from: String,
        bytes: u64,
    },
    Progress {
        generation: u64,
        id: String,
        done: u64,
        total: u64,
    },
    Ended {
        generation: u64,
        id: String,
        from: String,
        received: Vec<String>,
        failed: Vec<(String, String)>,
        cancelled: bool,
    },
    Nearby {
        devices: Vec<Device>,
        scanning: bool,
    },
    Waiting {
        key: u64,
    },
    Sending {
        key: u64,
        sent: u64,
        total: u64,
    },
    Sent {
        key: u64,
        declined: usize,
    },
    PinWanted {
        key: u64,
        wrong: bool,
    },
    SendCancelled {
        key: u64,
    },
    Unsent {
        key: u64,
        why: String,
    },
}

#[derive(Serialize)]
enum Now {
    On { port: u16 },
    Elsewhere,
    Failed { error: String },
}

#[derive(Serialize)]
struct Offered {
    id: String,
    from: String,
    kind: Kind,
    model: Option<String>,
    files: Vec<OfferedFile>,
    bytes: u64,
    text: Option<String>,
}

#[derive(Serialize)]
struct OfferedFile {
    name: String,
    bytes: u64,
}

#[derive(Serialize)]
struct Picture {
    name: String,
    bytes: usize,
}

impl From<Offer> for Offered {
    fn from(offer: Offer) -> Self {
        let files = offer.files.into_iter();
        Self {
            id: offer.id,
            from: offer.from,
            kind: offer.kind,
            model: offer.model,
            files: files
                .map(|(name, bytes)| OfferedFile { name, bytes })
                .collect(),
            bytes: offer.bytes,
            text: offer.text,
        }
    }
}

/// What a receiver says, or `None` for a device it saw.
fn received(generation: u64, event: Event) -> Result<Heard, Device> {
    Ok(match event {
        Event::Seen(device) => return Err(device),
        Event::Offer(offer) => Heard::Offered {
            generation,
            offer: offer.into(),
        },
        Event::Withdrawn(id) => Heard::Withdrawn { generation, id },
        Event::Started {
            id, from, bytes, ..
        } => Heard::Started {
            generation,
            id,
            from,
            bytes,
        },
        Event::Progress { id, done, total } => Heard::Progress {
            generation,
            id,
            done,
            total,
        },
        Event::Ended { id, ended } => Heard::Ended {
            generation,
            id,
            from: ended.from,
            received: ended
                .received
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            failed: ended.failed,
            cancelled: ended.cancelled,
        },
        Event::Stopped(error) => Heard::Receiving {
            generation,
            now: Now::Failed { error },
        },
    })
}

fn sending(key: u64, to: &str, update: Update) -> Heard {
    match update {
        Update::Progress(Progress::Waiting) => Heard::Waiting { key },
        Update::Progress(Progress::Sending { sent, total }) => Heard::Sending { key, sent, total },
        Update::Done(Ok(sent)) => Heard::Sent {
            key,
            declined: sent.declined,
        },
        Update::Done(Err(SendError::Pin { wrong })) => Heard::PinWanted { key, wrong },
        Update::Done(Err(SendError::Cancelled)) => Heard::SendCancelled { key },
        Update::Done(Err(why)) => Heard::Unsent {
            key,
            why: why.says(to),
        },
    }
}

impl Receiving {
    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }

    /// Stops the receiver before, and with `start` puts another in its place.
    /// Both wait on ports, so a thread of its own runs this.
    fn turn(
        self: Arc<Self>,
        generation: u64,
        start: impl FnOnce() -> Option<Receiver> + Send + 'static,
    ) {
        self.generation.store(generation, Ordering::Release);
        std::thread::spawn(move || {
            let _turning = lock(&self.turning);
            let before = lock(&self.live).take();
            if let Some(before) = before {
                before.stop();
            }
            if !self.is_current(generation) {
                return;
            }
            let Some(started) = start() else { return };
            started.save_to(lock(&self.folder).clone());
            let mut live = lock(&self.live);
            if self.is_current(generation) {
                *live = Some(started);
            } else {
                drop(live);
                started.stop();
            }
        });
    }
}

impl State {
    fn identity(&self) -> Result<Arc<Identity>, String> {
        let mut identity = lock(&self.identity);
        if let Some(known) = &*identity {
            return Ok(known.clone());
        }
        let read = Arc::new(Identity::user()?);
        *identity = Some(read.clone());
        Ok(read)
    }

    fn receive(&self, generation: u64, pin: Option<String>) -> Result<(), String> {
        let (identity, tell) = (self.identity()?, self.tell.clone());
        let (receiving, nearby) = (self.receiving.clone(), self.nearby.clone());
        self.receiving.clone().turn(generation, move || {
            let folder = lock(&receiving.folder).clone();
            let says = tell.clone();
            let started = Receiver::start(identity, folder, pin, move |event| {
                match received(generation, event) {
                    Ok(heard) => {
                        let _ = says.send(heard);
                    }
                    Err(device) => {
                        if let Some(nearby) = &*lock(&nearby) {
                            nearby.add(device);
                        }
                    }
                }
            });
            let (receiver, now) = match started {
                Ok(receiver) => {
                    let port = receiver.port();
                    (Some(receiver), Now::On { port })
                }
                Err(Unstarted::Elsewhere) => (None, Now::Elsewhere),
                Err(Unstarted::Failed(error)) => (None, Now::Failed { error }),
            };
            let _ = tell.send(Heard::Receiving { generation, now });
            receiver
        });
        Ok(())
    }

    fn look(&self) -> Result<(), String> {
        let (identity, tell) = (self.identity()?, self.tell.clone());
        let mut nearby = lock(&self.nearby);
        if nearby.is_none() {
            *nearby = Some(Nearby::start(identity, move |devices, scanning| {
                let devices = devices.to_vec();
                let _ = tell.send(Heard::Nearby { devices, scanning });
            }));
        }
        Ok(())
    }

    fn send(
        &self,
        key: u64,
        device: Device,
        outgoing: Sending,
        pin: Option<String>,
    ) -> Result<(), String> {
        let outgoing = match outgoing {
            Sending::Files { paths } => Outgoing::Files(paths),
            Sending::Text { text } => Outgoing::Text(text),
            Sending::Picture {} => {
                let picture = lock(&self.picture).clone();
                let (name, bytes) = picture.ok_or("That picture isn't copied anymore.")?;
                Outgoing::Bytes { name, bytes }
            }
        };
        let (identity, tell) = (self.identity()?, self.tell.clone());
        let (cancel, to) = (Cancel::new(), device.alias.clone());
        lock(&self.sends).insert(key, cancel.clone());
        let sends = self.sends.clone();
        spawn_send(identity, device, outgoing, pin, cancel, move |update| {
            if matches!(update, Update::Done(_)) {
                lock(&sends).remove(&key);
            }
            let _ = tell.send(sending(key, &to, update));
        });
        Ok(())
    }

    fn read_picture(&self) -> Option<Picture> {
        let read = crate::clipboard_picture::read().map(|(extension, bytes)| {
            let at = chrono::Local::now().format("%Y-%m-%d at %H.%M.%S");
            (format!("Clipboard {at}.{extension}"), bytes)
        });
        let shown = read.as_ref().map(|(name, bytes)| Picture {
            name: name.clone(),
            bytes: bytes.len(),
        });
        *lock(&self.picture) = read;
        shown
    }

    pub(super) fn shutdown(&self) {
        self.receiving.generation.store(u64::MAX, Ordering::Release);
        drop(lock(&self.receiving.live).take());
        drop(lock(&self.nearby).take());
        for (_, cancel) in lock(&self.sends).drain() {
            cancel.cancel();
        }
        let _ = self.tell.send(Heard::Woken);
    }
}

fn messages() -> Result<Messages, String> {
    Messages::user().ok_or_else(|| "Couldn't locate Monodrive's data folder.".into())
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        let state = &run.desk.localsend;
        match self {
            Self::Alias => return json(&state.identity()?.alias),
            Self::Messages => return json(&messages()?.list()?),
            Self::KeepMessage { from, text } => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let at = now.map_or(0, |now| now.as_millis() as u64);
                return json(&messages()?.add(from, text, at)?);
            }
            Self::ForgetMessage { at } => return json(&messages()?.forget(at)?),
            Self::ClearMessages => return json(&messages()?.clear()?),
            Self::ReadPicture => return json(&state.read_picture()),
            Self::Next => return json(&lock(&state.heard).recv().unwrap_or(Heard::Woken)),
            Self::Receive {
                generation,
                folder,
                pin,
            } => {
                *lock(&state.receiving.folder) = folder;
                state.receive(generation, pin)?;
            }
            Self::StopReceiving { generation } => {
                state.receiving.clone().turn(generation, || None);
            }
            Self::SaveTo { folder } => {
                *lock(&state.receiving.folder) = folder.clone();
                if let Some(receiver) = &*lock(&state.receiving.live) {
                    receiver.save_to(folder);
                }
            }
            Self::Announce => {
                if let Some(receiver) = &*lock(&state.receiving.live) {
                    receiver.announce();
                }
            }
            Self::Answer { id, accept } => {
                if let Some(receiver) = &*lock(&state.receiving.live) {
                    receiver.answer(&id, accept);
                }
            }
            Self::CancelReceive { id } => {
                if let Some(receiver) = &*lock(&state.receiving.live) {
                    receiver.cancel(&id);
                }
            }
            Self::Look => state.look()?,
            Self::StopLooking => drop(lock(&state.nearby).take()),
            Self::Scan => {
                if let Some(nearby) = &mut *lock(&state.nearby) {
                    nearby.scan();
                }
            }
            Self::Send {
                key,
                device,
                outgoing,
                pin,
            } => state.send(key, device, outgoing, pin)?,
            Self::CancelSend { key } => {
                if let Some(cancel) = lock(&state.sends).get(&key) {
                    cancel.cancel();
                }
            }
            Self::Shutdown => state.shutdown(),
        }
        json(&())
    }
}
