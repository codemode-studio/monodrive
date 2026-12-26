use super::{Answer, Run, absolute, allowed, json};
use crate::service::Pending;
use monodrive_core::{
    disk, naming,
    ops::{
        self, Request, organize,
        rename::{Plan, Rule},
    },
    storage::{self, Duplicates, Group, Stop},
    volumes::{self, Volume},
};
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

const EXPIRED: &str = "This scan has expired.";

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Meets every file in the folder and keeps the report for `Duplicates`.
    Meet {
        folder: PathBuf,
    },
    /// Compares what `Meet` met and holds the result for `Copies`.
    Duplicates {
        floor: u64,
    },
    /// Holds the cleanup it answers with, for the user to confirm.
    Copies {
        scan: u64,
        trash: Vec<PathBuf>,
    },
    /// Holds the whole proposal, of which it answers `shown` files a folder.
    Organize {
        folder: PathBuf,
        shown: usize,
    },
    /// Holds the renames as worked out, so only the same ones can run.
    Rename {
        paths: Vec<PathBuf>,
        rule: Rule,
    },
    SuggestName {
        path: PathBuf,
        style: naming::Style,
    },
    /// Holds exactly the items it counts.
    EmptyTrash,
}

#[derive(Serialize)]
struct Met {
    files: u64,
    unreadable: usize,
    stopped: Option<Stop>,
}

#[derive(Serialize)]
struct Found<'a> {
    groups: &'a [Group],
    unreadable: usize,
    not_downloaded: usize,
    stopped: Option<Stop>,
}

#[derive(Serialize)]
struct Proposal {
    groups: Vec<Destination>,
    unplaced: usize,
}

#[derive(Serialize)]
struct Destination {
    folder: String,
    reason: String,
    shown: Vec<String>,
    files: usize,
}

#[derive(Serialize)]
struct Trashed {
    items: usize,
    hidden: usize,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Meet { folder } => {
                let report = storage::scan(allowed(&folder)?, &run.scan(), None)?;
                let met = Met {
                    files: report.root().usage.files,
                    unreadable: report.unreadable.len(),
                    stopped: report.stopped,
                };
                run.keep(Pending::Met(report));
                json(&met)
            }
            Self::Duplicates { floor } => {
                let Some(Pending::Met(report)) = run.desk.replies.take(run.id) else {
                    return Err(EXPIRED.into());
                };
                let mut found = report.duplicates(&|size| size >= floor, &run.scan(), None);
                only_shown(&mut found);
                let answer = json(&Found {
                    groups: &found.groups,
                    unreadable: found.unreadable.len(),
                    not_downloaded: found.not_downloaded.len(),
                    stopped: found.stopped,
                });
                run.keep(Pending::Duplicates(Arc::new(found)));
                answer
            }
            Self::Copies { scan, trash } => {
                let found = run.desk.replies.duplicates(scan).ok_or(EXPIRED)?;
                let mut cleanup = found.cleanup(&trash)?;
                for group in &mut cleanup.groups {
                    // One trashed from this page since the scan is no longer kept.
                    group
                        .keep
                        .retain(|kept| kept.path.symlink_metadata().is_ok());
                }
                run.hold(cleanup.request());
                json(&cleanup)
            }
            Self::Organize { folder, shown } => {
                let organize::Proposal {
                    groups, unplaced, ..
                } = organize::propose(absolute(&folder)?)?;
                let answer = json(&Proposal {
                    groups: groups
                        .iter()
                        .map(|group| destination(group, shown))
                        .collect(),
                    unplaced,
                });
                run.hold(Request::Organize { groups });
                answer
            }
            Self::Rename { paths, rule } => {
                let plan = Plan::new(&paths, &rule);
                run.hold(Request::RenameMany {
                    paths,
                    rule,
                    preview: Some(plan.fingerprint()),
                    skip_problems: false,
                });
                json(&plan)
            }
            Self::SuggestName { path, style } => json(&naming::suggest(&path, style)?),
            Self::EmptyTrash => {
                let trash = disk::home_trash().ok_or("Couldn't locate the Trash.")?;
                count_trash(run, &trash, &volumes::list())
            }
        }
    }
}

/// Leaves out names the page can't show, which must not count as a copy kept.
fn only_shown(found: &mut Duplicates) {
    for group in &mut found.groups {
        group
            .members
            .retain(|member| member.path.to_str().is_some());
    }
    found.groups.retain(|group| group.members.len() > 1);
}

fn destination(group: &organize::Group, shown: usize) -> Destination {
    Destination {
        folder: group.folder.display().to_string(),
        reason: group.reason.clone(),
        shown: group
            .items
            .iter()
            .take(shown)
            .filter_map(|item| item.path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect(),
        files: group.items.len(),
    }
}

fn count_trash(run: &Run, home: &Path, volumes: &[Volume]) -> Answer {
    let mut trashes = ops::trashes(home, volumes);
    match std::fs::symlink_metadata(home) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!(
                "{}: isn't the Trash folder it was, so nothing was erased.",
                home.display()
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => trashes.retain(|trash| trash != home),
        _ => {}
    }
    let items = ops::trash_items(&trashes)?;
    let hidden = items
        .iter()
        .filter_map(|item| item.path.file_name())
        .filter(|name| name.as_encoded_bytes().starts_with(b"."))
        .count();
    let answer = json(&Trashed {
        items: items.len(),
        hidden,
    });
    run.hold(Request::EmptyTrash { items });
    answer
}

/// Applies what the user settled on in the review to the request held for it.
pub(crate) fn settle(request: &mut Request, folders: &[PathBuf], skip: bool) -> Result<(), String> {
    if let Request::Organize { groups } = request {
        if folders.is_empty() {
            return Err("Select at least one folder to organize.".into());
        }
        let offered = |folder: &PathBuf| groups.iter().any(|group| group.folder == *folder);
        if !folders.iter().all(offered) {
            return Err("Choose only folders from this review.".into());
        }
        groups.retain(|group| folders.contains(&group.folder));
    } else if !folders.is_empty() {
        return Err("This review has no folder choices.".into());
    }
    if let Request::RenameMany { skip_problems, .. } = request {
        *skip_problems = skip;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::{
            Desk,
            tests::{begin, desk},
        },
        onboarding::IndexGate,
        service::{Event, PagesEvent, Sender},
    };
    use monodrive_core::{ops::Copies, paths};
    use serde_json::{Value, json};
    use std::fs;

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical(dir.path()).unwrap();
        (dir, root)
    }

    fn ask(desk: &Desk, run: u64, ask: Value) -> Result<Value, String> {
        let ask = serde_json::to_vec(&json!({ "Plans": { "ask": ask } })).unwrap();
        let answer = desk.answer(run, &ask).expect("the run was cancelled")?;
        Ok(serde_json::from_slice(&answer).unwrap())
    }

    fn held(desk: &Desk, run: u64) -> Request {
        match desk.replies.take(run) {
            Some(Pending::Operation(request)) => request,
            _ => panic!("nothing held"),
        }
    }

    fn scan(desk: &Desk, run: u64, folder: &Path, floor: u64) -> Value {
        begin(desk, run);
        ask(desk, run, json!({ "Meet": { "folder": folder } })).unwrap();
        ask(desk, run, json!({ "Duplicates": { "floor": floor } })).unwrap()
    }

    #[test]
    fn reviewed_copies_are_held_as_scanned_and_one_shown_copy_always_stays() {
        let (_dir, root) = folder();
        let [a, b, solo] = ["a", "b", "solo"].map(|name| root.join(name));
        fs::write(&a, "same bytes").unwrap();
        fs::write(&b, "same bytes").unwrap();
        fs::write(&solo, "same size!").unwrap();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let unshown = std::ffi::OsStr::from_bytes(b"\xff");
            fs::write(root.join(unshown), "same bytes").unwrap();
        }
        let desk = desk();
        assert_eq!(scan(&desk, 6, &root, 1_000)["groups"], json!([]));
        let found = scan(&desk, 7, &root, 1);
        let members = found["groups"][0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);

        let review = |run: u64, trash: &[&Path]| {
            begin(&desk, run);
            ask(
                &desk,
                run,
                json!({ "Copies": { "scan": 7, "trash": trash } }),
            )
        };
        let why = review(8, &[&a, &b]).unwrap_err();
        assert!(why.contains("Keep at least one"), "{why}");
        review(8, &[&solo]).unwrap_err();
        assert!(desk.replies.take(8).is_none());

        let scanned = [&a, &b].map(|path| disk::stamp(path).unwrap());
        fs::write(&b, "edited since the scan").unwrap();
        for run in [9, 10] {
            review(run, &[&b]).unwrap();
            let Request::TrashDuplicates { groups } = held(&desk, run) else {
                panic!("not a cleanup");
            };
            let [Copies { keep, trash }] = groups.as_slice() else {
                panic!("not one group");
            };
            assert_eq!((&keep[0].path, keep[0].found), (&a, scanned[0]));
            assert_eq!((&trash[0].path, trash[0].found), (&b, scanned[1]));
        }

        fs::rename(&a, root.join("moved")).unwrap();
        let cleanup = review(10, &[&b]).unwrap();
        assert_eq!(cleanup["groups"][0]["keep"], json!([]));

        desk.replies.take(7);
        assert_eq!(review(11, &[&b]).unwrap_err(), EXPIRED);
    }

    #[test]
    fn a_stopped_scan_answers_what_it_found_and_a_dismissed_one_keeps_nothing() {
        let (_dir, root) = folder();
        fs::write(root.join("a"), "same bytes").unwrap();
        fs::write(root.join("b"), "same bytes").unwrap();
        let desk = desk();
        begin(&desk, 7);
        ask(&desk, 7, json!({ "Meet": { "folder": root } })).unwrap();
        desk.stop(7);
        let found = ask(&desk, 7, json!({ "Duplicates": { "floor": 1 } })).unwrap();
        assert_eq!(found["stopped"], "Cancelled");
        assert_eq!(found["groups"][0]["matched"], "Size");
        begin(&desk, 8);
        let trash = json!({ "Copies": { "scan": 7, "trash": [root.join("a")] } });
        let why = ask(&desk, 8, trash).unwrap_err();
        assert!(why.contains("not a verified duplicate"), "{why}");

        begin(&desk, 9);
        desk.stop(9);
        let met = ask(&desk, 9, json!({ "Meet": { "folder": root } })).unwrap();
        assert_eq!(met["stopped"], "Cancelled");

        begin(&desk, 10);
        let stop = super::super::lock(&desk.runs)[&10].clone();
        let run = Run {
            id: 10,
            desk: &desk,
            progress: stop.progress,
            mount: stop.mount,
        };
        desk.cancel(10);
        run.hold(Request::Undo);
        assert!(run.scan().is_cancelled());
        assert!(desk.replies.take(10).is_none());
    }

    #[test]
    fn a_long_scan_says_how_many_files_it_met() {
        let (_dir, root) = folder();
        for n in 0..4096 {
            fs::write(root.join(n.to_string()), "").unwrap();
        }
        let (told, said) = std::sync::mpsc::channel();
        let desk = Desk::new(
            Sender::new(move |id, event| {
                if let Event::Pages {
                    event: PagesEvent::DuplicatesProgress { items, .. },
                } = event
                {
                    told.send((id, items)).unwrap();
                }
            }),
            IndexGate::system(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        );
        scan(&desk, 7, &root, 1);
        assert_eq!(said.try_recv(), Ok((7, 4096)));
    }

    #[test]
    fn a_batch_is_held_with_what_its_preview_saw_and_skips_only_when_told() {
        let (_dir, root) = folder();
        let [a, b] = ["draft 1.txt", "draft 2.txt"].map(|name| root.join(name));
        fs::write(&a, "one").unwrap();
        fs::write(&b, "two").unwrap();
        fs::write(root.join("final 2.txt"), "taken").unwrap();
        let rule = json!({ "type": "replace", "find": "draft", "with": "final" });
        let seen = Plan::new(
            &[a.clone(), b.clone()],
            &serde_json::from_value(rule.clone()).unwrap(),
        );
        let desk = desk();
        begin(&desk, 7);
        let plan = json!({ "Rename": { "paths": [a, b], "rule": rule } });
        let rows = ask(&desk, 7, plan).unwrap()["rows"].take();
        assert_eq!(
            (&rows[0]["name"], &rows[0]["status"]),
            (&json!("final 1.txt"), &json!("Ok"))
        );
        fs::write(&a, "changed since the preview").unwrap();

        let mut request = held(&desk, 7);
        let skips = |request: &Request| match request {
            Request::RenameMany {
                paths,
                rule,
                preview,
                skip_problems,
            } => {
                assert_eq!(*preview, Some(seen.fingerprint()));
                assert_ne!(*preview, Some(Plan::new(paths, rule).fingerprint()));
                *skip_problems
            }
            _ => panic!("not a batch"),
        };
        assert!(!skips(&request));
        settle(&mut request, &[], true).unwrap();
        assert!(skips(&request));
        settle(&mut request, &[], false).unwrap();
        assert!(!skips(&request));
        settle(&mut request, &[root], false).unwrap_err();
    }

    #[test]
    fn organizing_moves_only_reviewed_files_to_folders_chosen_from_the_review() {
        let (_dir, root) = folder();
        for name in ["a.pdf", "b.pdf", "c.jpg", "mystery.xyz"] {
            fs::write(root.join(name), name).unwrap();
        }
        let desk = desk();
        begin(&desk, 7);
        let organize = json!({ "Organize": { "folder": root, "shown": 1 } });
        let answer = ask(&desk, 7, organize).unwrap();
        assert_eq!(answer["unplaced"], 1);
        assert_eq!(answer["groups"][0]["shown"], json!(["a.pdf"]));
        assert_eq!(answer["groups"][0]["files"], 2);
        fs::write(root.join("late.pdf"), "new").unwrap();

        let mut request = held(&desk, 7);
        settle(&mut request, &[], false).unwrap_err();
        settle(&mut request, &[root.join("Other")], false).unwrap_err();
        settle(&mut request, &[root.join("Documents")], false).unwrap();
        let Request::Organize { groups } = request else {
            panic!("not an organize");
        };
        assert_eq!(groups.len(), 1);
        let moving: Vec<_> = groups[0].items.iter().map(|item| &item.path).collect();
        assert_eq!(moving, [&root.join("a.pdf"), &root.join("b.pdf")]);
    }

    #[test]
    fn emptying_the_trash_holds_the_exact_items_it_counted() {
        let (_dir, root) = folder();
        let trash = root.join("Trash");
        fs::create_dir(&trash).unwrap();
        for name in [".DS_Store", ".hidden", "old.txt"] {
            fs::write(trash.join(name), name).unwrap();
        }
        let desk = desk();
        begin(&desk, 7);
        let run = Run {
            id: 7,
            desk: &desk,
            progress: Arc::default(),
            mount: Arc::default(),
        };
        let answer = count_trash(&run, &trash, &[]).unwrap();
        assert_eq!(answer, br#"{"items":2,"hidden":1}"#);
        let counted = [".hidden", "old.txt"].map(|name| ops::TrashItem {
            path: trash.join(name),
            id: disk::id(&trash.join(name)).unwrap(),
        });
        fs::rename(trash.join("old.txt"), root.join("kept.txt")).unwrap();
        fs::write(trash.join("old.txt"), "another").unwrap();
        fs::write(trash.join("new.txt"), "new").unwrap();
        let Request::EmptyTrash { items } = held(&desk, 7) else {
            panic!("not Empty Trash");
        };
        assert_eq!(items, counted);

        count_trash(&run, &root.join("missing"), &[]).unwrap();
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&trash, &link).unwrap();
            desk.replies.take(7);
            let why = count_trash(&run, &link, &[]).unwrap_err();
            assert!(why.contains("isn't the Trash folder it was"), "{why}");
            assert!(desk.replies.take(7).is_none());
        }
    }
}
