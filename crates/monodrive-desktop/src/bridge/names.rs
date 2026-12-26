//! What sorting and naming files by what they're called and what they say
//! reads.

use super::{Answer, Run, json};
use crate::service::Pending;
use monodrive_core::{
    naming,
    ops::{Request, organize},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const EXPIRED: &str = "This review has expired.";

#[derive(Deserialize)]
pub(super) enum Ask {
    /// What could be sorted in `folder`. Its files stay here as they are now,
    /// and `HoldOrganize` names each by its place in the list.
    List { folder: PathBuf },
    /// Holds moving the files listed into folders beside them.
    HoldOrganize { groups: Vec<Placed> },
    /// What a file says that a name could be made of. Without a `source`,
    /// only whether it can be read.
    Read {
        path: PathBuf,
        source: Option<naming::Source>,
    },
}

#[derive(Deserialize)]
pub(super) struct Placed {
    name: String,
    reason: String,
    files: Vec<usize>,
}

#[derive(Serialize)]
struct Listed {
    folders: Vec<String>,
    files: Vec<Loose>,
}

#[derive(Serialize)]
struct Loose {
    name: String,
    screenshot: bool,
    /// It can be moved: what it's like now is known.
    movable: bool,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::List { folder } => {
                let organize::Listing { folders, files } = organize::list(&folder)?;
                let (listed, members) = files
                    .into_iter()
                    .map(|file| {
                        let loose = Loose {
                            name: file.name,
                            screenshot: file.screenshot,
                            movable: file.member.is_some(),
                        };
                        (loose, file.member)
                    })
                    .unzip();
                run.keep(Pending::Loose(folder, members));
                json(&Listed {
                    folders,
                    files: listed,
                })
            }
            Self::HoldOrganize { groups } => {
                let Some(Pending::Loose(folder, members)) = run.desk.replies.take(run.id) else {
                    return Err(EXPIRED.into());
                };
                let group = |placed: Placed| {
                    let items = placed.files.iter();
                    Some(organize::Group {
                        folder: folder.join(placed.name),
                        reason: placed.reason,
                        items: items
                            .map(|&file| members.get(file)?.clone())
                            .collect::<Option<_>>()?,
                    })
                };
                let groups = groups.into_iter().map(group).collect::<Option<_>>();
                run.hold(Request::Organize {
                    groups: groups.ok_or(EXPIRED)?,
                });
                json(&())
            }
            Self::Read { path, source } => json(&naming::read(&path, source)?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{
        plans::settle,
        tests::{begin, desk},
    };
    use serde_json::json;

    #[test]
    fn organizing_moves_only_listed_files_as_they_were_to_folders_chosen_from_the_review() {
        let dir = tempfile::tempdir().unwrap();
        let root = monodrive_core::paths::canonical(dir.path()).unwrap();
        for name in ["a.pdf", "b.pdf", "c.jpg"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let desk = desk();
        begin(&desk, 7);
        let ask = |ask: serde_json::Value| {
            let ask = serde_json::to_vec(&json!({ "Names": { "ask": ask } })).unwrap();
            desk.answer(7, &ask).expect("the run was cancelled")
        };
        let hold = |files: &[usize]| {
            ask(json!({ "HoldOrganize": { "groups": [
                { "name": "Documents", "reason": "r", "files": files },
                { "name": "Images", "reason": "r", "files": [2] },
            ] } }))
        };
        ask(json!({ "List": { "folder": root } })).unwrap();
        assert_eq!(hold(&[0, 9]).unwrap_err(), EXPIRED);
        assert!(desk.replies.take(7).is_none());

        ask(json!({ "List": { "folder": root } })).unwrap();
        let organize::Listing { files, .. } = organize::list(&root).unwrap();
        std::fs::write(root.join("a.pdf"), "changed since").unwrap();
        hold(&[0, 1]).unwrap();
        let Some(Pending::Operation(mut request)) = desk.replies.take(7) else {
            panic!("nothing held");
        };
        settle(&mut request, &[], false).unwrap_err();
        settle(&mut request, &[root.join("Other")], false).unwrap_err();
        settle(&mut request, &[root.join("Documents")], false).unwrap();
        let Request::Organize { groups } = request else {
            panic!("not an organize");
        };
        assert_eq!(groups.len(), 1);
        let listed: Vec<_> = files.into_iter().take(2).filter_map(|f| f.member).collect();
        assert_eq!(groups[0].items, listed);
    }
}
