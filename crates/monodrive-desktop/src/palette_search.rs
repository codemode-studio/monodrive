use crate::browse::{self, RemoteSource, Row, store};
use monodrive_core::index::Index;

const PALETTE_FILE_LIMIT: usize = 8;

/// Finds up to `PALETTE_FILE_LIMIT` files in `index` if it is already running.
/// Never starts the index.
pub(crate) fn palette_files(index: Option<&Index>, query: &str) -> Vec<Row> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Some(index) = index else {
        return Vec::new();
    };
    index
        .find(trimmed, PALETTE_FILE_LIMIT)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| Row::new(entry, String::new()))
        .collect()
}

/// Reads existing recent files for the command palette.
pub(crate) fn palette_recents() -> Result<Vec<Row>, String> {
    let entries = browse::existing(store()?.recents()?.into_iter());
    Ok(entries
        .into_iter()
        .map(|entry| Row::new(entry, String::new()))
        .collect())
}

/// Saves an SFTP remote host without connecting yet.
pub(crate) fn add_remote(host: &str) -> Result<RemoteSource, String> {
    let source = store()?.add_remote(host, None, None)?;
    Ok(RemoteSource {
        id: source.id,
        host: source.host,
        start: source.start,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_files_without_started_index_returns_empty() {
        assert!(palette_files(None, "report").is_empty());
        assert!(palette_files(None, "   ").is_empty());
    }
}
