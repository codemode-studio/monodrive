//! Adapter over `monodrive_core::agents` for Blood's Settings page.

use monodrive_core::agents::{self, Action, Harness, Setup};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Agent {
    pub(crate) name: String,
    pub(crate) detected: bool,
    pub(crate) added: bool,
    pub(crate) manual: String,
    pub(crate) adds: String,
    pub(crate) then: String,
    pub(crate) icon: String,
}

pub(crate) fn list() -> Vec<Agent> {
    list_in(agents::home().as_deref(), &agents::exe())
}

pub(crate) fn apply(name: &str, add: bool) -> Result<Vec<Agent>, String> {
    apply_in(name, add, agents::home().as_deref(), &agents::exe())
}

fn list_in(home: Option<&Path>, exe: &str) -> Vec<Agent> {
    Harness::ALL
        .into_iter()
        .map(|harness| Agent {
            name: harness.name().to_string(),
            detected: home.is_some_and(|dir| harness.present_in(dir)),
            added: home.is_some_and(|dir| harness.added_in(dir)),
            manual: manual(harness.setup(exe)),
            adds: harness.adds(),
            then: harness.then().to_string(),
            icon: harness.icon().to_string(),
        })
        .collect()
}

fn apply_in(name: &str, add: bool, home: Option<&Path>, exe: &str) -> Result<Vec<Agent>, String> {
    let harness = Harness::by_name(name).ok_or_else(|| format!("Unknown agent: {name}"))?;
    let home = home.ok_or("HOME isn't set.")?;
    let action = if add { Action::Add } else { Action::Remove };
    harness.apply(action, exe, home)?;
    Ok(list_in(Some(home), exe))
}

fn manual(setup: Setup) -> String {
    match setup {
        Setup::Command(command) => command,
        Setup::Config { file, json } => format!("{file}\n{json}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_reports_all_harnesses_and_serializes_expected_fields() {
        let home = tempfile::tempdir().unwrap();
        let cursor_dir = home.path().join(".cursor");
        std::fs::create_dir_all(&cursor_dir).unwrap();

        let items = list_in(Some(home.path()), "/bin/monodrive");
        assert_eq!(items.len(), Harness::ALL.len());

        let cursor = items.iter().find(|a| a.name == "Cursor").unwrap();
        assert!(cursor.detected);
        assert!(!cursor.added);
        assert!(cursor.manual.starts_with("~/.cursor/mcp.json\n"));
        assert!(cursor.manual.contains("/bin/monodrive"));

        let claude = items.iter().find(|a| a.name == "Claude Code").unwrap();
        assert!(!claude.detected);
        assert!(!claude.added);
        assert!(claude.manual.starts_with("claude mcp add --scope user "));

        let value = serde_json::to_value(cursor).unwrap();
        let obj = value.as_object().unwrap();
        assert_eq!(obj.len(), 7);
        assert_eq!(obj.get("name").and_then(|v| v.as_str()), Some("Cursor"));
        assert_eq!(obj.get("detected").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(obj.get("added").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(
            obj.get("manual").and_then(|v| v.as_str()),
            Some(cursor.manual.as_str())
        );
        assert_eq!(
            obj.get("icon").and_then(|v| v.as_str()),
            Some("agent-cursor")
        );

        let no_home = list_in(None, "/bin/monodrive");
        assert!(no_home.iter().all(|a| !a.detected && !a.added));
    }

    #[test]
    fn apply_updates_json_config_and_returns_refreshed_list() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".cursor/mcp.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}}}"#,
        )
        .unwrap();

        let after_add = apply_in("Cursor", true, Some(home.path()), "/bin/monodrive").unwrap();
        let cursor = after_add.iter().find(|a| a.name == "Cursor").unwrap();
        assert!(cursor.detected);
        assert!(cursor.added);

        let after_remove = apply_in("Cursor", false, Some(home.path()), "/bin/monodrive").unwrap();
        let cursor = after_remove.iter().find(|a| a.name == "Cursor").unwrap();
        assert!(cursor.detected);
        assert!(!cursor.added);

        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"theme\": \"dark\""));
        assert!(saved.contains("\"other\""));
    }

    #[test]
    fn apply_rejects_unknown_agent_or_missing_home() {
        let home = tempfile::tempdir().unwrap();
        let err = apply_in("NotAnAgent", true, Some(home.path()), "/bin/monodrive").unwrap_err();
        assert!(err.contains("Unknown agent"), "{err}");

        let err = apply_in("Cursor", true, None, "/bin/monodrive").unwrap_err();
        assert_eq!(err, "HOME isn't set.");
    }
}
