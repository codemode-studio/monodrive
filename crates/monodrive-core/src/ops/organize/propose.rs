//! The rules for where a folder's files go.

use super::{Group, Listing, list};
use crate::disk::check_name;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How many files must share a name's start before they count as a series.
const SERIES: usize = 3;
/// Starts that say which camera, not what the pictures are of.
const CAMERA: [&str; 6] = ["img", "dsc", "dscn", "pxl", "mvimg", "screenshot"];

/// What `propose` found: groups to move, and how many it left in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub folder: PathBuf,
    pub groups: Vec<Group>,
    /// Files no rule placed.
    pub unplaced: usize,
}

impl Group {
    /// The destination's name.
    pub fn name(&self) -> String {
        self.folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

enum Rule {
    Screenshots,
    Installers,
    Series(String),
    Kind(&'static str, &'static str),
}

impl Rule {
    fn folder(&self) -> String {
        match self {
            Rule::Screenshots => "Screenshots".into(),
            Rule::Installers => "Installers".into(),
            Rule::Series(start) => start.clone(),
            Rule::Kind(folder, _) => (*folder).into(),
        }
    }

    fn reason(&self) -> String {
        match self {
            Rule::Screenshots => "macOS marked these as screenshots".into(),
            Rule::Installers => "Disk images and installers".into(),
            Rule::Series(start) => format!("Names starting with \"{start}\""),
            Rule::Kind(_, what) => (*what).into(),
        }
    }
}

fn kind(extension: &str) -> Option<Rule> {
    let (folder, what) = match extension {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "tif" | "tiff" | "bmp"
        | "svg" | "raw" | "cr2" | "nef" | "arw" | "dng" => {
            ("Images", "Pictures, by their extension")
        }
        "mp4" | "mov" | "m4v" | "mkv" | "webm" | "avi" | "mpg" | "mpeg" | "3gp" => {
            ("Videos", "Videos, by their extension")
        }
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "aiff" | "ogg" | "opus" => {
            ("Audio", "Audio, by its extension")
        }
        "pdf" | "doc" | "docx" | "pages" | "rtf" | "txt" | "md" | "odt" | "xls" | "xlsx"
        | "numbers" | "csv" | "ppt" | "pptx" | "key" => {
            ("Documents", "Documents, by their extension")
        }
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => {
            ("Archives", "Archives, by their extension")
        }
        _ => return None,
    };
    Some(Rule::Kind(folder, what))
}

/// The start of a name like `invoice-2026-03`, up to the first digit: its
/// words, if it has any and they aren't a camera's.
fn series_start(name: &str) -> Option<String> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let digit = stem.find(|c: char| c.is_ascii_digit())?;
    let start = stem[..digit].trim_matches(|c: char| !c.is_alphanumeric());
    let lower = start.to_lowercase();
    (start.chars().count() >= 3 && !CAMERA.contains(&lower.as_str())).then(|| {
        let mut chars = start.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    })
}

/// What sorting `folder` would do. Reads the folder and changes nothing.
pub fn propose(folder: &Path) -> Result<Proposal, String> {
    let Listing { folders, files } = list(folder)?;
    let existing: HashMap<String, String> = folders
        .into_iter()
        .map(|name| (name.to_lowercase(), name))
        .collect();
    let mut starts: HashMap<String, usize> = HashMap::new();
    for file in &files {
        if let Some(start) = series_start(&file.name) {
            *starts.entry(start).or_default() += 1;
        }
    }

    let mut groups: Vec<Group> = Vec::new();
    let mut unplaced = 0;
    for file in files {
        let extension = Path::new(&file.name)
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let rule = if file.screenshot {
            Some(Rule::Screenshots)
        } else if ["dmg", "pkg", "mpkg"].contains(&extension.as_str()) {
            Some(Rule::Installers)
        } else if let Some(start) = series_start(&file.name).filter(|s| starts[s] >= SERIES) {
            Some(Rule::Series(start))
        } else {
            kind(&extension)
        };
        let Some(rule) = rule else {
            unplaced += 1;
            continue;
        };
        let wanted = rule.folder();
        // An existing folder of that name is where they go, as it's spelled.
        let name = existing
            .get(&wanted.to_lowercase())
            .cloned()
            .unwrap_or(wanted);
        if check_name(&name).is_err() {
            unplaced += 1;
            continue;
        }
        let Some(member) = file.member else {
            unplaced += 1;
            continue;
        };
        let destination = folder.join(&name);
        match groups.iter_mut().find(|g| g.folder == destination) {
            Some(group) => group.items.push(member),
            None => groups.push(Group {
                folder: destination,
                reason: rule.reason(),
                items: vec![member],
            }),
        }
    }
    groups.sort_by(|a, b| {
        b.items
            .len()
            .cmp(&a.items.len())
            .then(a.folder.cmp(&b.folder))
    });
    Ok(Proposal {
        folder: folder.to_path_buf(),
        groups,
        unplaced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touched(names: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::paths::canonical(dir.path()).unwrap();
        for name in names {
            std::fs::write(folder.join(name), name).unwrap();
        }
        (dir, folder)
    }

    fn sorted(proposal: &Proposal) -> Vec<(String, Vec<String>)> {
        proposal
            .groups
            .iter()
            .map(|group| {
                let names = group.items.iter().map(|item| {
                    item.path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                });
                (group.name(), names.collect())
            })
            .collect()
    }

    #[test]
    fn each_rule_places_files_and_the_rest_stay() {
        let (_dir, folder) = touched(&[
            "a.jpg",
            "IMG_1.jpg",
            "IMG_2.jpg",
            "IMG_3.jpg",
            "setup.dmg",
            "invoice-2026-01.pdf",
            "invoice-2026-02.pdf",
            "invoice-2026-03.pdf",
            "report.pdf",
            "mystery.xyz",
            ".hidden.jpg",
        ]);
        let proposal = propose(&folder).unwrap();
        assert_eq!(
            sorted(&proposal),
            [
                (
                    "Images".to_string(),
                    vec!["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg", "a.jpg"]
                        .into_iter()
                        .map(String::from)
                        .collect::<Vec<_>>()
                ),
                (
                    "Invoice".to_string(),
                    vec![
                        "invoice-2026-01.pdf".to_string(),
                        "invoice-2026-02.pdf".to_string(),
                        "invoice-2026-03.pdf".to_string()
                    ]
                ),
                ("Documents".to_string(), vec!["report.pdf".to_string()]),
                ("Installers".to_string(), vec!["setup.dmg".to_string()]),
            ]
        );
        assert_eq!(proposal.unplaced, 1);
    }

    #[test]
    fn folders_and_links_stay_and_an_existing_folder_keeps_its_spelling() {
        let (_dir, folder) = touched(&["a.png"]);
        std::fs::create_dir(folder.join("images")).unwrap();
        std::fs::create_dir_all(folder.join("repo/.git")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("a.png"), folder.join("link.png")).unwrap();
        let proposal = propose(&folder).unwrap();
        assert_eq!(
            sorted(&proposal),
            [("images".to_string(), vec!["a.png".to_string()])]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_screenshot_goes_by_its_mark_not_its_extension() {
        let (_dir, folder) = touched(&["shot.png"]);
        use crate::os_ext::OsStrExt;
        let path = std::ffi::CString::new(folder.join("shot.png").as_os_str().as_bytes()).unwrap();
        // SAFETY: both strings end in NUL, and the value's length is given.
        let set = unsafe {
            libc::setxattr(
                path.as_ptr(),
                c"com.apple.metadata:kMDItemIsScreenCapture".as_ptr(),
                b"1".as_ptr().cast(),
                1,
                0,
                0,
            )
        };
        assert_eq!(set, 0);
        assert_eq!(sorted(&propose(&folder).unwrap())[0].0, "Screenshots");
    }
}
