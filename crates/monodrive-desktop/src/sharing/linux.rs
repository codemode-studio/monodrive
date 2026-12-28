//! The desktop's file chooser: the portal's, else zenity's or kdialog's.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// The files or folders someone picks, or `None` when they cancel.
pub(crate) fn choose_paths(
    files: bool,
    directories: bool,
    multiple: bool,
    prompt: &str,
) -> Result<Option<Vec<PathBuf>>, String> {
    let folders = directories && !files;
    if let Ok(chosen) = portal_choice(folders, multiple, prompt) {
        return Ok(chosen.map(|uris| {
            let paths = uris.iter().filter_map(|uri| url::Url::parse(uri).ok());
            paths.filter_map(|uri| uri.to_file_path().ok()).collect()
        }));
    }
    let mut zenity = Command::new("zenity");
    zenity.args(["--file-selection", "--separator=\n", "--ok-label", prompt]);
    let mut kdialog = Command::new("kdialog");
    if folders {
        zenity.arg("--directory");
        kdialog.arg("--getexistingdirectory");
    } else {
        kdialog.arg("--getopenfilename");
    }
    if multiple {
        zenity.arg("--multiple");
        if !folders {
            kdialog.args(["--multiple", "--separate-output"]);
        }
    }
    let answered = [zenity, kdialog]
        .iter_mut()
        .find_map(|chooser| chooser.stdin(Stdio::null()).output().ok())
        .ok_or("No file chooser is available on this desktop.")?;
    Ok(answered.status.success().then(|| {
        let chosen = String::from_utf8_lossy(&answered.stdout);
        let lines = chosen.lines().filter(|line| !line.is_empty());
        lines.map(PathBuf::from).collect()
    }))
}

fn portal_choice(
    directory: bool,
    multiple: bool,
    prompt: &str,
) -> Result<Option<Vec<String>>, String> {
    use std::collections::HashMap;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
    let title = if directory {
        "Choose Folder"
    } else {
        "Choose Files"
    };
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
    Ok(Some(uris))
}
