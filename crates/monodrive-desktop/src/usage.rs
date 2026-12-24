//! Anonymous usage sharing: persists `share_usage` and `usage_id` in
//! `settings.json` (forgetting the ID when turned off) and sends PostHog one
//! `app_opened` event per launch once opted in on a release build.

use crate::settings::{self, Settings};
use monodrive_core::usage;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Deserialize)]
pub(crate) enum Task {
    Launch,
    Set { on: bool },
}

#[derive(Serialize)]
pub(crate) enum Event {
    State {
        available: bool,
        enabled: bool,
        id: Option<String>,
    },
}

#[derive(Default)]
pub(crate) struct State {
    sent: AtomicBool,
}

/// Applies `share_usage` to `(enabled, id)`: turning off forgets the ID, and
/// turning on creates one only when none is kept.
pub(crate) fn apply_toggle(on: bool, current_id: Option<String>) -> (bool, Option<String>) {
    if !on {
        (false, None)
    } else {
        (true, Some(current_id.unwrap_or_else(usage::new_id)))
    }
}

impl State {
    fn maybe_send(&self, enabled: bool, id: Option<&str>) {
        if !usage::AVAILABLE || !enabled {
            return;
        }
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return;
        };
        if self.sent.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = id.to_owned();
        std::thread::spawn(move || {
            let _ = usage::send(&id, "app_opened");
        });
    }

    pub(crate) fn run(&self, task: Task) -> Result<crate::service::Event, String> {
        match task {
            Task::Launch => {
                let prefs = settings::load().unwrap_or_default();
                let enabled: bool = prefs.get("share_usage");
                let id: Option<String> = prefs.get("usage_id");
                self.maybe_send(enabled, id.as_deref());
                Ok(crate::service::Event::Usage {
                    event: Event::State {
                        available: usage::AVAILABLE,
                        enabled,
                        id,
                    },
                })
            }
            Task::Set { on } => {
                let prefs = settings::load().unwrap_or_default();
                let current_id: Option<String> = prefs.get("usage_id");
                let (enabled, id) = apply_toggle(on, current_id);
                let mut patch = serde_json::Map::new();
                patch.insert("share_usage".into(), serde_json::Value::Bool(enabled));
                patch.insert(
                    "usage_id".into(),
                    match &id {
                        Some(id) => serde_json::Value::String(id.clone()),
                        None => serde_json::Value::Null,
                    },
                );
                settings::save(Settings::from_map(patch))?;
                self.maybe_send(enabled, id.as_deref());
                Ok(crate::service::Event::Usage {
                    event: Event::State {
                        available: usage::AVAILABLE,
                        enabled,
                        id,
                    },
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_usage_off_forgets_its_id_and_turning_it_on_makes_a_new_one() {
        let (on, first) = apply_toggle(true, None);
        assert!(on);
        let first = first.unwrap();
        assert_eq!(first.len(), 32);

        let (on_again, kept) = apply_toggle(true, Some(first.clone()));
        assert!(on_again);
        assert_eq!(kept.as_deref(), Some(first.as_str()));

        let (off, cleared) = apply_toggle(false, kept);
        assert!(!off);
        assert_eq!(cleared, None);

        let (re_enabled, second) = apply_toggle(true, cleared);
        assert!(re_enabled);
        assert_ne!(second.as_deref(), Some(first.as_str()));
    }
}
