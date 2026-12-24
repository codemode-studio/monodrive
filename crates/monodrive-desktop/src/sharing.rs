//! Sharing files through the platform: macOS's share menu, AirDrop's window,
//! who this Mac sends as and who can find it, plus the native file/folder
//! chooser used by LocalSend and AirDrop. Linux has neither AirDrop nor a
//! system share menu, so those stay absent there.

use crate::service::{Event as DesktopEvent, Sender};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg_attr(target_os = "macos", path = "sharing/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "sharing/linux.rs")]
mod platform;

pub(crate) use platform::choose_paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Discoverable {
    NoOne,
    ContactsOnly,
    Everyone,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    ReadAirDrop,
    OpenAirDropSettings,
    SendAirDrop {
        paths: Vec<PathBuf>,
    },
    ChooseAirDrop,
    ShareMenu {
        paths: Vec<PathBuf>,
        x: f32,
        y: f32,
        localsend: bool,
    },
}

#[derive(Serialize)]
pub(crate) enum Event {
    AirDrop {
        me: String,
        discoverable: Option<Discoverable>,
    },
    PickLocalSend {
        paths: Vec<PathBuf>,
    },
}

pub(crate) fn run(task: Task, tx: &Sender) -> Result<DesktopEvent, String> {
    match task {
        Task::ReadAirDrop => {
            let (me, discoverable) = platform::read_airdrop();
            Ok(DesktopEvent::Share {
                event: Event::AirDrop { me, discoverable },
            })
        }
        Task::OpenAirDropSettings => {
            platform::open_airdrop_settings();
            Ok(DesktopEvent::Done)
        }
        Task::SendAirDrop { paths } => {
            platform::send_airdrop(&paths)?;
            Ok(DesktopEvent::Done)
        }
        Task::ChooseAirDrop => {
            if let Some(paths) = choose_paths(true, true, true, "Send")?
                && !paths.is_empty()
            {
                platform::send_airdrop(&paths)?;
            }
            Ok(DesktopEvent::Done)
        }
        Task::ShareMenu {
            paths,
            x,
            y,
            localsend,
        } => {
            let on_localsend = localsend.then(|| {
                let tx = tx.clone();
                let held = paths.clone();
                Box::new(move || {
                    tx.post(
                        0,
                        DesktopEvent::Share {
                            event: Event::PickLocalSend {
                                paths: held.clone(),
                            },
                        },
                    );
                }) as Box<dyn Fn() + Send + Sync>
            });
            platform::share(&paths, x, y, on_localsend)?;
            Ok(DesktopEvent::Done)
        }
    }
}
