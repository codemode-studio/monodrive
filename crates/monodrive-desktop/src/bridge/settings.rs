use super::{Answer, Run, absolute, json};
use crate::{
    platform,
    service::{Event, UpdateProgress},
    settings::{self, Settings},
    sharing,
};
use monodrive_core::{
    agents::{self, Action, Harness, Setup},
    apps, index,
    mcp::{Profile, TOOLS},
    support_dir,
    updates::{self, Channel, Release},
    usage,
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
struct UpdatesCache {
    app: Option<Option<PathBuf>>,
    pending: Option<Release>,
    restart_path: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct State {
    updates: Mutex<UpdatesCache>,
    usage_sent: AtomicBool,
}

impl State {
    fn updates(&self) -> MutexGuard<'_, UpdatesCache> {
        self.updates.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Deserialize)]
pub(super) enum Ask {
    BuildInfo,
    SupportDir,
    Saved {
        support: PathBuf,
    },
    Save {
        support: PathBuf,
        settings: Settings,
    },
    Remember {
        support: PathBuf,
        session: String,
    },
    HasApp {
        bundle_id: String,
    },
    TakesWindowRules,
    FloatWindows {
        class: String,
        float: bool,
    },
    ChooseBackground,
    ImportBackground {
        source: PathBuf,
        dir: PathBuf,
    },
    AgentEnv,
    McpTools,
    Agents {
        home: Option<PathBuf>,
        exe: String,
    },
    ConfigureAgent {
        name: String,
        add: bool,
        home: PathBuf,
        exe: String,
    },
    NewUsageId,
    SendUsage {
        id: String,
        event: String,
    },
    InstalledApp,
    PendingUpdates {
        channel: Channel,
    },
    InstallUpdate,
    RelaunchUpdate,
    OpenUrl {
        url: String,
    },
    FullDiskAccess,
    GateHeld,
    ReleaseGate {
        start_index: bool,
    },
    IndexLacksAccess,
    IndexStatus,
    AppExe,
    Relaunch,
    OmarchyColors,
    OmarchyCorners,
    OmarchyFont,
}

#[derive(Serialize)]
struct BuildInfo {
    version: &'static str,
    dev: bool,
    usage_available: bool,
}

#[derive(Serialize)]
struct AgentEnv {
    home: Option<String>,
    exe: String,
}

#[derive(Serialize)]
struct McpToolInfo {
    name: &'static str,
    description: &'static str,
    profile: Profile,
}

#[derive(Serialize)]
struct HarnessInfo {
    name: &'static str,
    icon: &'static str,
    detected: bool,
    added: bool,
    adds: String,
    then: &'static str,
    setup: Setup,
}

#[derive(Serialize)]
struct IndexStatusReply {
    status: index::Status,
    progress_text: String,
    fraction: Option<f32>,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::BuildInfo => json(&BuildInfo {
                version: monodrive_core::VERSION,
                dev: monodrive_core::DEV,
                usage_available: usage::AVAILABLE,
            }),
            Self::SupportDir => json(
                &support_dir()
                    .ok_or(settings::NO_SUPPORT)?
                    .to_string_lossy()
                    .into_owned(),
            ),
            Self::Saved { support } => {
                json(&settings::read(&absolute(&support)?.join("settings.json"))?)
            }
            Self::Save { support, settings } => {
                let (was, saved) = settings::save_with(absolute(&support)?, |_| Ok(settings))?;
                #[cfg(target_os = "macos")]
                {
                    let icon = crate::app_icon::chosen(&saved);
                    if icon != crate::app_icon::chosen(&was) {
                        crate::app_icon::apply(icon, false);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                drop(was);
                if run
                    .desk
                    .localsend
                    .follow_settings(&saved, &run.desk.replies)
                {
                    run.desk.replies.post(0, Event::PlacesChanged);
                }
                json(&true)
            }
            Self::Remember { support, session } => {
                let file = absolute(&support)?.join("blood-windows.json");
                settings::write(&file, session.as_bytes())?;
                json(&true)
            }
            Self::HasApp { bundle_id } => json(&apps::with_bundle_id(&bundle_id).is_some()),
            Self::TakesWindowRules => {
                #[cfg(target_os = "linux")]
                {
                    json(&monodrive_core::hyprland::takes_window_rules())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    json(&false)
                }
            }
            Self::FloatWindows { class, float } => {
                #[cfg(target_os = "linux")]
                if let Err(error) = monodrive_core::hyprland::float_windows(&class, float) {
                    eprintln!("monodrive: Hyprland didn't take the window rule: {error}");
                }
                #[cfg(not(target_os = "linux"))]
                let _ = (class, float);
                json(&true)
            }
            Self::ChooseBackground => {
                let path = sharing::choose_paths(true, false, false, "Choose Background")?
                    .and_then(|paths| paths.into_iter().next())
                    .map(|p| p.to_string_lossy().into_owned());
                json(&path)
            }
            Self::ImportBackground { source, dir } => {
                let path = settings::import_image(absolute(&source)?, absolute(&dir)?)?;
                json(&path.to_string_lossy().into_owned())
            }
            Self::AgentEnv => json(&AgentEnv {
                home: agents::home().map(|p| p.to_string_lossy().into_owned()),
                exe: agents::exe(),
            }),
            Self::McpTools => {
                let tools: Vec<McpToolInfo> = TOOLS
                    .iter()
                    .filter(|tool| tool.is_here())
                    .map(|tool| McpToolInfo {
                        name: tool.name,
                        description: tool.description,
                        profile: tool.profile,
                    })
                    .collect();
                json(&tools)
            }
            Self::Agents { home, exe } => {
                let items: Vec<HarnessInfo> = Harness::ALL
                    .into_iter()
                    .map(|harness| HarnessInfo {
                        name: harness.name(),
                        icon: harness.icon(),
                        detected: home.as_deref().is_some_and(|dir| harness.present_in(dir)),
                        added: home.as_deref().is_some_and(|dir| harness.added_in(dir)),
                        adds: harness.adds(),
                        then: harness.then(),
                        setup: harness.setup(&exe),
                    })
                    .collect();
                json(&items)
            }
            Self::ConfigureAgent {
                name,
                add,
                home,
                exe,
            } => {
                let harness =
                    Harness::by_name(&name).ok_or_else(|| format!("Unknown agent: {name}"))?;
                let action = if add { Action::Add } else { Action::Remove };
                harness.apply(action, &exe, absolute(&home)?)?;
                json(&true)
            }
            Self::NewUsageId => json(&usage::new_id()),
            Self::SendUsage { id, event } => {
                if usage::AVAILABLE
                    && !id.is_empty()
                    && !run.desk.settings.usage_sent.swap(true, Ordering::AcqRel)
                {
                    std::thread::spawn(move || {
                        let _ = usage::send(&id, &event);
                    });
                }
                json(&true)
            }
            Self::InstalledApp => {
                let mut cache = run.desk.settings.updates();
                let app = match &cache.app {
                    Some(app) => app.clone(),
                    None => {
                        let app = updates::installed_app();
                        cache.app = Some(app.clone());
                        app
                    }
                };
                json(&app.is_some())
            }
            Self::PendingUpdates { channel } => {
                let found = updates::pending(channel)?;
                run.desk.settings.updates().pending = found.first().cloned();
                json(&found)
            }
            Self::InstallUpdate => {
                let (release, app) = {
                    let guard = run.desk.settings.updates();
                    (guard.pending.clone(), guard.app.clone().flatten())
                };
                let (Some(release), Some(app)) = (release, app) else {
                    return json(&false);
                };
                let restart_into = updates::restart_into(&app);
                let replies = run.desk.replies.clone();
                let id = run.id;
                updates::install(&release, &app, |fraction| {
                    replies.post(
                        id,
                        Event::Updates {
                            event: UpdateProgress::Progress { fraction },
                        },
                    );
                })?;
                run.desk.settings.updates().restart_path = restart_into.or(Some(app));
                json(&true)
            }
            Self::RelaunchUpdate => {
                let path = run.desk.settings.updates().restart_path.clone();
                platform::relaunch(path.as_deref())?;
                json(&true)
            }
            Self::OpenUrl { url } => {
                platform::open_url(&url)?;
                json(&true)
            }
            Self::FullDiskAccess => json(&run.desk.gate.full_disk_access()),
            Self::GateHeld => json(&run.desk.gate.held()),
            Self::ReleaseGate { start_index } => {
                run.desk.gate.open();
                if start_index {
                    run.desk.gate.spawn_start(run.desk.replies.clone());
                }
                json(&true)
            }
            Self::IndexLacksAccess => json(&run.desk.gate.index_lacks_access()),
            Self::IndexStatus => {
                let status = run.desk.gate.raw_status().map(|status| IndexStatusReply {
                    progress_text: status.progress.to_string(),
                    fraction: status.fraction(),
                    status,
                });
                json(&status)
            }
            Self::AppExe => json(&run.desk.gate.app_path().to_string_lossy().into_owned()),
            Self::Relaunch => {
                platform::relaunch(None)?;
                json(&true)
            }
            Self::OmarchyColors => {
                #[cfg(target_os = "linux")]
                {
                    json(&monodrive_core::omarchy::colors())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    json(&None::<()>)
                }
            }
            Self::OmarchyCorners => {
                #[cfg(target_os = "linux")]
                {
                    json(&monodrive_core::omarchy::corners())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    json(&None::<u32>)
                }
            }
            Self::OmarchyFont => {
                #[cfg(target_os = "linux")]
                {
                    json(&monodrive_core::omarchy::font())
                }
                #[cfg(not(target_os = "linux"))]
                {
                    json(&None::<String>)
                }
            }
        }
    }
}
