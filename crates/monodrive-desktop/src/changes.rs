use monodrive_core::{
    Origin,
    ops::{self, Request},
};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Serialize)]
pub(crate) struct Changed {
    undo: Option<u64>,
    title: String,
    paths: Vec<PathBuf>,
    pub(crate) error: String,
    job: bool,
    job_id: Option<u64>,
}

pub(crate) fn client() -> Result<ops::Client, String> {
    let paths = ops::Paths::user().ok_or("Couldn’t locate the operation journal.")?;
    Ok(ops::Client::new(paths, monodrive_core::current_exe().ok()))
}

pub(crate) fn submit(client: &mut ops::Client, request: Request) -> Result<Changed, String> {
    let reversible = !matches!(
        request,
        Request::Undo
            | Request::UndoOf { .. }
            | Request::Redo
            | Request::Cancel { .. }
            | Request::Retry { .. }
    );
    Ok(outcome(client.submit(Origin::Window, request)?, reversible))
}

pub(crate) fn outcome(result: ops::Outcome, reversible: bool) -> Changed {
    let error = result.failures().take(3).collect::<Vec<_>>().join("\n");
    let paths: Vec<_> = result
        .items
        .into_iter()
        .filter_map(|item| item.result.ok())
        .filter(|p| p.to_str().is_some())
        .collect();
    Changed {
        undo: (reversible && !result.job && !paths.is_empty()).then_some(result.op),
        title: result.title,
        paths,
        error,
        job: result.job,
        job_id: result.job.then_some(result.op),
    }
}
