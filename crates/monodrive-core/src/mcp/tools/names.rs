//! Sorting files by their names and naming them by what they say: organize
//! and suggest_names.

use super::{Call, local, local_one};
use crate::mcp::contract::{Planned, Reply, ToolError, shown};
use crate::mcp::session::{Preview, Session};
use crate::naming;
use crate::ops::{Request, organize};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Organize {
    /// The folder to sort.
    path: Option<String>,
    #[serde(default)]
    dry_run: bool,
    /// A dry run's token: runs exactly its plan.
    confirm: Option<String>,
    request_id: Option<String>,
}

/// Items going into one new or existing folder.
#[derive(Serialize, JsonSchema)]
pub struct Sorted {
    pub folder: String,
    pub reason: String,
    pub items: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct OrganizePlan {
    pub groups: Vec<Sorted>,
    /// Files no rule placed, which stay.
    pub unplaced: usize,
}

impl Call for Organize {
    type Out = Planned<OrganizePlan>;

    fn run(self, session: &mut Session) -> Result<Reply<Self::Out>, ToolError> {
        if let Some(token) = &self.confirm {
            let Preview::Organize(groups) = session.kept(token, self.request_id.as_deref())? else {
                return Err(ToolError::invalid("That token is another tool's plan."));
            };
            // Kept if the owner refuses it, so it can be confirmed again.
            let done = session.change(Request::Organize { groups }, self.request_id.as_deref())?;
            session.spent(token, self.request_id.as_deref());
            return Ok(done.ran());
        }
        let (Some(path), true) = (&self.path, self.dry_run) else {
            return Err(ToolError::invalid(
                "Dry run first with path and dry_run: true, then confirm its token.",
            ));
        };
        let folder = local_one(path, "organize")?;
        let proposal = organize::propose(&folder)?;
        let mut text = String::new();
        for group in &proposal.groups {
            let _ = writeln!(text, "{}/ ({})", group.folder.display(), group.reason);
            for item in &group.items {
                let _ = writeln!(text, "  {}", item.path.display());
            }
        }
        let plan = OrganizePlan {
            groups: proposal
                .groups
                .iter()
                .map(|group| Sorted {
                    folder: shown(&group.folder),
                    reason: group.reason.clone(),
                    items: group.items.iter().map(|item| shown(&item.path)).collect(),
                })
                .collect(),
            unplaced: proposal.unplaced,
        };
        if proposal.groups.is_empty() {
            let _ = writeln!(text, "No rule places anything in {}.", folder.display());
            return Ok(Reply::new(text, plan).planned(None));
        }
        let _ = writeln!(text, "left where they are: {}", proposal.unplaced);
        let token = session.keep(Preview::Organize(proposal.groups));
        let _ = writeln!(text, "token: {token}");
        Ok(Reply::new(text, plan).planned(Some(token)))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestNames {
    paths: Vec<String>,
    #[serde(default)]
    style: naming::Style,
}

#[derive(Serialize, JsonSchema)]
pub struct Suggested {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why there's no suggestion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Suggestions {
    pub items: Vec<Suggested>,
}

impl Call for SuggestNames {
    type Out = Suggestions;

    fn run(self, _: &mut Session) -> Result<Reply<Suggestions>, ToolError> {
        let mut text = String::new();
        let items = local(&self.paths, "suggest_names")?
            .iter()
            .map(|path| match naming::suggest(path, self.style) {
                Ok(name) => {
                    let _ = writeln!(text, "{} → {name}", path.display());
                    Suggested {
                        path: shown(path),
                        name: Some(name),
                        why: None,
                    }
                }
                Err(why) => {
                    let _ = writeln!(text, "{} (no suggestion: {why})", path.display());
                    Suggested {
                        path: shown(path),
                        name: None,
                        why: Some(why),
                    }
                }
            })
            .collect();
        Ok(Reply::new(text, Suggestions { items }))
    }
}
