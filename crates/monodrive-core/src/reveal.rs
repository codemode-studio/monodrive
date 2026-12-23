//! What to show for another app's request to reveal files or open folders.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, serde::Deserialize, Debug, PartialEq, Eq)]
pub enum Asker {
    /// Another app's Show in Finder, or `open -a Monodrive <path>`.
    ShowInFinder,
    /// Open in Monodrive, in Finder's right-click menu.
    Service,
    /// Send with LocalSend, in another app's share menu.
    LocalSend,
    /// Another launch, of the app without a folder: a new window.
    #[cfg(target_os = "linux")]
    Launch,
    /// FileManager1's ShowItems: each item selected in its folder, folders
    /// too.
    #[cfg(target_os = "linux")]
    ShowItems,
    /// FileManager1's ShowItemProperties: selected, with Get Info open.
    #[cfg(target_os = "linux")]
    Properties,
}

/// Where a request takes the window: a folder, and what to select in it.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct Move {
    pub folder: PathBuf,
    pub select: Vec<PathBuf>,
    pub new_tab: bool,
    /// Get Info opens on what's selected.
    pub info: bool,
}

/// Turns what was asked for into moves. A file shows selected in its folder,
/// and a folder opens in a new tab, so where the window was survives. Show
/// in Finder keeps the current tab for files, which share one folder there:
/// files elsewhere are left out. Open in Monodrive opens a tab for each
/// folder the files are in, since they were picked on purpose.
fn plan(items: Vec<(PathBuf, bool)>, from: Asker) -> Vec<Move> {
    let mut files: Vec<Move> = Vec::new();
    let mut folders = Vec::new();
    let opens_folders = from_opens_folders(from);
    for (path, is_folder) in items {
        if is_folder && opens_folders {
            folders.push(Move {
                folder: path,
                select: Vec::new(),
                new_tab: true,
                info: false,
            });
            continue;
        }
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            continue;
        };
        match files.iter_mut().find(|group| group.folder == parent) {
            Some(group) => group.select.push(path),
            None => {
                // Each folder of what's named gets a tab, past the first.
                let new_tab = from == Asker::Service || (!opens_folders && !files.is_empty());
                files.push(Move {
                    folder: parent,
                    select: vec![path],
                    new_tab,
                    info: shows_info(from),
                });
            }
        }
    }
    if from == Asker::ShowInFinder {
        files.truncate(1);
    }
    files.extend(folders);
    files
}

/// Whether `from` opens a folder it names, rather than selecting it.
fn from_opens_folders(from: Asker) -> bool {
    match from {
        #[cfg(target_os = "linux")]
        Asker::ShowItems | Asker::Properties => false,
        _ => true,
    }
}

/// Whether `from` asked for Get Info.
fn shows_info(from: Asker) -> bool {
    match from {
        #[cfg(target_os = "linux")]
        Asker::Properties => true,
        _ => false,
    }
}

/// Groups an external request by folder, selecting packages and links in
/// their parents. Reads the disk, so call it off the UI thread.
pub fn targets(paths: Vec<PathBuf>, from: Asker) -> Vec<Move> {
    let items = paths
        .into_iter()
        .map(|path| {
            let is_folder = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
            #[cfg(target_os = "macos")]
            let is_folder = is_folder && !crate::info::package_by_extension(&path);
            (path, is_folder)
        })
        .collect();
    plan(items, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(paths: &[(&str, bool)]) -> Vec<(PathBuf, bool)> {
        paths
            .iter()
            .map(|(path, folder)| (PathBuf::from(path), *folder))
            .collect()
    }

    fn to(folder: &str, select: &[&str], new_tab: bool) -> Move {
        Move {
            folder: folder.into(),
            select: select.iter().map(PathBuf::from).collect(),
            new_tab,
            info: false,
        }
    }

    #[test]
    fn show_in_finder_selects_files_here_and_opens_folders_in_tabs() {
        let asked = items(&[
            ("/a/one.txt", false),
            ("/b/docs", true),
            ("/a/two.txt", false),
            ("/c/three.txt", false),
        ]);
        assert_eq!(
            plan(asked, Asker::ShowInFinder),
            [
                to("/a", &["/a/one.txt", "/a/two.txt"], false),
                to("/b/docs", &[], true),
            ]
        );
    }

    #[test]
    fn open_in_monodrive_gives_each_folder_a_tab() {
        let asked = items(&[
            ("/a/one.txt", false),
            ("/c/three.txt", false),
            ("/b/docs", true),
        ]);
        assert_eq!(
            plan(asked, Asker::Service),
            [
                to("/a", &["/a/one.txt"], true),
                to("/c", &["/c/three.txt"], true),
                to("/b/docs", &[], true),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn show_items_selects_folders_in_theirs_and_properties_opens_get_info() {
        let asked = || {
            items(&[
                ("/b/docs", true),
                ("/b/notes.txt", false),
                ("/c/more.txt", false),
            ])
        };
        assert_eq!(
            plan(asked(), Asker::ShowItems),
            [
                to("/b", &["/b/docs", "/b/notes.txt"], false),
                to("/c", &["/c/more.txt"], true),
            ]
        );
        let info = |to: Move| Move { info: true, ..to };
        assert_eq!(
            plan(asked(), Asker::Properties),
            [
                info(to("/b", &["/b/docs", "/b/notes.txt"], false)),
                info(to("/c", &["/c/more.txt"], true)),
            ]
        );
    }
}
