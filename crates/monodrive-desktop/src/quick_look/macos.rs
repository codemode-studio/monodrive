use super::Item;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSEvent, NSEventType, NSResponder, NSWindow, NSWindowDelegate};
use objc2_foundation::{NSInteger, NSString, NSURL};
use objc2_quick_look_ui::{
    QLPreviewItem, QLPreviewPanel, QLPreviewPanelDataSource, QLPreviewPanelDelegate,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

struct Ivars {
    urls: RefCell<Vec<Retained<NSURL>>>,
    index: Cell<NSInteger>,
    opening: Cell<bool>,
    window: Weak<NSWindow>,
}

define_class!(
    // SAFETY: NSResponder has no subclassing requirements, and `Controller`
    // doesn't implement `Drop`.
    #[unsafe(super(NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[name = "MonodriveQuickLookController"]
    #[ivars = Ivars]
    struct Controller;

    impl Controller {
        #[unsafe(method(acceptsPreviewPanelControl:))]
        fn accepts_control(&self, _panel: Option<&QLPreviewPanel>) -> bool {
            true
        }

        #[unsafe(method(beginPreviewPanelControl:))]
        fn begin_control(&self, panel: Option<&QLPreviewPanel>) {
            if let Some(panel) = panel {
                let delegate: &AnyObject = self.as_ref();
                // SAFETY: `CONTROLLER` keeps the controller alive while in the
                // chain, and the panel ends control before it leaves.
                unsafe {
                    panel.setDataSource(Some(ProtocolObject::from_ref(self)));
                    panel.setDelegate(Some(delegate));
                }
            }
        }

        #[unsafe(method(endPreviewPanelControl:))]
        fn end_control(&self, panel: Option<&QLPreviewPanel>) {
            if let Some(panel) = panel {
                // SAFETY: clearing data source and delegate is always allowed.
                unsafe {
                    panel.setDataSource(None);
                    panel.setDelegate(None);
                }
            }
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {}

    unsafe impl QLPreviewPanelDataSource for Controller {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn count(&self, _panel: Option<&QLPreviewPanel>) -> NSInteger {
            self.ivars().urls.borrow().len() as NSInteger
        }

        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn item_at(
            &self,
            _panel: Option<&QLPreviewPanel>,
            index: NSInteger,
        ) -> Option<Retained<ProtocolObject<dyn QLPreviewItem>>> {
            let urls = self.ivars().urls.borrow();
            let url = usize::try_from(index).ok().and_then(|at| urls.get(at));
            url.map(|url| ProtocolObject::from_retained(url.clone()))
        }
    }

    unsafe impl QLPreviewPanelDelegate for Controller {
        // The keys the panel leaves, Up and Down among them, go to the window
        // as if typed there, as Finder's do.
        #[unsafe(method(previewPanel:handleEvent:))]
        fn handle_event(
            &self,
            _panel: Option<&QLPreviewPanel>,
            event: Option<&NSEvent>,
        ) -> bool {
            self.forward(event)
        }
    }
);

impl Controller {
    fn forward(&self, event: Option<&NSEvent>) -> bool {
        let Some(event) = event.filter(|event| event.r#type() == NSEventType::KeyDown) else {
            return false;
        };
        let Some(responder) = self.ivars().window.load().and_then(|w| w.firstResponder()) else {
            return false;
        };
        responder.keyDown(event);
        true
    }

    fn new(window: &NSWindow, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            urls: RefCell::default(),
            index: Cell::default(),
            opening: Cell::default(),
            window: Weak::from(window),
        });
        // SAFETY: NSResponder's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

struct Attached {
    window: Weak<NSWindow>,
    controller: Retained<Controller>,
}

thread_local! {
    static ATTACHED: RefCell<Option<Attached>> = const { RefCell::new(None) };
}

fn active_window(mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
    let app = NSApplication::sharedApplication(mtm);
    app.keyWindow().or_else(|| app.mainWindow())
}

fn ensure_controller(mtm: MainThreadMarker) -> Option<Retained<Controller>> {
    let window = active_window(mtm)?;
    ATTACHED.with_borrow_mut(|slot| {
        if let Some(current) = slot.as_ref()
            && current
                .window
                .load()
                .is_some_and(|w| std::ptr::eq(Retained::as_ptr(&w), Retained::as_ptr(&window)))
        {
            return Some(current.controller.clone());
        }
        if let Some(old) = slot.take()
            && let Some(old_win) = old.window.load()
        {
            let ours = Retained::as_ptr(&old.controller).cast::<NSResponder>();
            // SAFETY: both responders live on this, the main, thread.
            if unsafe { old_win.nextResponder() }
                .is_some_and(|next| std::ptr::eq(Retained::as_ptr(&next), ours))
            {
                // SAFETY: detaching the old controller from its window's responder chain.
                unsafe { old_win.setNextResponder(old.controller.nextResponder().as_deref()) };
            }
        }
        let controller = Controller::new(&window, mtm);
        // SAFETY: inserting controller into `window`'s responder chain; kept retained in `ATTACHED`.
        unsafe {
            controller.setNextResponder(window.nextResponder().as_deref());
            window.setNextResponder(Some(&controller));
        }
        let cloned = controller.clone();
        *slot = Some(Attached {
            window: Weak::from(&window),
            controller,
        });
        Some(cloned)
    })
}

fn shown_panel(controller: &Controller, mtm: MainThreadMarker) -> Option<Retained<QLPreviewPanel>> {
    // SAFETY: checking existence doesn't instantiate the panel.
    if !unsafe { QLPreviewPanel::sharedPreviewPanelExists(mtm) } {
        return None;
    }
    let panel = unsafe { QLPreviewPanel::sharedPreviewPanel(mtm) }?;
    let ours = (controller as *const Controller).cast::<AnyObject>();
    let controlled = unsafe { panel.currentController() }
        .is_some_and(|current| std::ptr::eq(Retained::as_ptr(&current), ours));
    (controlled && panel.isVisible()).then_some(panel)
}

enum Command {
    Show {
        items: Vec<Item>,
        index: usize,
        open_if_closed: bool,
    },
    Close,
}

pub(super) fn show(items: Vec<Item>, index: usize, open_if_closed: bool) {
    on_main(Command::Show {
        items,
        index,
        open_if_closed,
    });
}

pub(super) fn close() {
    on_main(Command::Close);
}

fn on_main(command: Command) {
    let boxed = Box::into_raw(Box::new(command)).cast::<c_void>();
    // SAFETY: libdispatch executes `run_command` once on the main queue and frees `boxed`.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, boxed, run_command) };
}

extern "C" fn run_command(context: *mut c_void) {
    // SAFETY: `context` was created by `Box::into_raw` in `on_main`.
    let command = unsafe { Box::from_raw(context.cast::<Command>()) };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    match *command {
        Command::Close => {
            ATTACHED.with_borrow(|slot| {
                if let Some(attached) = slot.as_ref() {
                    attached.controller.ivars().opening.set(false);
                    if let Some(panel) = shown_panel(&attached.controller, mtm) {
                        panel.orderOut(None);
                    }
                }
            });
        }
        Command::Show {
            items,
            index,
            open_if_closed,
        } => {
            if items.is_empty() {
                return;
            }
            let Some(controller) = ensure_controller(mtm) else {
                return;
            };
            let urls = items
                .iter()
                .map(|item| {
                    let path = NSString::from_str(&item.path.to_string_lossy());
                    NSURL::fileURLWithPath_isDirectory(&path, item.folder)
                })
                .collect();
            *controller.ivars().urls.borrow_mut() = urls;
            let idx = (index.min(items.len().saturating_sub(1))) as NSInteger;
            controller.ivars().index.set(idx);
            if let Some(panel) = shown_panel(&controller, mtm) {
                // SAFETY: panel is controlled by `controller`.
                unsafe {
                    panel.reloadData();
                    panel.setCurrentPreviewItemIndex(idx);
                }
                return;
            }
            if !open_if_closed {
                return;
            }
            controller.ivars().opening.set(true);
            if let Some(panel) = unsafe { QLPreviewPanel::sharedPreviewPanel(mtm) } {
                // SAFETY: `controller` is in the active window's responder chain.
                unsafe {
                    panel.updateController();
                    panel.reloadData();
                    panel.setCurrentPreviewItemIndex(idx);
                }
                panel.makeKeyAndOrderFront(None);
                if !controller.ivars().opening.get() {
                    panel.orderOut(None);
                }
            }
            controller.ivars().opening.set(false);
        }
    }
}

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}
