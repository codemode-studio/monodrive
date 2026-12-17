//! Open With through the freedesktop.org specifications: desktop entries,
//! the shared MIME database's globs and subclasses, and `mimeapps.list`.
//! Launching goes through `gio launch`, which reads a desktop entry's `Exec`
//! line the way the desktop does, and changing a default through `xdg-mime`.

use super::App;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Every app whose desktop entry says it opens `file`'s type or a type that
/// type is a kind of, the default first.
pub fn can_open(file: &Path) -> Vec<App> {
    let types = types_of(file);
    let installed = entries();
    let default = default_id(&types, &installed);
    let mut apps: Vec<(bool, App)> = installed
        .into_values()
        .filter(|entry| entry.opens.iter().any(|mime| types.contains(mime)))
        .filter(|entry| !entry.hidden || default.as_deref() == Some(entry.id.as_str()))
        .map(|entry| (default.as_deref() != Some(entry.id.as_str()), entry.app()))
        .collect();
    apps.sort_by(|(a_later, a), (b_later, b)| {
        a_later
            .cmp(b_later)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps.into_iter().map(|(_, app)| app).collect()
}

/// The app `mimeapps.list` makes the default for `file`'s type, or the
/// first that can open it.
pub fn default_for(file: &Path) -> Option<App> {
    let types = types_of(file);
    let entries = entries();
    default_id(&types, &entries)
        .and_then(|id| entries.get(&id))
        .map(Entry::app)
        .or_else(|| can_open(file).into_iter().next())
}

/// The app with this desktop file ID, if it's installed.
pub fn with_bundle_id(id: &str) -> Option<App> {
    entries().get(id).map(Entry::app)
}

/// An installed desktop entry whose `StartupWMClass` matches `wm_class`, for
/// integrations such as AppImage managers that rename the `.desktop` file.
pub fn with_wm_class(wm_class: &str) -> Option<App> {
    let mut matches: Vec<Entry> = entries()
        .into_values()
        .filter(|entry| !entry.hidden && entry.wm_class.as_deref() == Some(wm_class))
        .collect();
    matches.sort_by(|a, b| a.id.cmp(&b.id));
    matches.first().map(Entry::app)
}

/// Opens `files` in the app whose desktop entry is at `app`.
pub fn open_with(files: &[PathBuf], app: &Path) -> Result<(), String> {
    // The app gio starts keeps whatever output gio had, so nothing is piped
    // back: reading it would wait until the app quits.
    let status = std::process::Command::new("gio")
        .arg("launch")
        .arg(app)
        .args(files)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("{}: couldn't run gio: {e}", app.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{}: it couldn't be opened.", app.display()))
    }
}

/// Makes the app whose desktop entry is at `app` the default for every file
/// of `like`'s type, in the user's `mimeapps.list`.
pub fn make_default(app: &Path, like: &Path) -> Result<(), String> {
    let id = entries()
        .into_values()
        .find(|entry| entry.path == app)
        .map(|entry| entry.id)
        .ok_or_else(|| format!("{}: not an installed desktop entry", app.display()))?;
    let mime = types_of(like)
        .into_iter()
        .next()
        .ok_or_else(|| format!("{}: its type isn't known", like.display()))?;
    let out = std::process::Command::new("xdg-mime")
        .arg("default")
        .arg(&id)
        .arg(&mime)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{}: couldn't run xdg-mime: {e}", app.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{}: {}",
            app.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // xdg-mime writes the shared list, which a desktop's own list overrides.
    if default_id(std::slice::from_ref(&mime), &entries()).as_deref() != Some(id.as_str()) {
        return Err(format!(
            "{}: your desktop's own mimeapps.list still names another app for {mime}.",
            app.display()
        ));
    }
    Ok(())
}

struct Entry {
    id: String,
    name: String,
    path: PathBuf,
    opens: Vec<String>,
    wm_class: Option<String>,
    /// `NoDisplay`: an app that opens files but isn't listed on its own.
    hidden: bool,
}

impl Entry {
    fn app(&self) -> App {
        App {
            name: self.name.clone(),
            bundle_id: Some(self.id.clone()),
            path: self.path.clone(),
        }
    }
}

/// `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`, most important first.
fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(system.split(':').map(PathBuf::from))
        .collect()
}

/// Every installed desktop entry by its desktop file ID; the first found
/// for an ID wins, as the specification asks.
fn entries() -> HashMap<String, Entry> {
    let mut found: HashMap<String, Option<Entry>> = HashMap::new();
    for dir in data_dirs() {
        let root = dir.join("applications");
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            let Ok(items) = std::fs::read_dir(&folder) else {
                continue;
            };
            for item in items.filter_map(Result::ok) {
                let path = item.path();
                if item.file_type().is_ok_and(|kind| kind.is_dir()) {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "desktop") {
                    continue;
                }
                let Ok(relative) = path.strip_prefix(&root) else {
                    continue;
                };
                let id = relative.to_string_lossy().replace('/', "-");
                if found.contains_key(&id) {
                    continue;
                }
                if let Some(entry) = read_entry(&path, id.clone()) {
                    found.insert(id, entry);
                }
            }
        }
    }
    found
        .into_iter()
        .filter_map(|(id, entry)| Some((id, entry?)))
        .collect()
}

/// Key/value pairs from the `[Desktop Entry]` group of a `.desktop` file.
fn desktop_entry_keys(text: &str) -> HashMap<&str, &str> {
    let mut in_entry = false;
    let mut keys = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            keys.entry(key.trim()).or_insert(value.trim());
        }
    }
    keys
}

/// The `Icon` a `.desktop` entry names in `[Desktop Entry]`: an icon theme
/// name or an absolute path to an image file.
pub fn desktop_icon(path: &Path) -> Option<String> {
    if path.extension().is_none_or(|ext| ext != "desktop") {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let keys = desktop_entry_keys(&text);
    keys.get("Icon")
        .copied()
        .filter(|icon| !icon.is_empty())
        .map(str::to_owned)
}

/// A desktop entry's application, or `None` for one that's hidden or not
/// an application, which still shadows entries with its ID further down.
fn read_entry(path: &Path, id: String) -> Option<Option<Entry>> {
    let text = std::fs::read_to_string(path).ok()?;
    let keys = desktop_entry_keys(&text);
    let yes = |key| keys.get(key).is_some_and(|value| *value == "true");
    if keys.get("Type") != Some(&"Application") || yes("Hidden") {
        return Some(None);
    }
    Some(Some(Entry {
        name: keys.get("Name")?.to_string(),
        opens: keys
            .get("MimeType")
            .map(|types| {
                types
                    .split(';')
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        hidden: yes("NoDisplay"),
        wm_class: keys.get("StartupWMClass").map(|class| (*class).to_owned()),
        path: path.to_path_buf(),
        id,
    }))
}

/// The desktop file ID `mimeapps.list` names as the default for the first
/// of `types` that has one.
fn default_id(types: &[String], installed: &HashMap<String, Entry>) -> Option<String> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    let config_dirs = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    // Each folder's desktop-specific lists come before its own.
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(|desktop| format!("{}-mimeapps.list", desktop.to_lowercase()))
        .chain(["mimeapps.list".to_owned()])
        .collect();
    let folders: Vec<PathBuf> = config_home
        .into_iter()
        .chain(config_dirs.split(':').map(PathBuf::from))
        .chain(data_dirs().into_iter().map(|dir| dir.join("applications")))
        .collect();
    let defaults: Vec<HashMap<String, Vec<String>>> = folders
        .iter()
        .flat_map(|folder| desktops.iter().map(move |list| folder.join(list)))
        .filter_map(|list| std::fs::read_to_string(list).ok())
        .map(|text| defaults_in(&text))
        .collect();
    types.iter().find_map(|mime| {
        defaults
            .iter()
            .filter_map(|list| list.get(mime))
            .flatten()
            .find(|id| installed.contains_key(id.as_str()))
            .cloned()
    })
}

/// Each type's default apps in a `mimeapps.list`, in the order listed.
fn defaults_in(text: &str) -> HashMap<String, Vec<String>> {
    let mut in_defaults = false;
    let mut found = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_defaults = line == "[Default Applications]";
        } else if in_defaults && let Some((mime, apps)) = line.split_once('=') {
            let apps = apps
                .split(';')
                .map(str::trim)
                .filter(|app| !app.is_empty())
                .map(str::to_owned)
                .collect();
            found.insert(mime.trim().to_owned(), apps);
        }
    }
    found
}

/// `file`'s MIME type, then each type it's a kind of, from the shared MIME
/// database's globs: by name, which is how file managers type a listing.
fn types_of(file: &Path) -> Vec<String> {
    let mime = if file.is_dir() {
        "inode/directory".to_owned()
    } else {
        mime_by_name(file).unwrap_or_else(|| "application/octet-stream".into())
    };
    let parents = subclasses();
    let mut types = vec![mime];
    let mut i = 0;
    while let Some(mime) = types.get(i).cloned() {
        for parent in parents.get(&mime).into_iter().flatten() {
            if !types.contains(parent) {
                types.push(parent.clone());
            }
        }
        i += 1;
    }
    if types.iter().any(|mime| mime.starts_with("text/"))
        && !types.iter().any(|m| m == "text/plain")
    {
        types.push("text/plain".into());
    }
    types
}

fn mime_dirs() -> impl Iterator<Item = PathBuf> {
    data_dirs().into_iter().map(|dir| dir.join("mime"))
}

/// The best glob match for `file`'s name: the highest weight, then the
/// longest pattern, case-sensitive patterns before the rest.
pub(crate) fn mime_by_name(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_string_lossy().into_owned();
    let lower = name.to_lowercase();
    let mut best: Option<(u32, usize, String)> = None;
    for dir in mime_dirs() {
        let Ok(text) = std::fs::read_to_string(dir.join("globs2")) else {
            continue;
        };
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let mut fields = line.split(':');
            let (Some(weight), Some(mime), Some(glob)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let case_sensitive = fields.next().is_some_and(|flags| flags.contains("cs"));
            let subject = if case_sensitive { &name } else { &lower };
            let glob_cased = if case_sensitive {
                glob.to_owned()
            } else {
                glob.to_lowercase()
            };
            if !glob_matches(&glob_cased, subject) {
                continue;
            }
            let weight = weight.parse().unwrap_or(50);
            let better = best
                .as_ref()
                .is_none_or(|(w, len, _)| (weight, glob.len()) > (*w, *len));
            if better {
                best = Some((weight, glob.len(), mime.to_owned()));
            }
        }
    }
    best.map(|(_, _, mime)| mime)
}

/// The globs the database uses: a literal name, `*.ext`, or one with `*`,
/// `?` and `[…]` elsewhere, which are rare enough to match simply.
fn glob_matches(glob: &str, name: &str) -> bool {
    if let Some(suffix) = glob.strip_prefix('*')
        && !suffix.contains(['*', '?', '['])
    {
        return name.ends_with(suffix);
    }
    if !glob.contains(['*', '?', '[']) {
        return glob == name;
    }
    let glob: Vec<char> = glob.chars().collect();
    let name: Vec<char> = name.chars().collect();
    wildcard(&glob, &name)
}

/// Matches by moving through both once, going back only to just after the
/// last `*`, so no pattern makes it slow.
fn wildcard(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if glob.get(g) == Some(&'*') {
            star = Some((g + 1, n));
            g += 1;
            continue;
        }
        if let Some(next) = step(glob, g, name[n]) {
            g = next;
            n += 1;
            continue;
        }
        let Some((after, from)) = star else {
            return false;
        };
        star = Some((after, from + 1));
        g = after;
        n = from + 1;
    }
    glob[g..].iter().all(|c| *c == '*')
}

/// Where the pattern goes on from once the part at `g` takes `c`, if it does.
fn step(glob: &[char], g: usize, c: char) -> Option<usize> {
    match glob.get(g)? {
        '?' => Some(g + 1),
        '[' => match bracket(&glob[g + 1..]) {
            Some((set, after)) => in_set(set, c).then(|| glob.len() - after.len()),
            None => (c == '[').then_some(g + 1),
        },
        literal => (*literal == c).then_some(g + 1),
    }
}

/// What a `[…]` holds and what follows it, given what follows its `[`. A
/// `]` first in it is one of its characters.
fn bracket(glob: &[char]) -> Option<(&[char], &[char])> {
    let close = glob.iter().skip(1).position(|c| *c == ']')? + 1;
    Some((&glob[..close], &glob[close + 1..]))
}

fn in_set(set: &[char], c: char) -> bool {
    let (negated, set) = match set.split_first() {
        Some(('!' | '^', rest)) => (true, rest),
        _ => (false, set),
    };
    let mut found = false;
    let mut i = 0;
    while i < set.len() {
        if i + 2 < set.len() && set[i + 1] == '-' {
            found |= (set[i]..=set[i + 2]).contains(&c);
            i += 3;
        } else {
            found |= set[i] == c;
            i += 1;
        }
    }
    found != negated
}

/// Whether `name` matches the shell pattern `glob`, whatever their case.
pub fn name_matches(glob: &str, name: &str) -> bool {
    glob_matches(&glob.to_lowercase(), &name.to_lowercase())
}

/// The name patterns the shared MIME database gives files of `mime`, or of
/// a whole media type for `image/*`, and of each type that's a kind of it.
/// Reads the database: call it off the UI thread.
pub fn globs_for(mime: &str) -> Vec<String> {
    let parents = subclasses();
    let mut globs: Vec<String> = Vec::new();
    for dir in mime_dirs() {
        let Ok(text) = std::fs::read_to_string(dir.join("globs2")) else {
            continue;
        };
        for glob in globs_in(&text, mime, &parents) {
            if !globs.contains(&glob) {
                globs.push(glob);
            }
        }
    }
    globs
}

/// The patterns in a `globs2` file for files of `wanted`.
fn globs_in(globs2: &str, wanted: &str, parents: &HashMap<String, Vec<String>>) -> Vec<String> {
    globs2
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut fields = line.split(':');
            let (_weight, mime, glob) = (fields.next()?, fields.next()?, fields.next()?);
            is_a(mime, wanted, parents).then(|| glob.to_owned())
        })
        .collect()
}

/// Whether `mime` is `wanted`, in it when that's a `type/*`, or a kind of
/// it through the database's subclasses.
fn is_a(mime: &str, wanted: &str, parents: &HashMap<String, Vec<String>>) -> bool {
    let media = wanted.strip_suffix("/*");
    let mut lineage = vec![mime];
    let mut i = 0;
    while let Some(&mime) = lineage.get(i) {
        if mime == wanted || media.is_some_and(|media| mime.split('/').next() == Some(media)) {
            return true;
        }
        for parent in parents.get(mime).into_iter().flatten() {
            if !lineage.contains(&parent.as_str()) {
                lineage.push(parent);
            }
        }
        i += 1;
    }
    false
}

/// The icon theme names that draw a file named like `file`, best first:
/// its type's own icon, the database's generic one for it, then its media
/// type's.
pub fn icon_names(file: &Path) -> Vec<String> {
    let mime = mime_by_name(file).unwrap_or_else(|| "application/octet-stream".into());
    let mut names = vec![mime.replace('/', "-")];
    let generic = mime_dirs()
        .filter_map(|dir| std::fs::read_to_string(dir.join("generic-icons")).ok())
        .find_map(|text| {
            text.lines().find_map(|line| {
                let (listed, icon) = line.split_once(':')?;
                (listed == mime).then(|| icon.to_owned())
            })
        });
    names.extend(generic);
    let media = mime.split('/').next().unwrap_or("application");
    names.push(format!("{media}-x-generic"));
    names.push("text-x-generic".into());
    names
}

/// Each type's parents, from the database's `subclasses`.
fn subclasses() -> HashMap<String, Vec<String>> {
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    for dir in mime_dirs() {
        let Ok(text) = std::fs::read_to_string(dir.join("subclasses")) else {
            continue;
        };
        for line in text.lines() {
            if let Some((child, parent)) = line.split_once(' ') {
                parents
                    .entry(child.to_owned())
                    .or_default()
                    .push(parent.to_owned());
            }
        }
    }
    parents
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_by_extension_and_wildcard() {
        assert!(glob_matches("*.txt", "notes.txt"));
        assert!(!glob_matches("*.txt", "notes.txt.gz"));
        assert!(glob_matches("makefile", "makefile"));
        assert!(glob_matches("readme*", "readme.md"));
        assert!(glob_matches("*.[1-9]", "ls.1"));
        assert!(!glob_matches("*.[!1-9]", "ls.1"));
    }

    #[test]
    fn a_choosers_patterns_match_whatever_the_case() {
        assert!(name_matches("*.[pP][nN][gG]", "Shot.PNG"));
        assert!(name_matches("*.JPG", "photo.jpg"));
        assert!(!name_matches("*.png", "shot.png.txt"));
        assert!(name_matches("*", "anything"));
        assert!(name_matches("a*b*c", "aXbYc"));
        assert!(!name_matches("a*b*c", "aXbY"));
        assert!(name_matches("*.tar.*", "x.tar.gz"));
    }

    #[test]
    fn a_pattern_of_many_stars_stays_quick() {
        let glob = "*a".repeat(40) + "b";
        let name = "a".repeat(200);
        assert!(!name_matches(&glob, &name));
    }

    #[test]
    fn a_type_takes_its_subtypes_and_a_media_type_all_of_its_own() {
        let globs2 = "# comment\n50:image/png:*.png\n50:image/jpeg:*.jpg\n50:text/plain:*.txt\n50:text/rust:*.rs\n50:application/json:*.json\n";
        let parents = HashMap::from([
            ("text/rust".to_owned(), vec!["text/plain".to_owned()]),
            (
                "application/json".to_owned(),
                vec!["application/javascript".to_owned()],
            ),
            (
                "application/javascript".to_owned(),
                vec!["text/plain".to_owned()],
            ),
        ]);
        assert_eq!(globs_in(globs2, "image/*", &parents), ["*.png", "*.jpg"]);
        assert_eq!(
            globs_in(globs2, "text/plain", &parents),
            ["*.txt", "*.rs", "*.json"]
        );
        assert_eq!(globs_in(globs2, "image/png", &parents), ["*.png"]);
    }

    #[test]
    fn defaults_come_from_the_default_applications_group_only() {
        let list = "[Added Associations]\ntext/plain=b.desktop;\n[Default Applications]\ntext/plain=a.desktop;c.desktop;\n";
        assert_eq!(
            defaults_in(list).get("text/plain").map(Vec::as_slice),
            Some(&["a.desktop".to_owned(), "c.desktop".to_owned()][..])
        );
    }

    #[test]
    fn desktop_icon_reads_only_the_desktop_entry_group() {
        let dir = tempfile::tempdir().unwrap();
        let themed = dir.path().join("app.desktop");
        std::fs::write(
            &themed,
            "# Icon=commented\n[Desktop Entry]\nName=App\nIcon=kdenlive\n\n[Desktop Action new]\nIcon=other\n",
        )
        .unwrap();
        assert_eq!(desktop_icon(&themed).as_deref(), Some("kdenlive"));

        let absolute = dir.path().join("custom.desktop");
        std::fs::write(
            &absolute,
            "[Desktop Entry]\nName=Custom\nIcon=/opt/custom/icon.png\n",
        )
        .unwrap();
        assert_eq!(
            desktop_icon(&absolute).as_deref(),
            Some("/opt/custom/icon.png")
        );

        let empty = dir.path().join("empty.desktop");
        std::fs::write(&empty, "[Desktop Entry]\nName=Empty\nIcon=\n").unwrap();
        assert_eq!(desktop_icon(&empty), None);

        let plain = dir.path().join("notes.txt");
        std::fs::write(&plain, "[Desktop Entry]\nIcon=kdenlive\n").unwrap();
        assert_eq!(desktop_icon(&plain), None);
    }

    #[test]
    fn desktop_entry_keeps_startup_wm_class() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("appimagekit_abc-monodrive.desktop");
        std::fs::write(
            &file,
            "[Desktop Entry]\nType=Application\nName=Monodrive\nStartupWMClass=monodrive\nMimeType=inode/directory;\n",
        )
        .unwrap();
        let entry = read_entry(&file, "appimagekit_abc-monodrive.desktop".into())
            .unwrap()
            .unwrap();
        assert_eq!(entry.wm_class.as_deref(), Some("monodrive"));
    }
}
