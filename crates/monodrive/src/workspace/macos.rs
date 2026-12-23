use super::Terminal;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTTypeApplicationBundle;
use std::cell::RefCell;
use std::path::PathBuf;

pub(crate) fn urls(paths: &[PathBuf]) -> Retained<NSArray<NSURL>> {
    let urls: Vec<Retained<NSURL>> = paths
        .iter()
        .map(|path| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())))
        .collect();
    NSArray::from_retained_slice(&urls)
}

/// Whether there's a picker for any app, for Open With's Other….
pub const PICKS_APPS: bool = true;

/// Asks for an app in an open panel on /Applications, without blocking, and
/// calls `done` with the choice. Call it on the main thread.
pub fn choose_app(done: Box<dyn FnOnce(Option<PathBuf>)>) {
    let Some(main) = MainThreadMarker::new() else {
        return done(None);
    };
    let panel = NSOpenPanel::openPanel(main);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(
        "/Applications",
    ))));
    // SAFETY: a constant of UniformTypeIdentifiers, which links with AppKit.
    let apps = NSArray::from_slice(&[unsafe { UTTypeApplicationBundle }]);
    panel.setAllowedContentTypes(&apps);
    let chosen = panel.clone();
    let done = RefCell::new(Some(done));
    let finished = RcBlock::new(move |response| {
        let app = (response == NSModalResponseOK)
            .then(|| chosen.URL())
            .flatten()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()));
        if let Some(done) = done.borrow_mut().take() {
            done(app);
        }
    });
    panel.beginWithCompletionHandler(&finished);
}

/// Opens a window of the terminal with this bundle identifier at each of
/// `folders`. Only folders: a terminal runs a file it's given as a script.
pub fn open_in_terminal(folders: &[PathBuf], terminal: &Terminal) -> Result<(), String> {
    let workspace = NSWorkspace::sharedWorkspace();
    let app = workspace
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(terminal.bundle_id()))
        .ok_or_else(|| format!("{} isn't installed.", terminal.name()))?;
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &urls(folders),
        &app,
        &NSWorkspaceOpenConfiguration::configuration(),
        None,
    );
    Ok(())
}

pub use monodrive_core::info::package_by_extension as is_package;
