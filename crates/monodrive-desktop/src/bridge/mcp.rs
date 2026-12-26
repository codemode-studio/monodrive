//! What Blood's MCP server asks for: the tools that haven't moved to Blood,
//! over one session that lasts as long as the desk.

use super::{Answer, Run, json, lock};
use crate::service::Pending;
use monodrive_core::{
    Origin, localsend,
    mcp::{Change, Code, Profile, Session, TOOLS, ToolError, code_of, local},
    ops, places, user_commands,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, time::Duration};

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
    /// Searches the session's index, starting it on first use.
    SearchIndex { query: String, limit: usize },
    /// Keeps a dry-run saved command under a session token.
    KeepCommand { name: String, paths: Vec<PathBuf> },
    /// Reads the saved command kept under a token without spending it.
    KeptCommand { token: String },
    /// Starts a saved command through the owner and returns its Run.
    StartCommand { name: String, paths: Vec<PathBuf> },
    /// Runs a previously kept saved command token through the owner.
    ConfirmCommand { token: String },
    /// Looks for nearby LocalSend devices using the session's identity.
    LocalsendLook { wait_seconds: u64 },
    /// Sends files or text to a LocalSend device using the session's identity.
    LocalsendSend {
        device: localsend::Device,
        paths: Option<Vec<PathBuf>>,
        text: Option<String>,
        pin: Option<String>,
    },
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

#[derive(Serialize)]
struct SearchHit {
    name: String,
    path: String,
}

#[derive(Serialize)]
struct SearchResult {
    entries: Vec<SearchHit>,
    error: Option<String>,
}

#[derive(Serialize)]
struct KeptCommandValue {
    name: String,
    paths: Vec<String>,
}

#[derive(Serialize)]
struct WireRun {
    id: u64,
    by: String,
    state: user_commands::RunState,
    invocations: Vec<Vec<String>>,
    progress: Vec<WireProgress>,
    head: String,
    tail: String,
    total: u64,
    kept: u64,
}

#[derive(Serialize)]
struct WireProgress {
    ended: Option<WireEnded>,
    millis: u64,
}

#[derive(Serialize)]
enum WireEnded {
    Exited { code: i32 },
    Signaled { signal: i32 },
    TimedOut,
    Cancelled,
    Failed { message: String },
}

impl From<user_commands::Run> for WireRun {
    fn from(run: user_commands::Run) -> Self {
        let by = match run.origin {
            Origin::Window => "window".into(),
            Origin::Agent { client: Some(name) } => name,
            Origin::Agent { client: None } => "agent".into(),
        };
        let invocations = run
            .plan
            .invocations
            .into_iter()
            .map(|inv| {
                inv.argv
                    .into_iter()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect()
            })
            .collect();
        let progress = run
            .progress
            .into_iter()
            .map(|p| WireProgress {
                ended: p.ended.map(|ended| match ended {
                    user_commands::Ended::Exited(code) => WireEnded::Exited { code },
                    user_commands::Ended::Signaled(signal) => WireEnded::Signaled { signal },
                    user_commands::Ended::TimedOut => WireEnded::TimedOut,
                    user_commands::Ended::Cancelled => WireEnded::Cancelled,
                    user_commands::Ended::Failed(message) => WireEnded::Failed { message },
                }),
                millis: p.millis,
            })
            .collect();
        Self {
            id: run.id,
            by,
            state: run.state,
            invocations,
            progress,
            head: run.output.head,
            tail: run.output.tail,
            total: run.output.total,
            kept: run.output.kept,
        }
    }
}

#[derive(Serialize)]
struct WireSent {
    files: usize,
    bytes: u64,
    declined: usize,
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
            Self::SearchIndex { query, limit } => with(run, |session| {
                let result = match session.index_find(&query, limit) {
                    Ok(entries) => SearchResult {
                        entries: entries
                            .into_iter()
                            .map(|(name, path)| SearchHit { name, path })
                            .collect(),
                        error: None,
                    },
                    Err(error) => SearchResult {
                        entries: Vec::new(),
                        error: Some(error),
                    },
                };
                json(&result)
            }),
            Self::KeepCommand { name, paths } => {
                with(run, |session| json(&session.keep_command(name, paths)))
            }
            Self::KeptCommand { token } => with(run, |session| {
                let outcome = session
                    .kept_command(&token)
                    .map(|(name, paths)| KeptCommandValue { name, paths });
                tried(outcome)
            }),
            Self::StartCommand { name, paths } => with(run, |session| {
                tried(session.start_command(&name, paths).map(WireRun::from))
            }),
            Self::ConfirmCommand { token } => with(run, |session| {
                tried(session.confirm_command(&token).map(WireRun::from))
            }),
            Self::LocalsendLook { wait_seconds } => with(run, |session| {
                let outcome = session
                    .localsend()
                    .map(|identity| localsend::look(identity, Duration::from_secs(wait_seconds)));
                tried(outcome)
            }),
            Self::LocalsendSend {
                device,
                paths,
                text,
                pin,
            } => with(run, |session| {
                let outcome = (|| -> Result<WireSent, ToolError> {
                    let outgoing = match (paths, text) {
                        (Some(paths), None) => localsend::Outgoing::Files(paths),
                        (None, Some(text)) => localsend::Outgoing::Text(text),
                        _ => return Err(ToolError::invalid("Pass either paths or text.")),
                    };
                    let identity = session.localsend()?;
                    let sent = localsend::send(
                        &identity,
                        &device,
                        &outgoing,
                        pin.as_deref(),
                        |_| {},
                        &localsend::Cancel::new(),
                    )
                    .map_err(|e| {
                        let code = match &e {
                            localsend::SendError::Nothing => Code::InvalidArgument,
                            localsend::SendError::NotFound(_) => Code::NotFound,
                            localsend::SendError::Declined => Code::PermissionDenied,
                            localsend::SendError::Pin { .. } => Code::AuthRequired,
                            localsend::SendError::Busy | localsend::SendError::TooManyTries => {
                                Code::Busy
                            }
                            localsend::SendError::Unreachable(_)
                            | localsend::SendError::NoAnswer => Code::Unreachable,
                            localsend::SendError::Cancelled | localsend::SendError::Failed(_) => {
                                Code::Failed
                            }
                        };
                        let error = ToolError::new(code, e.says(&device.alias));
                        match e {
                            localsend::SendError::NotFound(path) => {
                                error.at(path.display().to_string())
                            }
                            _ => error,
                        }
                    })?;
                    Ok(WireSent {
                        files: sent.files,
                        bytes: sent.bytes,
                        declined: sent.declined,
                    })
                })();
                tried(outcome)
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
