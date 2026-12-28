//! Thin platform syscalls for settings, updates, onboarding, usage and Omarchy.
//! Reading/merging settings.json, agent CLIs, update checks/downloads, usage
//! payloads/POSTs and onboarding rules live in Blood.

use super::{Answer, Run, absolute, json};
use crate::{platform, settings};
#[cfg(target_os = "linux")]
use monodrive_core::{hyprland, omarchy};
use monodrive_core::{mcp, support_dir, updates, usage};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    BuildInfo,
    /// The tools agents may be offered on this system.
    Tools,
    SupportDir,
    ApplyAppIcon {
        icon: Option<String>,
        startup: bool,
    },
    ImportBackground {
        source: PathBuf,
        dir: PathBuf,
    },
    NewUsageId,
    InstalledApp,
    InstallUpdate {
        file: PathBuf,
        published: String,
        version: String,
        app: PathBuf,
    },
    Relaunch {
        path: Option<PathBuf>,
    },
    OpenUrl {
        url: String,
    },
    FullDiskAccess,
    SavedIndex,
    GateHeld,
    SetGateHeld {
        held: bool,
    },
    StartIndex,
    IndexStatus,
    /// The desktop's theme, on Omarchy.
    #[cfg(target_os = "linux")]
    Omarchy,
    /// Whether the desktop places windows by rules Monodrive may add.
    #[cfg(target_os = "linux")]
    PlacesWindows,
    /// Has the desktop float this app's windows, or tile them.
    #[cfg(target_os = "linux")]
    FloatWindows {
        float: bool,
    },
}

#[cfg(target_os = "linux")]
#[derive(Serialize)]
struct Theme {
    light: bool,
    surface: u32,
    content: u32,
    accent: u32,
    selection: u32,
    corners: Option<u32>,
    font: Option<String>,
    syntax: [u32; 11],
}

#[cfg(target_os = "linux")]
impl From<omarchy::Colors> for Theme {
    fn from(colors: omarchy::Colors) -> Self {
        let ink = |named: Option<omarchy::Color>| named.unwrap_or(colors.foreground).0;
        Self {
            light: colors.light(),
            surface: colors.background.0,
            content: colors.foreground.0,
            accent: colors.accent.0,
            selection: colors.selection().0,
            corners: omarchy::corners(),
            font: omarchy::font(),
            syntax: [
                colors.magenta,
                colors.blue,
                colors.green,
                colors.cyan,
                colors.red,
                colors.orange.or(colors.yellow),
                colors.muted,
                colors.bright_blue.or(colors.blue),
                colors.yellow,
                colors.bright_red.or(colors.red),
                colors.bright_magenta.or(colors.magenta),
            ]
            .map(ink),
        }
    }
}

#[derive(Serialize)]
struct BuildInfo {
    version: &'static str,
    dev: bool,
    usage_available: bool,
    usage_key: Option<&'static str>,
    usage_host: Option<&'static str>,
    os_version: String,
    arch: &'static str,
    exe: String,
}

#[derive(Serialize)]
struct Tool {
    name: &'static str,
    description: &'static str,
    core: bool,
    localsend: bool,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::BuildInfo => {
                let (usage_key, usage_host) = match usage::endpoint() {
                    Some((k, h)) => (Some(k), Some(h)),
                    None => (None, None),
                };
                #[cfg(target_os = "macos")]
                let os_version = usage::os().1;
                #[cfg(not(target_os = "macos"))]
                let os_version = String::new();
                let exe = monodrive_core::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| {
                        if monodrive_core::DEV {
                            "monodrive-dev".into()
                        } else {
                            "monodrive".into()
                        }
                    });
                json(&BuildInfo {
                    version: monodrive_core::VERSION,
                    dev: monodrive_core::DEV,
                    usage_available: usage::AVAILABLE,
                    usage_key,
                    usage_host,
                    os_version,
                    arch: std::env::consts::ARCH,
                    exe,
                })
            }
            Self::Tools => json(
                &mcp::TOOLS
                    .iter()
                    .filter(|tool| tool.is_here())
                    .map(|tool| Tool {
                        name: tool.name,
                        description: tool.description,
                        core: tool.profile == mcp::Profile::Core,
                        localsend: tool.is_localsend(),
                    })
                    .collect::<Vec<_>>(),
            ),
            Self::SupportDir => json(
                &support_dir()
                    .ok_or("Couldn’t locate the Monodrive support folder.")?
                    .to_string_lossy()
                    .into_owned(),
            ),
            Self::ApplyAppIcon { icon, startup } => {
                #[cfg(target_os = "macos")]
                crate::app_icon::apply(icon, startup);
                #[cfg(not(target_os = "macos"))]
                let _ = (icon, startup);
                json(&true)
            }
            Self::ImportBackground { source, dir } => {
                let path = settings::import_image(absolute(&source)?, absolute(&dir)?)?;
                json(&path.to_string_lossy().into_owned())
            }
            Self::NewUsageId => json(&usage::new_id()),
            Self::InstalledApp => {
                json(&updates::installed_app().map(|p| p.to_string_lossy().into_owned()))
            }
            Self::InstallUpdate {
                file,
                published,
                version,
                app,
            } => {
                let restart = updates::restart_into(&app).or_else(|| Some(app.clone()));
                updates::install_downloaded(&file, &published, &version, &app)?;
                json(&restart.map(|p| p.to_string_lossy().into_owned()))
            }
            Self::Relaunch { path } => {
                platform::relaunch(path.as_deref())?;
                json(&true)
            }
            Self::OpenUrl { url } => {
                platform::open_url(&url)?;
                json(&true)
            }
            Self::FullDiskAccess => json(&run.desk.gate.full_disk_access()),
            Self::SavedIndex => json(&monodrive_core::index::saved()),
            Self::GateHeld => json(&run.desk.gate.held()),
            Self::SetGateHeld { held } => {
                run.desk.gate.set_held(held);
                json(&true)
            }
            #[cfg(target_os = "linux")]
            Self::Omarchy => json(&omarchy::colors().map(Theme::from)),
            #[cfg(target_os = "linux")]
            Self::PlacesWindows => json(&hyprland::takes_window_rules()),
            #[cfg(target_os = "linux")]
            Self::FloatWindows { float } => {
                hyprland::float_windows("monodrive", float)?;
                json(&())
            }
            Self::StartIndex => {
                run.desk.gate.spawn_start(run.desk.replies.clone());
                json(&true)
            }
            Self::IndexStatus => json(&run.desk.gate.status()),
        }
    }
}
