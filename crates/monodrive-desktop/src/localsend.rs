//! LocalSend in the Blood desktop: receiving while Settings says so, incoming
//! offers, active sends and receives, discovered devices while a LocalSend page
//! is open, and received text history. `monodrive_core::localsend` does the
//! protocol work.

use crate::browse;
use crate::service::{Event as DesktopEvent, Sender};
use crate::settings::Settings;
use monodrive_core::localsend::{
    self as core, Cancel, Device as CoreDevice, Ended, Event as CoreEvent, Identity, Kind,
    Message as CoreMessage, Messages, Nearby, Offer as CoreOffer, Outgoing as CoreOutgoing,
    Progress, Receiver, SendError, Unstarted, Update,
};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DeviceKind {
    Phone,
    Computer,
    Browser,
    Headless,
    Server,
}

impl From<Kind> for DeviceKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Phone => Self::Phone,
            Kind::Computer => Self::Computer,
            Kind::Browser => Self::Browser,
            Kind::Headless => Self::Headless,
            Kind::Server => Self::Server,
        }
    }
}

impl From<DeviceKind> for Kind {
    fn from(kind: DeviceKind) -> Self {
        match kind {
            DeviceKind::Phone => Kind::Phone,
            DeviceKind::Computer => Kind::Computer,
            DeviceKind::Browser => Kind::Browser,
            DeviceKind::Headless => Kind::Headless,
            DeviceKind::Server => Kind::Server,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Device {
    pub(crate) alias: String,
    pub(crate) fingerprint: String,
    pub(crate) kind: DeviceKind,
    pub(crate) model: Option<String>,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) https: bool,
}

impl From<CoreDevice> for Device {
    fn from(device: CoreDevice) -> Self {
        Self {
            alias: device.alias,
            fingerprint: device.fingerprint,
            kind: device.kind.into(),
            model: device.model,
            host: device.host,
            port: device.port,
            https: device.https,
        }
    }
}

impl From<Device> for CoreDevice {
    fn from(device: Device) -> Self {
        Self {
            alias: device.alias,
            fingerprint: device.fingerprint,
            kind: device.kind.into(),
            model: device.model,
            host: device.host,
            port: device.port,
            https: device.https,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Receiving {
    Off,
    Starting,
    On { port: u16 },
    Elsewhere,
    Failed { error: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Direction {
    In,
    Out,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Transfer {
    pub(crate) key: u64,
    pub(crate) direction: Direction,
    pub(crate) peer: String,
    pub(crate) done: u64,
    pub(crate) total: u64,
    pub(crate) waiting: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OfferFile {
    pub(crate) name: String,
    pub(crate) bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Offer {
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) kind: DeviceKind,
    pub(crate) model: Option<String>,
    pub(crate) files: Vec<OfferFile>,
    pub(crate) bytes: u64,
    pub(crate) text: Option<String>,
}

impl From<CoreOffer> for Offer {
    fn from(offer: CoreOffer) -> Self {
        Self {
            id: offer.id,
            from: offer.from,
            kind: offer.kind.into(),
            model: offer.model,
            files: offer
                .files
                .into_iter()
                .map(|(name, bytes)| OfferFile { name, bytes })
                .collect(),
            bytes: offer.bytes,
            text: offer.text,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Message {
    pub(crate) at: u64,
    pub(crate) from: String,
    pub(crate) text: String,
    pub(crate) when: String,
}

impl From<CoreMessage> for Message {
    fn from(message: CoreMessage) -> Self {
        let when = browse::date(message.at / 1000);
        Self {
            at: message.at,
            from: message.from,
            text: message.text,
            when,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Outgoing {
    Files {
        paths: Vec<PathBuf>,
    },
    Text {
        text: String,
    },
    /// The copied picture last read, which stays here until another is.
    Picture {
        name: String,
        bytes: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PinWanted {
    pub(crate) device: Device,
    pub(crate) outgoing: Outgoing,
    pub(crate) what: String,
    pub(crate) wrong: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct State {
    pub(crate) alias: String,
    pub(crate) receiving: Receiving,
    pub(crate) devices: Vec<Device>,
    pub(crate) scanning: bool,
    pub(crate) offers: Vec<Offer>,
    pub(crate) transfers: Vec<Transfer>,
    pub(crate) messages: Vec<Message>,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Look {
        active: bool,
    },
    Scan,
    Send {
        device: Device,
        outgoing: Outgoing,
        pin: Option<String>,
    },
    Answer {
        id: String,
        accept: bool,
    },
    Cancel {
        key: u64,
    },
    ForgetMessage {
        at: u64,
    },
    ClearMessages,
    ChooseFiles {
        device: Device,
    },
    ChooseFolder,
    NewPin,
    /// Reads the clipboard's picture, for a device's menu or to hold on the page.
    ReadPicture {
        hold: bool,
    },
}

#[derive(Serialize)]
pub(crate) enum Event {
    State {
        state: State,
    },
    PinWanted {
        wanted: PinWanted,
    },
    Said {
        text: String,
        failed: bool,
        show: Option<PathBuf>,
    },
    CopyText {
        text: String,
    },
    FolderChosen {
        path: PathBuf,
    },
    PinGenerated {
        pin: String,
    },
    PictureRead {
        picture: Option<Outgoing>,
        hold: bool,
    },
}

enum Stop {
    Send(Cancel),
    Receive(String),
}

struct ActiveTransfer {
    info: Transfer,
    stop: Stop,
}

enum FollowAction {
    None,
    Emit,
    Start {
        pin: Option<String>,
        folder: PathBuf,
        generation: u64,
        retiring: Arc<Mutex<Vec<Receiver>>>,
    },
}

type IdentityLoader = Arc<dyn Fn() -> Result<Identity, String> + Send + Sync>;
type MessagesStore = Arc<dyn Fn() -> Option<Messages> + Send + Sync>;
type Then = Box<dyn FnOnce(&Arc<Service>, Arc<Identity>, Sender) + Send>;

struct Inner {
    enabled: bool,
    identity: Option<Arc<Identity>>,
    loading_identity: bool,
    waiting: Vec<Then>,
    receiver: Option<Receiver>,
    retiring: Arc<Mutex<Vec<Receiver>>>,
    applied: Option<(Option<String>, PathBuf)>,
    save_folder: PathBuf,
    generation: u64,
    receiving: Receiving,
    offers: Vec<CoreOffer>,
    transfers: Vec<ActiveTransfer>,
    next_key: u64,
    nearby: Option<Nearby>,
    lookers: usize,
    devices: Vec<CoreDevice>,
    scanning: bool,
    messages: Vec<CoreMessage>,
    messages_read: bool,
    picture: Option<(String, Vec<u8>)>,
}

pub(crate) struct Service {
    inner: Mutex<Inner>,
    /// Held while the messages change on disk and here, so the last change is the one shown.
    changing: Mutex<()>,
    load_identity: IdentityLoader,
    messages_store: MessagesStore,
}

impl Default for Service {
    fn default() -> Self {
        Self::new(Arc::new(Identity::user), Arc::new(Messages::user))
    }
}

impl Service {
    pub(crate) fn new(load_identity: IdentityLoader, messages_store: MessagesStore) -> Self {
        Self {
            inner: Mutex::new(Inner {
                enabled: false,
                identity: None,
                loading_identity: false,
                waiting: Vec::new(),
                receiver: None,
                retiring: Arc::default(),
                applied: None,
                save_folder: default_save_folder(),
                generation: 0,
                receiving: Receiving::Off,
                offers: Vec::new(),
                transfers: Vec::new(),
                next_key: 0,
                nearby: None,
                lookers: 0,
                devices: Vec::new(),
                scanning: false,
                messages: Vec::new(),
                messages_read: false,
                picture: None,
            }),
            changing: Mutex::default(),
            load_identity,
            messages_store,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn post_state(&self, tx: &Sender) {
        let state = self.snapshot();
        tx.post(
            0,
            DesktopEvent::LocalSend {
                event: Event::State { state },
            },
        );
    }

    fn say(&self, text: String, failed: bool, show: Option<PathBuf>, tx: &Sender) {
        tx.post(
            0,
            DesktopEvent::LocalSend {
                event: Event::Said { text, failed, show },
            },
        );
    }

    pub(crate) fn snapshot(&self) -> State {
        let inner = self.lock();
        State {
            alias: inner
                .identity
                .as_ref()
                .map(|id| id.alias.clone())
                .unwrap_or_default(),
            receiving: inner.receiving.clone(),
            devices: inner.devices.iter().cloned().map(Device::from).collect(),
            scanning: inner.scanning,
            offers: inner.offers.iter().cloned().map(Offer::from).collect(),
            transfers: inner.transfers.iter().map(|t| t.info.clone()).collect(),
            messages: inner.messages.iter().cloned().map(Message::from).collect(),
        }
    }

    /// Follows `settings`: never loads/creates an identity or scans while
    /// `localsend` is off. Returns whether `localsend` itself toggled.
    pub(crate) fn follow_settings(self: &Arc<Self>, settings: &Settings, tx: &Sender) -> bool {
        let on: bool = settings.get("localsend");
        let receive: bool = settings.get("localsend_receive");
        let pin: Option<String> = settings.get("localsend_pin");
        let folder: PathBuf = settings
            .get::<Option<PathBuf>>("localsend_folder")
            .unwrap_or_else(default_save_folder);

        let wanted = (on && receive).then(|| (pin.clone(), folder.clone()));
        let (toggled, load_messages, action, retiring_to_stop) = {
            let mut inner = self.lock();
            let toggled = inner.enabled != on;
            inner.enabled = on;
            inner.save_folder = folder.clone();

            let mut load_messages = false;
            if !on {
                stop_sending_locked(&mut inner);
                stop_looking_locked(&mut inner);
            } else if !inner.messages_read {
                inner.messages_read = true;
                load_messages = true;
            }

            let (action, retiring) = match (wanted, inner.applied.clone()) {
                (None, None) => (FollowAction::None, None),
                (None, Some(_)) => {
                    stop_receiving_locked(&mut inner);
                    (FollowAction::Emit, Some(inner.retiring.clone()))
                }
                (Some((pin, folder)), Some((had_pin, _))) if pin == had_pin => {
                    if let Some(receiver) = &inner.receiver {
                        receiver.save_to(folder.clone());
                    }
                    inner.applied = Some((pin, folder));
                    (FollowAction::Emit, None)
                }
                (Some((pin, folder)), _) => {
                    stop_receiving_locked(&mut inner);
                    inner.applied = Some((pin.clone(), folder.clone()));
                    inner.receiving = Receiving::Starting;
                    inner.generation += 1;
                    (
                        FollowAction::Start {
                            pin,
                            folder,
                            generation: inner.generation,
                            retiring: inner.retiring.clone(),
                        },
                        None,
                    )
                }
            };
            (toggled, load_messages, action, retiring)
        };

        if let Some(retiring) = retiring_to_stop {
            std::thread::spawn(move || stop_retired(&retiring));
        }
        if load_messages {
            self.change_messages(Messages::list, tx.clone());
        }
        match action {
            FollowAction::None => {
                if toggled {
                    self.post_state(tx);
                }
            }
            FollowAction::Emit => self.post_state(tx),
            FollowAction::Start {
                pin,
                folder,
                generation,
                retiring,
            } => {
                self.post_state(tx);
                self.start_receiving(pin, folder, generation, retiring, tx.clone());
            }
        }
        toggled
    }

    pub(crate) fn run(self: &Arc<Self>, task: Task, tx: &Sender) -> Result<DesktopEvent, String> {
        match task {
            Task::Look { active } => {
                if active {
                    self.look(tx);
                } else {
                    self.stop_looking(tx);
                }
                Ok(DesktopEvent::Done)
            }
            Task::Scan => {
                self.scan(tx);
                Ok(DesktopEvent::Done)
            }
            Task::Send {
                device,
                outgoing,
                pin,
            } => {
                self.send(device, outgoing, pin, tx);
                Ok(DesktopEvent::Done)
            }
            Task::Answer { id, accept } => {
                self.answer(&id, accept, tx);
                Ok(DesktopEvent::Done)
            }
            Task::Cancel { key } => {
                self.cancel(key, tx);
                Ok(DesktopEvent::Done)
            }
            Task::ForgetMessage { at } => {
                self.change_messages(move |messages| messages.forget(at), tx.clone());
                Ok(DesktopEvent::Done)
            }
            Task::ClearMessages => {
                self.change_messages(Messages::clear, tx.clone());
                Ok(DesktopEvent::Done)
            }
            Task::ChooseFiles { device } => {
                let Some(paths) = crate::sharing::choose_paths(true, true, true, "Send")? else {
                    return Ok(DesktopEvent::Done);
                };
                if !paths.is_empty() {
                    self.send(device, Outgoing::Files { paths }, None, tx);
                }
                Ok(DesktopEvent::Done)
            }
            Task::ChooseFolder => {
                if let Some(paths) = crate::sharing::choose_paths(false, true, false, "Choose")?
                    && let Some(path) = paths.into_iter().next()
                {
                    return Ok(DesktopEvent::LocalSend {
                        event: Event::FolderChosen { path },
                    });
                }
                Ok(DesktopEvent::Done)
            }
            Task::NewPin => Ok(DesktopEvent::LocalSend {
                event: Event::PinGenerated { pin: new_pin() },
            }),
            Task::ReadPicture { hold } => {
                let picture = crate::clipboard_picture::read().map(|(extension, bytes)| {
                    let name = chrono::Local::now().format("Clipboard %Y-%m-%d at %H.%M.%S");
                    (format!("{name}.{extension}"), bytes)
                });
                let said = picture.as_ref().map(|(name, bytes)| Outgoing::Picture {
                    name: name.clone(),
                    bytes: bytes.len() as u64,
                });
                self.lock().picture = picture;
                Ok(DesktopEvent::LocalSend {
                    event: Event::PictureRead {
                        picture: said,
                        hold,
                    },
                })
            }
        }
    }

    pub(crate) fn shutdown(&self) {
        let retiring = {
            let mut inner = self.lock();
            stop_sending_locked(&mut inner);
            stop_looking_locked(&mut inner);
            stop_receiving_locked(&mut inner);
            inner.retiring.clone()
        };
        stop_retired(&retiring);
    }

    fn with_identity(
        self: &Arc<Self>,
        tx: Sender,
        then: impl FnOnce(&Arc<Self>, Arc<Identity>, Sender) + Send + 'static,
    ) {
        let (ready, should_spawn) = {
            let mut inner = self.lock();
            if let Some(identity) = inner.identity.clone() {
                (Some(identity), false)
            } else {
                inner.waiting.push(Box::new(then));
                let spawn = !inner.loading_identity;
                inner.loading_identity = true;
                return if spawn {
                    drop(inner);
                    self.spawn_identity_load(tx);
                };
            }
        };
        if let Some(identity) = ready {
            then(self, identity, tx);
            let _ = should_spawn;
        }
    }

    fn spawn_identity_load(self: &Arc<Self>, tx: Sender) {
        let this = Arc::clone(self);
        let load = Arc::clone(&self.load_identity);
        std::thread::spawn(move || {
            let result = load();
            let (waiting, loaded, error) = {
                let mut inner = this.lock();
                inner.loading_identity = false;
                let waiting = std::mem::take(&mut inner.waiting);
                match result {
                    Ok(identity) => {
                        let identity = Arc::new(identity);
                        inner.identity = Some(Arc::clone(&identity));
                        (waiting, Some(identity), None)
                    }
                    Err(why) => {
                        inner.scanning = false;
                        if inner.receiving == Receiving::Starting {
                            inner.receiving = Receiving::Failed { error: why.clone() };
                        }
                        (Vec::new(), None, Some(why))
                    }
                }
            };
            if let Some(identity) = loaded {
                this.post_state(&tx);
                for callback in waiting {
                    callback(&this, Arc::clone(&identity), tx.clone());
                }
            } else if let Some(why) = error {
                this.post_state(&tx);
                this.say(why, true, None, &tx);
            }
        });
    }

    fn start_receiving(
        self: &Arc<Self>,
        pin: Option<String>,
        folder: PathBuf,
        generation: u64,
        retiring: Arc<Mutex<Vec<Receiver>>>,
        tx: Sender,
    ) {
        self.with_identity(tx, move |this, identity, tx| {
            if this.lock().generation != generation {
                return;
            }
            let service = Arc::clone(this);
            let event_tx = tx.clone();
            std::thread::spawn(move || {
                stop_retired(&retiring);
                let heard_service = Arc::clone(&service);
                let heard_tx = event_tx.clone();
                let started = Receiver::start(identity, folder, pin, move |event| {
                    heard_service.heard(generation, event, &heard_tx);
                });
                let stale = {
                    let mut inner = service.lock();
                    if inner.generation != generation {
                        started.ok()
                    } else {
                        match started {
                            Ok(receiver) => {
                                receiver.save_to(inner.save_folder.clone());
                                inner.receiving = Receiving::On {
                                    port: receiver.port(),
                                };
                                if inner.lookers > 0 {
                                    receiver.announce();
                                }
                                inner.receiver = Some(receiver);
                            }
                            Err(Unstarted::Elsewhere) => inner.receiving = Receiving::Elsewhere,
                            Err(Unstarted::Failed(error)) => {
                                inner.receiving = Receiving::Failed { error }
                            }
                        }
                        None
                    }
                };
                if let Some(stale) = stale {
                    stale.stop();
                } else {
                    service.post_state(&event_tx);
                }
            });
        });
    }

    fn heard(&self, generation: u64, event: CoreEvent, tx: &Sender) {
        let said =
            {
                let mut inner = self.lock();
                if inner.generation != generation {
                    return;
                }
                match event {
                    CoreEvent::Offer(offer) => {
                        inner.offers.push(offer);
                        None
                    }
                    CoreEvent::Withdrawn(id) => {
                        if let Some(at) = inner.offers.iter().position(|offer| offer.id == id) {
                            let offer = inner.offers.remove(at);
                            Some((format!("{} stopped asking.", offer.from), false, None))
                        } else {
                            None
                        }
                    }
                    CoreEvent::Started {
                        id,
                        from,
                        files: _,
                        bytes,
                    } => {
                        inner.next_key += 1;
                        let key = inner.next_key;
                        inner.transfers.push(ActiveTransfer {
                            info: Transfer {
                                key,
                                direction: Direction::In,
                                peer: from,
                                done: 0,
                                total: bytes,
                                waiting: false,
                            },
                            stop: Stop::Receive(id),
                        });
                        None
                    }
                    CoreEvent::Progress { id, done, total } => {
                        if let Some(transfer) = inner.transfers.iter_mut().find(
                            |transfer| matches!(&transfer.stop, Stop::Receive(had) if *had == id),
                        ) {
                            transfer.info.done = done;
                            transfer.info.total = total;
                        }
                        None
                    }
                    CoreEvent::Ended { id, ended } => {
                        inner.transfers.retain(
                            |transfer| !matches!(&transfer.stop, Stop::Receive(had) if *had == id),
                        );
                        Some(received_text(ended))
                    }
                    CoreEvent::Seen(device) => {
                        if let Some(nearby) = &inner.nearby {
                            nearby.add(device);
                        }
                        None
                    }
                    CoreEvent::Stopped(error) => {
                        inner.receiver = None;
                        inner.receiving = Receiving::Failed { error };
                        None
                    }
                }
            };
        self.post_state(tx);
        if let Some((text, failed, show)) = said {
            self.say(text, failed, show, tx);
        }
    }

    pub(crate) fn answer(self: &Arc<Self>, id: &str, accept: bool, tx: &Sender) {
        let accepted_text = {
            let mut inner = self.lock();
            let Some(at) = inner.offers.iter().position(|offer| offer.id == id) else {
                return;
            };
            let offer = inner.offers.remove(at);
            if let Some(receiver) = &inner.receiver {
                receiver.answer(id, accept);
            }
            if accept {
                offer.text.map(|text| (offer.from, text))
            } else {
                None
            }
        };
        self.post_state(tx);
        if let Some((from, text)) = accepted_text {
            tx.post(
                0,
                DesktopEvent::LocalSend {
                    event: Event::CopyText { text: text.clone() },
                },
            );
            self.say(format!("Copied text from {from}"), false, None, tx);
            let at = chrono::Utc::now().timestamp_millis().unsigned_abs();
            self.change_messages(move |messages| messages.add(from, text, at), tx.clone());
        }
    }

    pub(crate) fn cancel(&self, key: u64, tx: &Sender) {
        {
            let inner = self.lock();
            let Some(transfer) = inner.transfers.iter().find(|t| t.info.key == key) else {
                return;
            };
            match &transfer.stop {
                Stop::Send(cancel) => cancel.cancel(),
                Stop::Receive(id) => {
                    if let Some(receiver) = &inner.receiver {
                        receiver.cancel(id);
                    }
                }
            }
        }
        self.post_state(tx);
    }

    pub(crate) fn send(
        self: &Arc<Self>,
        device: Device,
        outgoing: Outgoing,
        pin: Option<String>,
        tx: &Sender,
    ) {
        let (key, cancel, core_outgoing) = {
            let mut inner = self.lock();
            if !inner.enabled {
                return;
            }
            let core_outgoing = match outgoing.clone() {
                Outgoing::Files { paths } => CoreOutgoing::Files(paths),
                Outgoing::Text { text } => CoreOutgoing::Text(text),
                Outgoing::Picture { .. } => {
                    let Some((name, bytes)) = inner.picture.clone() else {
                        return;
                    };
                    CoreOutgoing::Bytes { name, bytes }
                }
            };
            inner.next_key += 1;
            let key = inner.next_key;
            let cancel = Cancel::new();
            inner.transfers.push(ActiveTransfer {
                info: Transfer {
                    key,
                    direction: Direction::Out,
                    peer: device.alias.clone(),
                    done: 0,
                    total: 0,
                    waiting: true,
                },
                stop: Stop::Send(cancel.clone()),
            });
            (key, cancel, core_outgoing)
        };
        self.post_state(tx);
        let core_device: CoreDevice = device.clone().into();
        let gave_pin = pin.is_some();
        self.with_identity(tx.clone(), move |this, identity, tx| {
            let service = Arc::clone(this);
            let update_tx = tx.clone();
            core::spawn_send(
                identity,
                core_device,
                core_outgoing,
                pin,
                cancel,
                move |update| {
                    service.sending(key, &device, &outgoing, gave_pin, update, &update_tx);
                },
            );
        });
    }

    fn sending(
        &self,
        key: u64,
        device: &Device,
        outgoing: &Outgoing,
        gave_pin: bool,
        update: Update,
        tx: &Sender,
    ) {
        enum Outcome {
            None,
            Said(String, bool),
            PinWanted(PinWanted),
        }
        let outcome = {
            let mut inner = self.lock();
            let transfer = inner.transfers.iter_mut().find(|t| t.info.key == key);
            match (update, transfer) {
                (Update::Progress(Progress::Waiting), Some(transfer)) => {
                    transfer.info.waiting = true;
                    Outcome::None
                }
                (Update::Progress(Progress::Sending { sent, total }), Some(transfer)) => {
                    transfer.info.waiting = false;
                    transfer.info.done = sent;
                    transfer.info.total = total;
                    Outcome::None
                }
                (Update::Progress(_), None) => Outcome::None,
                (Update::Done(result), _) => {
                    inner.transfers.retain(|t| t.info.key != key);
                    let to = &device.alias;
                    match result {
                        Ok(sent) => {
                            let what = described(outgoing);
                            let declined = match sent.declined {
                                0 => String::new(),
                                n => format!("; it declined {}", count(n, "file")),
                            };
                            Outcome::Said(format!("Sent {what} to {to}{declined}"), false)
                        }
                        Err(SendError::Pin { .. }) if !inner.enabled => Outcome::None,
                        Err(SendError::Pin { wrong }) => Outcome::PinWanted(PinWanted {
                            device: device.clone(),
                            outgoing: outgoing.clone(),
                            what: described(outgoing),
                            wrong: wrong || gave_pin,
                        }),
                        Err(SendError::Cancelled) => {
                            Outcome::Said(format!("Stopped sending to {to}"), false)
                        }
                        Err(e) => Outcome::Said(e.says(to), true),
                    }
                }
            }
        };
        self.post_state(tx);
        match outcome {
            Outcome::None => {}
            Outcome::Said(text, failed) => self.say(text, failed, None, tx),
            Outcome::PinWanted(wanted) => tx.post(
                0,
                DesktopEvent::LocalSend {
                    event: Event::PinWanted { wanted },
                },
            ),
        }
    }

    pub(crate) fn look(self: &Arc<Self>, tx: &Sender) {
        let (should_start, retry) = {
            let mut inner = self.lock();
            if !inner.enabled {
                return;
            }
            inner.lookers += 1;
            if inner.lookers > 1 {
                return;
            }
            let retry = take_retry_receive(&mut inner);
            inner.scanning = true;
            if let Some(receiver) = &inner.receiver {
                receiver.announce();
            }
            (true, retry)
        };
        if let Some(retry) = retry {
            self.start_receiving(
                retry.pin,
                retry.folder,
                retry.generation,
                retry.retiring,
                tx.clone(),
            );
        }
        self.post_state(tx);
        if !should_start {
            return;
        }
        self.with_identity(tx.clone(), |this, identity, tx| {
            let mut inner = this.lock();
            if !inner.enabled || inner.lookers == 0 || inner.nearby.is_some() {
                return;
            }
            let service = Arc::clone(this);
            let found_tx = tx.clone();
            inner.nearby = Some(Nearby::start(identity, move |devices, scanning| {
                let changed = {
                    let mut inner = service.lock();
                    if inner.nearby.is_none() {
                        false
                    } else {
                        inner.devices = devices.to_vec();
                        inner.scanning = scanning;
                        true
                    }
                };
                if changed {
                    service.post_state(&found_tx);
                }
            }));
        });
    }

    pub(crate) fn stop_looking(&self, tx: &Sender) {
        let changed = {
            let mut inner = self.lock();
            inner.lookers = inner.lookers.saturating_sub(1);
            if inner.lookers == 0 {
                stop_looking_locked(&mut inner);
                true
            } else {
                false
            }
        };
        if changed {
            self.post_state(tx);
        }
    }

    pub(crate) fn scan(self: &Arc<Self>, tx: &Sender) {
        let retry = {
            let mut inner = self.lock();
            if !inner.enabled {
                return;
            }
            let retry = take_retry_receive(&mut inner);
            if let Some(nearby) = &mut inner.nearby {
                nearby.scan();
                inner.scanning = true;
            }
            if let Some(receiver) = &inner.receiver {
                receiver.announce();
            }
            retry
        };
        if let Some(retry) = retry {
            self.start_receiving(
                retry.pin,
                retry.folder,
                retry.generation,
                retry.retiring,
                tx.clone(),
            );
        }
        self.post_state(tx);
    }

    fn change_messages(
        self: &Arc<Self>,
        change: impl FnOnce(&Messages) -> Result<Vec<CoreMessage>, String> + Send + 'static,
        tx: Sender,
    ) {
        let Some(messages) = (self.messages_store)() else {
            return;
        };
        let service = Arc::clone(self);
        std::thread::spawn(move || {
            let _changing = service
                .changing
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match change(&messages) {
                Ok(list) => {
                    service.lock().messages = list;
                    service.post_state(&tx);
                }
                Err(why) => service.say(why, true, None, &tx),
            }
        });
    }
}

struct RetryReceive {
    pin: Option<String>,
    folder: PathBuf,
    generation: u64,
    retiring: Arc<Mutex<Vec<Receiver>>>,
}

fn take_retry_receive(inner: &mut Inner) -> Option<RetryReceive> {
    if inner.receiving != Receiving::Elsewhere {
        return None;
    }
    let (pin, folder) = inner.applied.clone()?;
    stop_receiving_locked(inner);
    inner.applied = Some((pin.clone(), folder.clone()));
    inner.receiving = Receiving::Starting;
    inner.generation += 1;
    Some(RetryReceive {
        pin,
        folder,
        generation: inner.generation,
        retiring: inner.retiring.clone(),
    })
}

fn stop_sending_locked(inner: &mut Inner) {
    for transfer in &inner.transfers {
        if let Stop::Send(cancel) = &transfer.stop {
            cancel.cancel();
        }
    }
}

fn stop_looking_locked(inner: &mut Inner) {
    inner.lookers = 0;
    inner.nearby = None;
    inner.devices.clear();
    inner.scanning = false;
}

fn stop_receiving_locked(inner: &mut Inner) {
    inner.generation += 1;
    inner.applied = None;
    if let Some(receiver) = inner.receiver.take() {
        for offer in inner.offers.drain(..) {
            receiver.answer(&offer.id, false);
        }
        inner
            .retiring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(receiver);
    }
    inner.offers.clear();
    inner
        .transfers
        .retain(|transfer| transfer.info.direction == Direction::Out);
    inner.receiving = Receiving::Off;
}

fn stop_retired(retiring: &Mutex<Vec<Receiver>>) {
    let mut retired = retiring.lock().unwrap_or_else(PoisonError::into_inner);
    for old in retired.drain(..) {
        old.stop();
    }
}

fn default_save_folder() -> PathBuf {
    monodrive_core::expand_home("~").join("Downloads")
}

pub(crate) fn count(n: usize, singular: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {singular}s")
    }
}

pub(crate) fn described(outgoing: &Outgoing) -> String {
    match outgoing {
        Outgoing::Files { paths } => match paths.as_slice() {
            [one] => one
                .file_name()
                .map(|name| format!("\"{}\"", name.to_string_lossy()))
                .unwrap_or_default(),
            items => count(items.len(), "item"),
        },
        Outgoing::Text { .. } => "the text".into(),
        Outgoing::Picture { name, .. } => format!("\"{name}\""),
    }
}

fn received_text(ended: Ended) -> (String, bool, Option<PathBuf>) {
    let what = match ended.received.as_slice() {
        [one] => one
            .file_name()
            .map(|name| format!("\"{}\"", name.to_string_lossy()))
            .unwrap_or_default(),
        items => count(items.len(), "item"),
    };
    let show = ended.received.first().cloned();
    let from = ended.from;
    let (text, failed) = match (ended.cancelled, ended.failed.first()) {
        (true, _) if ended.received.is_empty() => (format!("Receiving from {from} stopped"), false),
        (true, _) => (format!("Receiving from {from} stopped after {what}"), false),
        (false, Some((name, why))) => (
            format!(
                "{} from {from} didn't arrive: \"{name}\" {}",
                count(ended.failed.len(), "file"),
                why.trim_end_matches('.')
            ),
            true,
        ),
        (false, None) => (format!("Received {what} from {from}"), false),
    };
    (text, failed, show)
}

/// Six digits, as LocalSend's PINs usually are.
pub(crate) fn new_pin() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let salt = NEXT.fetch_add(1, Ordering::Relaxed);
    let random = RandomState::new().hash_one((SystemTime::now(), salt));
    format!("{:06}", random % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn test_settings(json: &str) -> Settings {
        serde_json::from_str(json).unwrap()
    }

    fn channel() -> (Sender, mpsc::Receiver<DesktopEvent>) {
        let (tx, rx) = mpsc::channel();
        let sender = Sender::new(move |_, event| {
            let _ = tx.send(event);
        });
        (sender, rx)
    }

    #[test]
    fn disabled_localsend_never_loads_identity_or_scans() {
        let loaded = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&loaded);
        let dir = tempfile::tempdir().unwrap();
        let id_dir = dir.path().to_path_buf();
        let msg_path = dir.path().join("messages.json");
        let service = Arc::new(Service::new(
            Arc::new(move || {
                flag.store(true, Ordering::SeqCst);
                Identity::load(&id_dir, "Test · Monodrive".into())
            }),
            Arc::new(move || Some(Messages::at(msg_path.clone()))),
        ));
        let (tx, _rx) = channel();
        let off = test_settings(r#"{"localsend": false, "localsend_receive": true}"#);
        assert!(!service.follow_settings(&off, &tx));
        service.look(&tx);
        service.scan(&tx);
        service.send(
            Device {
                alias: "Pixel 8".into(),
                fingerprint: "FP".into(),
                kind: DeviceKind::Phone,
                model: Some("Pixel".into()),
                host: "127.0.0.1".into(),
                port: 9,
                https: false,
            },
            Outgoing::Text {
                text: "hello".into(),
            },
            None,
            &tx,
        );
        assert!(!loaded.load(Ordering::SeqCst));
        assert!(!dir.path().join("identity.json").exists());
        assert_eq!(service.snapshot().receiving, Receiving::Off);
        assert!(!service.snapshot().scanning);
    }

    fn spawn_fake_peer(status_lines: Vec<(&'static str, &'static str)>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (status, body) in status_lines {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = vec![0u8; 8192];
                let mut read = 0usize;
                let mut content_len = Some(0usize);
                let mut header_end = None;
                while let Ok(n) = stream.read(&mut buf[read..]) {
                    if n == 0 {
                        break;
                    }
                    read += n;
                    if header_end.is_none()
                        && let Some(pos) = buf[..read].windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let end = pos + 4;
                        header_end = Some(end);
                        let headers = String::from_utf8_lossy(&buf[..end]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().ok();
                            }
                            if line.eq_ignore_ascii_case("transfer-encoding: chunked") {
                                content_len = None;
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && content_len.map_or_else(
                            || buf[end..read].ends_with(b"0\r\n\r\n"),
                            |len| read >= end + len,
                        )
                    {
                        break;
                    }
                    if read == buf.len() {
                        buf.resize(buf.len() * 2, 0);
                    }
                }
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        port
    }

    #[test]
    fn loopback_send_handles_pin_prompt_retry_and_completion() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "hello localsend").unwrap();

        let port = spawn_fake_peer(vec![
            ("401 Unauthorized", r#"{"message":"Invalid PIN"}"#),
            ("200 OK", r#"{"sessionId":"s1","files":{"0":"tok"}}"#),
            ("200 OK", r#"{}"#),
        ]);

        let id_dir = dir.path().to_path_buf();
        let msg_path = dir.path().join("messages.json");
        let service = Arc::new(Service::new(
            Arc::new(move || Identity::load(&id_dir, "Test · Monodrive".into())),
            Arc::new(move || Some(Messages::at(msg_path.clone()))),
        ));
        let (tx, rx) = channel();
        let on = test_settings(r#"{"localsend": true, "localsend_receive": false}"#);
        assert!(service.follow_settings(&on, &tx));

        let peer = Device {
            alias: "Pixel 8".into(),
            fingerprint: "PEER".into(),
            kind: DeviceKind::Phone,
            model: Some("Pixel".into()),
            host: "127.0.0.1".into(),
            port,
            https: false,
        };
        service.send(
            peer.clone(),
            Outgoing::Files {
                paths: vec![file.clone()],
            },
            None,
            &tx,
        );

        let wanted = loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                DesktopEvent::LocalSend {
                    event: Event::PinWanted { wanted },
                } => break wanted,
                _ => continue,
            }
        };
        assert_eq!(wanted.device.alias, "Pixel 8");
        assert_eq!(wanted.what, "\"notes.txt\"");
        assert!(!wanted.wrong);

        service.send(peer, wanted.outgoing, Some("123456".into()), &tx);
        let said = loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                DesktopEvent::LocalSend {
                    event: Event::Said { text, failed, .. },
                } => break (text, failed),
                _ => continue,
            }
        };
        assert_eq!(said, ("Sent \"notes.txt\" to Pixel 8".into(), false));
        assert!(service.snapshot().transfers.is_empty());
    }

    #[test]
    fn accepting_text_offer_copies_saves_and_forgets_messages() {
        let dir = tempfile::tempdir().unwrap();
        let id_dir = dir.path().to_path_buf();
        let msg_path = dir.path().join("messages.json");
        let service = Arc::new(Service::new(
            Arc::new(move || Identity::load(&id_dir, "Test · Monodrive".into())),
            Arc::new(move || Some(Messages::at(msg_path.clone()))),
        ));
        let (tx, rx) = channel();
        let on = test_settings(r#"{"localsend": true, "localsend_receive": false}"#);
        service.follow_settings(&on, &tx);

        service.heard(
            0,
            CoreEvent::Offer(CoreOffer {
                id: "offer-1".into(),
                from: "Pixel 8".into(),
                kind: Kind::Phone,
                model: Some("Pixel".into()),
                files: vec![("message.txt".into(), 5)],
                bytes: 5,
                text: Some("hello".into()),
            }),
            &tx,
        );
        assert_eq!(service.snapshot().offers.len(), 1);

        service.answer("offer-1", true, &tx);

        let mut copied = None;
        let mut stored = None;
        for _ in 0..20 {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                DesktopEvent::LocalSend {
                    event: Event::CopyText { text },
                } => copied = Some(text),
                DesktopEvent::LocalSend {
                    event: Event::State { state },
                } if !state.messages.is_empty() => {
                    stored = Some(state.messages);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(copied.as_deref(), Some("hello"));
        let messages = stored.unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].from, "Pixel 8");
        assert_eq!(messages[0].text, "hello");

        let at = messages[0].at;
        service
            .run(Task::ForgetMessage { at }, &tx)
            .expect("forget runs");
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                DesktopEvent::LocalSend {
                    event: Event::State { state },
                } if state.messages.is_empty() => break,
                _ => continue,
            }
        }
        assert!(service.snapshot().messages.is_empty());
    }

    #[test]
    fn pin_and_wording_helpers_match_gpui() {
        let pin = new_pin();
        assert_eq!(pin.len(), 6);
        assert!(pin.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(
            described(&Outgoing::Files {
                paths: vec![PathBuf::from("/a/report.pdf")],
            }),
            "\"report.pdf\""
        );
        assert_eq!(
            described(&Outgoing::Files {
                paths: vec![PathBuf::from("/a/1"), PathBuf::from("/a/2")],
            }),
            "2 items"
        );
        assert_eq!(described(&Outgoing::Text { text: "hi".into() }), "the text");
        let (msg, failed, show) = received_text(Ended {
            from: "Pixel 8".into(),
            received: vec![PathBuf::from("/Downloads/photo.jpg")],
            failed: Vec::new(),
            cancelled: false,
        });
        assert_eq!(msg, "Received \"photo.jpg\" from Pixel 8");
        assert!(!failed);
        assert_eq!(show, Some(PathBuf::from("/Downloads/photo.jpg")));
    }
}
