use super::{Answer, Run, json};
use monodrive_core::{
    Origin, cloud,
    ops::{self, Request, rename},
};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Sends the operation owner a line and answers with its own.
    Owner {
        line: String,
    },
    /// An id no other request to the owner has.
    RequestId,
    /// What renaming `paths` by `rule` would do, held for the request this is
    /// part of to confirm.
    PreviewNames {
        paths: Vec<PathBuf>,
        rule: rename::Rule,
    },
    /// What the journal in `state` says agents changed since `since`, newest
    /// first.
    AgentChanges {
        state: PathBuf,
        since: u64,
        limit: usize,
    },
    /// Ejects the volume mounted at `mount`, and says what went.
    Eject {
        mount: PathBuf,
    },
    CloudDownload {
        path: PathBuf,
    },
    CloudProgress {
        paths: Vec<PathBuf>,
    },
    CloudRemove {
        path: PathBuf,
    },
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Owner { line } => json(&run.with_client(|client| client.relay(line))?),
            Self::RequestId => json(&run.with_client(|client| Ok(client.next_id()))?),
            Self::PreviewNames { paths, rule } => {
                let plan = rename::Plan::new(&paths, &rule);
                let change = Request::RenameMany {
                    preview: Some(plan.fingerprint()),
                    paths,
                    rule,
                    skip_problems: false,
                };
                run.hold(serde_json::to_string(&change).map_err(|e| e.to_string())?);
                json(&plan.rows)
            }
            Self::AgentChanges {
                state,
                since,
                limit,
            } => {
                let paths = ops::Paths {
                    state,
                    settings: PathBuf::new(),
                    trash: PathBuf::new(),
                };
                json(&ops::agent_changes(&paths, since, limit))
            }
            Self::Eject { mount } => {
                json(&run.with_client(|owner| owner.eject(&mount, &Origin::Window))?)
            }
            Self::CloudDownload { path } => json(&cloud::download(&path)?),
            Self::CloudProgress { paths } => {
                let states: Vec<cloud::Progress> =
                    paths.iter().map(|p| cloud::progress(p)).collect();
                json(&states)
            }
            Self::CloudRemove { path } => json(&cloud::remove_download(&path)?),
        }
    }
}
