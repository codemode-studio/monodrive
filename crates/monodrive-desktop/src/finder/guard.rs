//! Hands Show in Finder back if Monodrive is deleted while it has it: to the
//! app that had it before, if that's still installed, or else to Finder.
//! See `docs/finder.md`.

use std::path::{Path, PathBuf};
use std::process::Command;

const SCRIPT: &str = r#"sleep "$1"
[ -e "$2" ] && exit 0
if [ "$(defaults read -g NSFileViewer 2>/dev/null)" = "$3" ]; then
  if [ -n "$PREVIOUS_VIEWER" ] && [ -e "$PREVIOUS_APP" ]; then
    defaults write -g NSFileViewer -string "$PREVIOUS_VIEWER"
  else
    defaults delete -g NSFileViewer
  fi
fi
rm -f "$4"
launchctl bootout "gui/$(id -u)/$5"
"#;

const WAIT: &str = "10";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Previous {
    pub(super) id: String,
    pub(super) app: PathBuf,
}

const PREVIOUS_VIEWER: &str = "PREVIOUS_VIEWER";
const PREVIOUS_APP: &str = "PREVIOUS_APP";

pub(super) struct Guard {
    pub(super) id: String,
    label: String,
    app: PathBuf,
    plist: PathBuf,
}

impl Guard {
    pub(super) fn new(id: String, app: PathBuf, home: &Path) -> Self {
        let label = format!("{id}.show-in-finder");
        let plist = home.join(format!("Library/LaunchAgents/{label}.plist"));
        Self {
            id,
            label,
            app,
            plist,
        }
    }

    pub(super) fn install(&self, previous: Option<&Previous>) -> Result<(), String> {
        let failed = |why: std::io::Error| format!("Couldn't add Monodrive's login item: {why}");
        if let Some(folder) = self.plist.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        std::fs::write(&self.plist, self.plist_text(previous)).map_err(failed)?;
        self.unload();
        let loaded = Command::new("/bin/launchctl")
            .arg("bootstrap")
            .arg(domain())
            .arg(&self.plist)
            .output()
            .map_err(failed)?;
        if loaded.status.success() {
            Ok(())
        } else {
            let why = String::from_utf8_lossy(&loaded.stderr);
            Err(format!(
                "Couldn't add Monodrive's login item: {}",
                why.trim()
            ))
        }
    }

    pub(super) fn remove(&self) {
        self.unload();
        #[expect(
            clippy::disallowed_methods,
            reason = "Monodrive's own launchd agent, which it wrote, not one of the user's files."
        )]
        let _ = std::fs::remove_file(&self.plist);
    }

    pub(super) fn previous(&self) -> Option<Previous> {
        let read = |key: &str| {
            let out = Command::new("/usr/bin/plutil")
                .args(["-extract", &format!("EnvironmentVariables.{key}"), "raw"])
                .args(["-o", "-"])
                .arg(&self.plist)
                .output()
                .ok()?;
            let value = String::from_utf8(out.stdout).ok()?;
            out.status
                .success()
                .then(|| value.strip_suffix('\n').unwrap_or(&value).to_string())
        };
        Some(Previous {
            id: read(PREVIOUS_VIEWER)?,
            app: read(PREVIOUS_APP)?.into(),
        })
    }

    fn unload(&self) {
        let _ = Command::new("/bin/launchctl")
            .arg("bootout")
            .arg(format!("{}/{}", domain(), self.label))
            .output();
    }

    fn plist_text(&self, previous: Option<&Previous>) -> String {
        let text = |path: &Path| xml(&path.to_string_lossy());
        let environment = previous.map_or_else(String::new, |previous| {
            format!(
                "<key>EnvironmentVariables</key><dict><key>{PREVIOUS_VIEWER}</key><string>{}</string><key>{PREVIOUS_APP}</key><string>{}</string></dict>\n",
                xml(&previous.id),
                text(&previous.app),
            )
        });
        let folder = self.app.parent().unwrap_or(&self.app);
        let arguments = [
            "/bin/sh".to_string(),
            "-c".into(),
            xml(SCRIPT),
            "monodrive-show-in-finder".into(),
            WAIT.into(),
            text(&self.app),
            xml(&self.id),
            text(&self.plist),
            xml(&self.label),
        ]
        .map(|argument| format!("<string>{argument}</string>"))
        .join("");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{label}</string>
<key>AssociatedBundleIdentifiers</key><array><string>{id}</string></array>
<key>ProgramArguments</key><array>{arguments}</array>
<key>WatchPaths</key><array><string>{folder}</string></array>
<key>RunAtLoad</key><true/>
{environment}</dict></plist>
"#,
            label = xml(&self.label),
            id = xml(&self.id),
            folder = text(folder),
        )
    }
}

fn domain() -> String {
    // SAFETY: getuid has no preconditions and can't fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
