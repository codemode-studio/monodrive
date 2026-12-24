use super::Discoverable;
use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSImage, NSModalResponseOK, NSOpenPanel, NSSharingService,
    NSSharingServiceNameSendViaAirDrop, NSSharingServicePicker, NSSharingServicePickerDelegate,
    NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSFullUserName, NSObject, NSOperationQueue, NSPoint, NSRect, NSRectEdge,
    NSSize, NSString, NSURL, NSUserDefaults,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

const LOCALSEND: &str = "LocalSend";
const SHARE_EXTENSION: &str = "Send with LocalSend";
const LOCALSEND_SVG: &[u8] = include_bytes!("../../../monodrive/assets/icons/localsend.svg");

pub(crate) fn read_airdrop() -> (String, Option<Discoverable>) {
    autoreleasepool(|_| (NSFullUserName().to_string(), discoverable()))
}

fn discoverable() -> Option<Discoverable> {
    let suite = NSString::from_str("com.apple.sharingd");
    let defaults = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&suite))?;
    let mode = defaults.stringForKey(&NSString::from_str("DiscoverableMode"))?;
    match mode.to_string().as_str() {
        "Off" => Some(Discoverable::NoOne),
        "Contacts Only" => Some(Discoverable::ContactsOnly),
        "Everyone" => Some(Discoverable::Everyone),
        _ => None,
    }
}

pub(crate) fn open_airdrop_settings() {
    autoreleasepool(|_| {
        let url = NSString::from_str(
            "x-apple.systempreferences:com.apple.AirDrop-Handoff-Settings.extension",
        );
        if let Some(url) = NSURL::URLWithString(&url) {
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
    });
}

fn items(paths: &[PathBuf]) -> Retained<NSArray<AnyObject>> {
    let items: Vec<Retained<AnyObject>> = paths
        .iter()
        .map(|path| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            url.into_super().into_super()
        })
        .collect();
    NSArray::from_retained_slice(&items)
}

type Shown = (
    Retained<NSSharingServicePicker>,
    Option<Retained<MonodriveEntries>>,
);

thread_local! {
    static PICKER: RefCell<Option<Shown>> = RefCell::default();
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `MonodriveEntries`
    // doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MonodriveBloodShareEntries"]
    #[ivars = Option<Retained<NSSharingService>>]
    struct MonodriveEntries;

    unsafe impl NSObjectProtocol for MonodriveEntries {}

    unsafe impl NSSharingServicePickerDelegate for MonodriveEntries {
        #[unsafe(method_id(sharingServicePicker:sharingServicesForItems:proposedSharingServices:))]
        fn services(
            &self,
            _: &NSSharingServicePicker,
            _: &NSArray,
            proposed: &NSArray<NSSharingService>,
        ) -> Retained<NSArray<NSSharingService>> {
            let mut services: Vec<Retained<NSSharingService>> = proposed
                .to_vec()
                .into_iter()
                .filter(|service| {
                    let title = service.title().to_string();
                    title != LOCALSEND && !title.starts_with(SHARE_EXTENSION)
                })
                .collect();
            services.extend(self.ivars().clone());
            NSArray::from_retained_slice(&services)
        }
    }
);

fn entries(
    localsend: Option<Arc<dyn Fn() + Send + Sync>>,
    main: MainThreadMarker,
) -> Retained<MonodriveEntries> {
    let entries = MonodriveEntries::alloc(main).set_ivars(localsend.and_then(localsend_entry));
    // SAFETY: NSObject's plain init.
    unsafe { msg_send![super(entries), init] }
}

fn localsend_entry(chosen: Arc<dyn Fn() + Send + Sync>) -> Option<Retained<NSSharingService>> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(LOCALSEND_SVG))?;
    image.setSize(NSSize::new(16., 16.));
    image.setTemplate(true);
    let handler = RcBlock::new(move || chosen());
    Some(
        NSSharingService::initWithTitle_image_alternateImage_handler(
            NSSharingService::alloc(),
            &NSString::from_str(LOCALSEND),
            &image,
            None,
            &handler,
        ),
    )
}

pub(crate) fn share(
    paths: &[PathBuf],
    x: f32,
    y: f32,
    localsend: Option<Box<dyn Fn() + Send + Sync>>,
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let paths = paths.to_vec();
    let localsend = localsend.map(Arc::from);
    let block = RcBlock::new(move || {
        autoreleasepool(|_| {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(main);
            let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) else {
                return;
            };
            let Some(view) = window.contentView() else {
                return;
            };
            let flipped = view.isFlipped();
            let height = view.bounds().size.height;
            let (px, py) = (f64::from(x), f64::from(y));
            let rect = NSRect::new(
                NSPoint::new(px, if flipped { py } else { height - py }),
                NSSize::new(1., 1.),
            );
            let below = if flipped {
                NSRectEdge::MaxY
            } else {
                NSRectEdge::MinY
            };
            // SAFETY: file URLs conform to NSPasteboardWriting, as sharing requires.
            let picker = unsafe {
                NSSharingServicePicker::initWithItems(
                    NSSharingServicePicker::alloc(),
                    &items(&paths),
                )
            };
            let entries = Some(entries(localsend.clone(), main));
            if let Some(entries) = &entries {
                picker.setDelegate(Some(ProtocolObject::from_ref(&**entries)));
            }
            picker.showRelativeToRect_ofView_preferredEdge(rect, &view, below);
            PICKER.set(Some((picker, entries)));
        });
    });
    // SAFETY: `block` captures only Send + Sync values and runs AppKit work on the main queue.
    unsafe {
        NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
    Ok(())
}

pub(crate) fn send_airdrop(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let paths = paths.to_vec();
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move || {
        let result = autoreleasepool(|_| {
            // SAFETY: a constant of AppKit.
            let name = unsafe { NSSharingServiceNameSendViaAirDrop };
            let service = NSSharingService::sharingServiceNamed(name)
                .ok_or_else(|| "AirDrop isn't available on this Mac.".to_string())?;
            let items = items(&paths);
            // SAFETY: file URLs conform to NSPasteboardWriting, as sharing requires.
            unsafe {
                if !service.canPerformWithItems(Some(&items)) {
                    return Err("AirDrop can't send these items.".into());
                }
                service.performWithItems(&items);
            }
            Ok(())
        });
        let _ = tx.send(result);
    });
    // SAFETY: `block` captures only Send values and runs AppKit work on the main queue.
    unsafe {
        NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
    rx.recv()
        .map_err(|_| "AirDrop couldn't be opened.".to_string())?
}

pub(crate) fn choose_paths(
    files: bool,
    directories: bool,
    multiple: bool,
    prompt: &str,
) -> Result<Option<Vec<PathBuf>>, String> {
    let prompt = prompt.to_owned();
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move || {
        let chosen = autoreleasepool(|_| {
            let main = MainThreadMarker::new()?;
            let panel = NSOpenPanel::openPanel(main);
            panel.setCanChooseFiles(files);
            panel.setCanChooseDirectories(directories);
            panel.setAllowsMultipleSelection(multiple);
            panel.setPrompt(Some(&NSString::from_str(&prompt)));
            if panel.runModal() != NSModalResponseOK {
                return None;
            }
            let urls = panel.URLs();
            let paths: Vec<PathBuf> = urls
                .to_vec()
                .into_iter()
                .filter_map(|url| url.path().map(|p| PathBuf::from(p.to_string())))
                .collect();
            Some(paths)
        });
        let _ = tx.send(chosen);
    });
    // SAFETY: `block` captures only Send values and presents NSOpenPanel on the main queue.
    unsafe {
        NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
    Ok(rx.recv().unwrap_or(None))
}
