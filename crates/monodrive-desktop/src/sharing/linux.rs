use super::Discoverable;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use url::Url;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

pub(crate) fn read_airdrop() -> (String, Option<Discoverable>) {
    (String::new(), None)
}

pub(crate) fn open_airdrop_settings() {}

pub(crate) fn share(
    _paths: &[PathBuf],
    _x: f32,
    _y: f32,
    _localsend: Option<Box<dyn Fn() + Send + Sync>>,
) -> Result<(), String> {
    Err("Share is only on macOS.".into())
}

pub(crate) fn send_airdrop(_paths: &[PathBuf]) -> Result<(), String> {
    Err("AirDrop is only on macOS.".into())
}

/// Opens the desktop's file or folder chooser via XDG Desktop Portal, falling
/// back to `zenity` or `kdialog` when no portal answers.
pub(crate) fn choose_paths(
    files: bool,
    directories: bool,
    multiple: bool,
    prompt: &str,
) -> Result<Option<Vec<PathBuf>>, String> {
    let dir_only = directories && !files;
    if let Ok(chosen) = portal_choose(dir_only, multiple, prompt) {
        return Ok(chosen);
    }
    if let Some(chosen) = zenity_choose(dir_only, multiple, prompt) {
        return Ok(chosen);
    }
    if let Some(chosen) = kdialog_choose(dir_only, multiple, prompt) {
        return Ok(chosen);
    }
    Err("No file chooser is available on this desktop.".into())
}

fn portal_choose(
    directory: bool,
    multiple: bool,
    prompt: &str,
) -> Result<Option<Vec<PathBuf>>, String> {
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
    )
    .map_err(|e| e.to_string())?;

    let token = format!(
        "monodrive_pick_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let sender = conn
        .unique_name()
        .ok_or("No D-Bus unique name.")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let request_obj = ObjectPath::try_from(request_path.as_str()).map_err(|e| e.to_string())?;
    let req_proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        request_obj,
        "org.freedesktop.portal.Request",
    )
    .map_err(|e| e.to_string())?;
    let mut responses = req_proxy
        .receive_signal("Response")
        .map_err(|e| e.to_string())?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("directory", Value::from(directory));
    options.insert("multiple", Value::from(multiple));
    options.insert("accept_label", Value::from(prompt));

    let title = if directory {
        "Choose Folder"
    } else {
        "Choose Files"
    };
    let _: OwnedObjectPath = proxy
        .call("OpenFile", &("", title, options))
        .map_err(|e| e.to_string())?;

    let Some(signal) = responses.next() else {
        return Ok(None);
    };
    let (code, results): (u32, HashMap<String, OwnedValue>) =
        signal.body().deserialize().map_err(|e| e.to_string())?;
    if code != 0 {
        return Ok(None);
    }
    let uris: Vec<String> = results
        .get("uris")
        .and_then(|v| <Vec<String>>::try_from(v.clone()).ok())
        .unwrap_or_default();
    let paths: Vec<PathBuf> = uris
        .into_iter()
        .filter_map(|uri| Url::parse(&uri).ok()?.to_file_path().ok())
        .collect();
    Ok(Some(paths))
}

fn zenity_choose(directory: bool, multiple: bool, prompt: &str) -> Option<Option<Vec<PathBuf>>> {
    let mut cmd = Command::new("zenity");
    cmd.args(["--file-selection", "--separator=\n", "--ok-label", prompt]);
    if directory {
        cmd.arg("--directory");
    }
    if multiple {
        cmd.arg("--multiple");
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return Some(None);
    }
    let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect();
    Some(Some(paths))
}

fn kdialog_choose(directory: bool, multiple: bool, _prompt: &str) -> Option<Option<Vec<PathBuf>>> {
    let mut cmd = Command::new("kdialog");
    if directory {
        cmd.arg("--getexistingdirectory");
    } else {
        cmd.arg("--getopenfilename");
        if multiple {
            cmd.args(["--multiple", "--separate-output"]);
        }
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return Some(None);
    }
    let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect();
    Some(Some(paths))
}
