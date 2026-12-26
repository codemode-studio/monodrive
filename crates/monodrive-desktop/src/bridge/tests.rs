use super::*;
use crate::service::Event;
use monodrive_core::worktrees::Git;
use std::process::Command;

pub(super) fn desk() -> Desk {
    Desk::new(
        Sender::new(|_, _: Event| {}),
        IndexGate::system(),
        Arc::default(),
        Arc::default(),
    )
}

pub(super) fn begin(desk: &Desk, run: u64) {
    lock(&desk.runs).insert(run, Stop::default());
}

#[test]
fn a_reviewed_removal_is_held_with_its_risk_under_the_requests_id() {
    let Ok(git) = Git::find() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = monodrive_core::paths::canonical(dir.path()).unwrap();
    let (main, linked) = (root.join("app"), root.join("fix"));
    std::fs::create_dir(&main).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new(&git.program)
            .arg("-C")
            .arg(&main)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["commit", "--allow-empty", "-m", "Start"]);
    run_git(&["worktree", "add", "-b", "fix", linked.to_str().unwrap()]);
    std::fs::write(linked.join("new.txt"), "x").unwrap();

    let desk = desk();
    let removal = |path: &Path| {
        serde_json::to_vec(&serde_json::json!({
            "Worktrees": { "ask": { "Removal": { "repo": linked, "path": path } } }
        }))
        .unwrap()
    };
    begin(&desk, 7);
    desk.answer(7, &removal(&linked)).unwrap().unwrap();
    begin(&desk, 8);
    desk.answer(8, &removal(&main)).unwrap().unwrap_err();
    assert!(desk.replies.take(8).is_none());

    let Some(Pending::Operation(ops::Request::RemoveWorktree {
        repo,
        path,
        confirmed,
        with_folder,
    })) = desk.replies.take(7)
    else {
        panic!("nothing held");
    };
    assert_eq!((repo, path), (main.join(".git"), linked.clone()));
    assert_eq!(confirmed.files, ["? new.txt"]);
    assert!(with_folder);

    std::fs::rename(&linked, root.join("parked")).unwrap();
    begin(&desk, 9);
    let gone = serde_json::json!({
        "Worktrees": { "ask": { "Removal": { "repo": main, "path": linked } } }
    });
    let gone = serde_json::to_vec(&gone).unwrap();
    desk.answer(9, &gone).unwrap().unwrap();
    assert!(matches!(
        desk.replies.take(9),
        Some(Pending::Operation(ops::Request::RemoveWorktree {
            with_folder: false,
            ..
        }))
    ));
}

#[test]
fn a_cancelled_or_ended_run_gets_no_answer() {
    let desk = desk();
    let ask = br#"{"Overview":{"ask":"Volumes"}}"#;
    begin(&desk, 7);
    assert!(desk.answer(7, ask).is_some());
    desk.cancel(7);
    assert!(desk.answer(7, ask).is_none());
    assert!(desk.answer(9, ask).is_none());
}

#[test]
fn saves_at_the_same_time_each_keep_what_the_other_changed() {
    let dir = tempfile::tempdir().unwrap();
    let desk = desk();
    let save = |run: u64| {
        begin(&desk, run);
        let settings = serde_json::json!({ (run.to_string()): run });
        let ask = serde_json::json!({
            "Settings": { "ask": { "Save": { "support": dir.path(), "settings": settings } } }
        });
        desk.answer(run, &serde_json::to_vec(&ask).unwrap())
            .unwrap()
            .unwrap();
    };
    std::thread::scope(|scope| {
        for lane in 0..4 {
            let save = &save;
            scope.spawn(move || (0..25).for_each(|n| save(lane * 25 + n)));
        }
    });
    let saved = crate::settings::read(&dir.path().join("settings.json")).unwrap();
    assert_eq!(saved.0.len(), 100);
}

#[test]
fn dismissing_a_request_stops_the_mount_it_waits_for() {
    let desk = desk();
    begin(&desk, 7);
    let mount = lock(&desk.runs)[&7].mount.clone();
    assert!(!mount.is_cancelled());
    desk.cancel(7);
    assert!(mount.is_cancelled());
}

#[test]
fn a_quota_and_a_server_cross_as_blood_reads_a_variants_value() {
    let quota = Some(monodrive_core::cloud::Quota::Free(5));
    assert_eq!(
        serde_json::to_string(&quota).unwrap(),
        r#"{"Free":{"0":5}}"#
    );
    let server = monodrive_core::servers::server("smb://nas/media").unwrap();
    assert_eq!(
        serde_json::to_string(&server).unwrap(),
        r#"{"Smb":{"0":"smb://nas/media"}}"#
    );
}
