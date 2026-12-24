//! Adapter over `monodrive_core::agents` for Blood's Settings page.

use crate::details::Picture;
use monodrive_core::{
    agents::{self, Action, Harness, Setup},
    mcp::{Profile, TOOLS},
};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Agent {
    pub(crate) name: String,
    pub(crate) icon: String,
    pub(crate) detected: bool,
    pub(crate) added: bool,
    pub(crate) adds: String,
    pub(crate) then: String,
    pub(crate) step: String,
    pub(crate) code: String,
    pub(crate) manual: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct McpTool {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) core: bool,
    pub(crate) localsend: bool,
}

pub(crate) fn mcp_command() -> String {
    format!("{} mcp", agents::shell_quote(&agents::exe()))
}

pub(crate) fn mcp_tools() -> Vec<McpTool> {
    TOOLS
        .iter()
        .filter(|tool| tool.is_here())
        .map(|tool| McpTool {
            name: tool.name,
            description: tool.description,
            core: tool.profile == Profile::Core,
            localsend: tool.is_localsend(),
        })
        .collect()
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
        .map(|harness| {
            let setup = harness.setup(exe);
            let (step, code, manual) = match setup {
                Setup::Command(command) => {
                    ("Run in a terminal".to_string(), command.clone(), command)
                }
                Setup::Config { file, json } => (
                    format!("Add to {file}"),
                    json.clone(),
                    format!("{file}\n{json}"),
                ),
            };
            Agent {
                name: harness.name().to_string(),
                icon: harness.icon().to_string(),
                detected: home.is_some_and(|dir| harness.present_in(dir)),
                added: home.is_some_and(|dir| harness.added_in(dir)),
                adds: harness.adds(),
                then: harness.then().to_string(),
                step,
                code,
                manual,
            }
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

fn icon_svg(name: &str) -> Option<&'static str> {
    Some(match name {
        "agent-claude" => include_str!("../../monodrive/assets/icons/agent-claude.svg"),
        "agent-codex" => include_str!("../../monodrive/assets/icons/agent-codex.svg"),
        "agent-cursor" => include_str!("../../monodrive/assets/icons/agent-cursor.svg"),
        "agent-opencode" => include_str!("../../monodrive/assets/icons/agent-opencode.svg"),
        "agent-amp" => include_str!("../../monodrive/assets/icons/agent-amp.svg"),
        "agent-pi" => include_str!("../../monodrive/assets/icons/agent-pi.svg"),
        "agent-gemini" => include_str!("../../monodrive/assets/icons/agent-gemini.svg"),
        "agent-grok" => include_str!("../../monodrive/assets/icons/agent-grok.svg"),
        "agent-antigravity" => include_str!("../../monodrive/assets/icons/agent-antigravity.svg"),
        _ => return None,
    })
}

pub(crate) fn render_icon(name: &str, rgb: u32, size: u32) -> Option<Picture> {
    let size = size.clamp(1, 256);
    let color = format!("#{:06x}", rgb & 0x00ff_ffff);
    let svg = icon_svg(name)?.replace("currentColor", &color);
    crate::settings::render_svg(svg.as_bytes(), size, size)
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
        assert_eq!(cursor.icon, "agent-cursor");
        assert!(cursor.adds.contains("~/.cursor/mcp.json"));
        assert!(cursor.step.contains("~/.cursor/mcp.json"));
        assert!(cursor.manual.starts_with("~/.cursor/mcp.json\n"));
        assert!(cursor.manual.contains("/bin/monodrive"));

        let claude = items.iter().find(|a| a.name == "Claude Code").unwrap();
        assert!(!claude.detected);
        assert!(!claude.added);
        assert_eq!(claude.step, "Run in a terminal");
        assert!(claude.manual.starts_with("claude mcp add --scope user "));

        let value = serde_json::to_value(cursor).unwrap();
        let obj = value.as_object().unwrap();
        assert_eq!(obj.get("name").and_then(|v| v.as_str()), Some("Cursor"));
        assert_eq!(
            obj.get("icon").and_then(|v| v.as_str()),
            Some("agent-cursor")
        );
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

    #[test]
    fn renders_all_agent_icons_as_straight_rgba() {
        for harness in Harness::ALL {
            let pic = render_icon(harness.icon(), 0xffffff, 28)
                .unwrap_or_else(|| panic!("{}", harness.icon()));
            assert_eq!((pic.width, pic.height), (28, 28));
            assert_eq!(pic.rgba.len(), 28 * 28 * 4);
            assert!(pic.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
        }
        assert!(render_icon("unknown", 0xffffff, 28).is_none());
    }
}
