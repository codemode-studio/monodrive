//! What Blood's MCP server asks for: the tools that haven't moved to Blood,
//! over one session that lasts as long as the desk.

use super::{Answer, Run, json, lock};
use crate::service::Pending;
use monodrive_core::{
    mcp::{Change, Profile, Session, TOOLS, ToolError, code_of, local},
    ops, places,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Where this user's session keeps things.
    Paths,
    /// Starts the session.
    Open { paths: Paths },
    /// The name the agent's client gave, which its changes go under.
    Named { client: Option<String> },
    /// Every tool that hasn't moved, in the order agents see them.
    Tools,
    /// `None` when there's no such tool here.
    Call { name: String, arguments: Value },
    /// The local files `paths` name, for `tool`, which works on no others.
    Local { paths: Vec<String>, tool: String },
    /// Keeps the change this request holds, which a dry run of `tool` showed,
    /// and answers with its token.
    Keep { tool: String },
    /// Carries out what a dry run of `tool` showed.
    Confirm {
        tool: String,
        token: String,
        request_id: Option<String>,
    },
    /// Which of these SSH servers the session has open.
    Connected { ids: Vec<String> },
    /// The paths the session's index finds by name, in fsearch's own
    /// language, or `None` when no tool has started one.
    Find { name: String, limit: usize },
    /// The code an error from a service has.
    Code { message: String },
    /// Why `line` isn't JSON.
    Misread { line: String },
    /// Checks whether agents may perform `what`.
    May { what: String },
    /// Ejects the volume mounted at `path` for this session's agent.
    Eject { path: PathBuf },
    /// Connects to an SSH server and saves it if new.
    ConnectSftp { host: String, start: Option<String> },
    /// Ends this session's connection to an SSH server.
    DisconnectSftp { id: String },
}

#[derive(Deserialize, Serialize)]
pub(super) struct Paths {
    state: PathBuf,
    settings: PathBuf,
    trash: PathBuf,
    store: places::Store,
    /// What to run as the operation owner when none is running.
    owner: Option<PathBuf>,
}

impl Paths {
    fn user() -> Option<Self> {
        let ops::Paths {
            state,
            settings,
            trash,
        } = ops::Paths::user()?;
        Some(Self {
            state,
            settings,
            trash,
            store: places::Store::user()?,
            owner: monodrive_core::current_exe().ok(),
        })
    }

    fn open(self) -> Session {
        let paths = ops::Paths {
            state: self.state,
            settings: self.settings,
            trash: self.trash,
        };
        Session::new(ops::Client::new(paths, self.owner), self.store)
    }
}

#[derive(Serialize)]
struct Listed {
    name: &'static str,
    description: &'static str,
    profile: Profile,
    /// This platform has what the tool does.
    here: bool,
    /// Its entry in `tools/list`.
    entry: Value,
}

/// What a tool in Blood goes on with, or the error it replies with.
#[derive(Serialize)]
pub(super) enum Tried<T> {
    Done { value: T },
    Refused { error: ToolError },
}

impl<T> From<Result<T, ToolError>> for Tried<T> {
    fn from(result: Result<T, ToolError>) -> Self {
        match result {
            Ok(value) => Self::Done { value },
            Err(error) => Self::Refused { error },
        }
    }
}

pub(super) fn tried<T: Serialize>(done: Result<T, ToolError>) -> Answer {
    json(&Tried::from(done))
}

#[derive(Serialize)]
struct Ran {
    text: String,
    change: Change,
}

/// Runs `ask` over the session `Open` started.
pub(super) fn with(run: &Run, ask: impl FnOnce(&mut Session) -> Answer) -> Answer {
    ask(lock(&run.desk.session)
        .as_mut()
        .ok_or("No MCP session is open.")?)
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Paths => {
                monodrive_core::seed_dev_support();
                json(&Paths::user().ok_or("no home folder")?)
            }
            Self::Open { paths } => {
                *lock(&run.desk.session) = Some(paths.open());
                json(&())
            }
            Self::Named { client } => with(run, |session| json(&session.named(client))),
            Self::Tools => json(
                &TOOLS
                    .iter()
                    .map(|tool| Listed {
                        name: tool.name,
                        description: tool.description,
                        profile: tool.profile,
                        here: tool.is_here(),
                        entry: tool.listed(),
                    })
                    .collect::<Vec<_>>(),
            ),
            Self::Call { name, arguments } => {
                with(run, |session| json(&session.call(&name, arguments)))
            }
            Self::Local { paths, tool } => tried(local(&paths, &tool)),
            Self::Keep { tool } => {
                let Some(Pending::Operation(request)) = run.desk.replies.take(run.id) else {
                    return Err("There's no plan to keep.".into());
                };
                with(run, |session| json(&session.hold(tool, request)))
            }
            Self::Confirm {
                tool,
                token,
                request_id,
            } => with(run, |session| {
                let ran = session.confirm(&tool, &token, request_id.as_deref());
                json(&Tried::from(ran.map(|(text, change)| Ran { text, change })))
            }),
            Self::Connected { ids } => with(run, |session| {
                let open = |id: &String| session.is_connected(id);
                json(&ids.into_iter().filter(open).collect::<Vec<_>>())
            }),
            Self::Find { name, limit } => with(run, |session| {
                let Some(index) = session.started_index() else {
                    return json(&None::<()>);
                };
                let found = index.named(&name, limit)?;
                let paths = found.iter().filter_map(|entry| entry.path.to_str());
                json(&Some(paths.collect::<Vec<_>>()))
            }),
            Self::Code { message } => json(&code_of(&message)),
            Self::Misread { line } => {
                let read = serde_json::from_str::<Value>(&line);
                json(&read.err().map(|e| e.to_string()))
            }
            Self::May { what } => with(run, |session| tried(session.may(&what))),
            Self::Eject { path } => with(run, |session| tried(session.eject(&path))),
            Self::ConnectSftp { host, start } => with(run, |session| {
                tried(session.connect_sftp(&host, start.as_deref()))
            }),
            Self::DisconnectSftp { id } => with(run, |session| json(&session.disconnect_sftp(&id))),
        }
    }
}
