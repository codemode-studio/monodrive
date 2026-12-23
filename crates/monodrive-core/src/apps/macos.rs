//! Open With and Reveal in Finder through LaunchServices and NSWorkspace.

use super::App;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_core_foundation::{
    CFPreferencesCopyValue, CFString, kCFPreferencesAnyApplication, kCFPreferencesAnyHost,
    kCFPreferencesCurrentUser,
};
use objc2_foundation::{
    NSArgumentDomain, NSArray, NSBundle, NSError, NSFileManager, NSMutableCopying, NSString, NSURL,
    NSUserDefaults,
};
use std::path::{Path, PathBuf};
use std::sync::Once;

/// The global preference naming the app that gets other apps' Show in
/// Finder. Undocumented, and what Path Finder and ForkLift set too.
const VIEWER_KEY: &str = "NSFileViewer";

/// Every Monodrive's bundle ID starts with this: the release, dev and agent
/// builds.
const MONODRIVE_IDS: &str = "dev.donnes.monodrive";

fn url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn app(url: &NSURL) -> Option<App> {
    let path = PathBuf::from(url.path()?.to_string());
    // Localized, and with `.app` only when Finder shows every extension.
    let shown = NSFileManager::defaultManager()
        .displayNameAtPath(&NSString::from_str(&path.to_string_lossy()))
        .to_string();
    let name = shown.strip_suffix(".app").unwrap_or(&shown).to_string();
    let bundle_id = NSBundle::bundleWithURL(url)
        .and_then(|bundle| bundle.bundleIdentifier())
        .map(|id| id.to_string());
    Some(App {
        name,
        bundle_id,
        path,
    })
}

/// Every app that can open `file`, as LaunchServices ranks them.
pub fn can_open(file: &Path) -> Vec<App> {
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .URLsForApplicationsToOpenURL(&url(file))
            .to_vec()
            .into_iter()
            .filter_map(|url| app(&url))
            .collect()
    })
}

/// The app that opens `file` when it's double-clicked.
pub fn default_for(file: &Path) -> Option<App> {
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationToOpenURL(&url(file))
            .and_then(|url| app(&url))
    })
}

/// The app with this bundle identifier, if it's installed.
pub fn with_bundle_id(id: &str) -> Option<App> {
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(id))
            .and_then(|url| app(&url))
    })
}

/// Opens `files` in the app at `app`, launching it if needed. Waits for
/// macOS to say it did, so call it off the UI thread.
pub fn open_with(files: &[PathBuf], app: &Path) -> Result<(), String> {
    let (sent, done) = std::sync::mpsc::channel();
    let finished = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
        // SAFETY: AppKit passes a valid error or null.
        let _ = sent.send(unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()));
    });
    objc2::rc::autoreleasepool(|_| {
        let urls: Vec<Retained<NSURL>> = files.iter().map(|file| url(file)).collect();
        NSWorkspace::sharedWorkspace()
            .openURLs_withApplicationAtURL_configuration_completionHandler(
                &NSArray::from_retained_slice(&urls),
                &url(app),
                &NSWorkspaceOpenConfiguration::configuration(),
                Some(&finished),
            );
    });
    answer(done.recv(), app)
}

/// Makes the app at `app` the default for every file of `like`'s type, as
/// Finder's Change All does. Waits for macOS, which may ask the user to
/// confirm, so call it off the UI thread.
pub fn make_default(app: &Path, like: &Path) -> Result<(), String> {
    let (sent, done) = std::sync::mpsc::channel();
    let finished = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: AppKit passes a valid error or null.
        let _ = sent.send(unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()));
    });
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenContentTypeOfFileAtURL_completionHandler(
                &url(app),
                &url(like),
                Some(&finished),
            );
    });
    answer(done.recv(), app)
}

fn answer(
    reply: Result<Option<String>, std::sync::mpsc::RecvError>,
    app: &Path,
) -> Result<(), String> {
    match reply {
        Ok(None) => Ok(()),
        Ok(Some(why)) => Err(format!("{}: {why}", app.display())),
        Err(_) => Err(format!("{}: macOS didn't answer.", app.display())),
    }
}

/// Shows `paths` selected in Finder. When a Monodrive holds `NSFileViewer`,
/// overrides it for this process first so the reveal reaches Finder instead of
/// looping back to Monodrive.
pub fn reveal_in_finder(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    objc2::rc::autoreleasepool(|_| {
        keep_reveals_in_finder();
        let urls: Vec<Retained<NSURL>> = paths.iter().map(|path| url(path)).collect();
        NSWorkspace::sharedWorkspace()
            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
    });
}

/// The key in the global domain, the one `defaults write -g` writes.
fn viewer_key() -> Option<String> {
    // SAFETY: CoreFoundation's constants, read once it's loaded.
    let (any_app, user, any_host) = unsafe {
        (
            kCFPreferencesAnyApplication,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    };
    let value = CFPreferencesCopyValue(&CFString::from_str(VIEWER_KEY), any_app, user, any_host)?;
    let id = value.downcast::<CFString>().ok()?.to_string();
    (!id.is_empty()).then_some(id)
}

/// Makes this process's own Reveal in Finder reach Finder while a Monodrive
/// has the key, as it would otherwise come straight back. Naming Finder
/// doesn't work: Finder then opens the file. An empty value in this
/// process's argument domain does a real reveal, after AppKit logs "Finder
/// replacement not found". Never undone, which is right: once another app
/// has the key, Reveal in Finder going to Finder is what it says.
fn keep_reveals_in_finder() {
    static ONCE: Once = Once::new();
    if !viewer_key().is_some_and(|id| id.starts_with(MONODRIVE_IDS)) {
        return;
    }
    ONCE.call_once(|| {
        let defaults = NSUserDefaults::standardUserDefaults();
        // SAFETY: Foundation's constant, read once it's loaded.
        let domain = unsafe { NSArgumentDomain };
        // Setting a volatile domain replaces it: keep what the command line set.
        let merged = defaults.volatileDomainForName(domain).mutableCopy();
        let empty = NSString::from_str("");
        let empty: &AnyObject = &empty;
        let key = NSString::from_str(VIEWER_KEY);
        // SAFETY: a defaults domain maps strings to property list values, and
        // a string is one.
        unsafe {
            merged.setObject_forKey(empty, ProtocolObject::from_ref(&*key));
            defaults.setVolatileDomain_forName(&merged, domain);
        }
    });
}
