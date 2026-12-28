use super::{Answer, Run, json};
#[cfg(target_os = "macos")]
use crate::service::Event as DesktopEvent;
use crate::sharing;
use serde::Deserialize;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    #[cfg(target_os = "macos")]
    ReadAirDrop,
    #[cfg(target_os = "macos")]
    OpenAirDropSettings,
    #[cfg(target_os = "macos")]
    SendAirDrop { paths: Vec<PathBuf> },
    ChoosePaths {
        files: bool,
        directories: bool,
        multiple: bool,
        prompt: String,
    },
    #[cfg(target_os = "macos")]
    ShareMenu {
        paths: Vec<PathBuf>,
        x: f32,
        y: f32,
        localsend: bool,
    },
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        #[cfg(not(target_os = "macos"))]
        let _ = run;
        match self {
            #[cfg(target_os = "macos")]
            Self::ReadAirDrop => json(&sharing::read_airdrop()),
            #[cfg(target_os = "macos")]
            Self::OpenAirDropSettings => {
                sharing::open_airdrop_settings();
                json(&())
            }
            #[cfg(target_os = "macos")]
            Self::SendAirDrop { paths } => {
                sharing::send_airdrop(&paths)?;
                json(&())
            }
            Self::ChoosePaths {
                files,
                directories,
                multiple,
                prompt,
            } => {
                let chosen = sharing::choose_paths(files, directories, multiple, &prompt)?;
                let wire = chosen.map(|paths| {
                    paths
                        .into_iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                });
                json(&wire)
            }
            #[cfg(target_os = "macos")]
            Self::ShareMenu {
                paths,
                x,
                y,
                localsend,
            } => {
                let on_localsend = localsend.then(|| {
                    let tx = run.desk.replies.clone();
                    let held = paths.clone();
                    Box::new(move || {
                        tx.post(
                            0,
                            DesktopEvent::Share {
                                event: sharing::Event::PickLocalSend {
                                    paths: held.clone(),
                                },
                            },
                        );
                    }) as Box<dyn Fn() + Send + Sync>
                });
                sharing::share(&paths, x, y, on_localsend)?;
                json(&())
            }
        }
    }
}
