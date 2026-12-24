use super::{Action, Event};
use crate::service::Sender;
use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

enum Command {
    Show {
        tag: String,
        title: String,
        body: String,
        actions: Vec<Action>,
    },
    Dismiss {
        tag: String,
    },
}

struct DelegateIvars {
    sender: Mutex<Option<Sender>>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and `Delegate` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let tag = response.notification().request().identifier().to_string();
            let action = response.actionIdentifier();
            // SAFETY: constant extern symbol provided by UserNotifications.framework.
            let action_id = if &*action == unsafe { UNNotificationDefaultActionIdentifier } {
                None
            } else {
                Some(action.to_string())
            };
            if let Some(tx) = self
                .ivars()
                .sender
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            {
                tx.post(
                    0,
                    crate::service::Event::Notify {
                        event: Event::Activated {
                            tag,
                            action: action_id,
                        },
                    },
                );
            }
            completion_handler.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion_handler
                .call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
        }
    }
);

impl Delegate {
    fn new(sender: Sender) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars {
            sender: Mutex::new(Some(sender)),
        });
        // SAFETY: `NSObject`'s designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

// SAFETY: `Retained<Delegate>` is kept alive for the process lifetime after
// registering on `UNUserNotificationCenter`; all interior mutations use `Mutex`.
struct HeldDelegate(Retained<Delegate>);
unsafe impl Send for HeldDelegate {}
unsafe impl Sync for HeldDelegate {}

static DELEGATE: OnceLock<HeldDelegate> = OnceLock::new();
static COMMANDS: OnceLock<mpsc::Sender<Command>> = OnceLock::new();

fn in_bundle() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

pub(super) fn in_front() -> bool {
    NSRunningApplication::currentApplication().isActive()
}

pub(super) fn listen(tx: Sender) {
    if !in_bundle() {
        return;
    }
    let held = DELEGATE.get_or_init(|| {
        autoreleasepool(|_| {
            let delegate = Delegate::new(tx.clone());
            UNUserNotificationCenter::currentNotificationCenter()
                .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            HeldDelegate(delegate)
        })
    });
    *held
        .0
        .ivars()
        .sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(tx);
}

fn worker() -> Option<&'static mpsc::Sender<Command>> {
    if !in_bundle() {
        return None;
    }
    Some(COMMANDS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Command>();
        let _ = std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                let mut center = autoreleasepool(|_| Center::new());
                for cmd in rx {
                    autoreleasepool(|_| match cmd {
                        Command::Show {
                            tag,
                            title,
                            body,
                            actions,
                        } => center.show(&tag, &title, &body, &actions),
                        Command::Dismiss { tag } => center.dismiss(&tag),
                    });
                }
            });
        tx
    }))
}

pub(super) fn show(tag: String, title: String, body: String, actions: Vec<Action>) {
    if let Some(tx) = worker() {
        let _ = tx.send(Command::Show {
            tag,
            title,
            body,
            actions,
        });
    }
}

pub(super) fn dismiss(tag: &str) {
    if let Some(tx) = worker() {
        let _ = tx.send(Command::Dismiss {
            tag: tag.to_owned(),
        });
    }
}

pub(super) fn allowed() -> bool {
    if !in_bundle() {
        return false;
    }
    let (tell, told) = mpsc::channel();
    let answer = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: macOS passes settings that live through the callback.
        let _ = tell.send(unsafe { settings.as_ref() }.authorizationStatus());
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .getNotificationSettingsWithCompletionHandler(&answer);
    told.recv().is_ok_and(|status| {
        status == UNAuthorizationStatus::Authorized || status == UNAuthorizationStatus::Provisional
    })
}

struct Center {
    center: Retained<UNUserNotificationCenter>,
    categories: HashMap<Vec<Action>, (String, Retained<UNNotificationCategory>)>,
    authorization_requested: bool,
}

impl Center {
    fn new() -> Self {
        Self {
            center: UNUserNotificationCenter::currentNotificationCenter(),
            categories: HashMap::new(),
            authorization_requested: false,
        }
    }

    fn request_authorization(&mut self) {
        if self.authorization_requested {
            return;
        }
        self.authorization_requested = true;
        let completion = RcBlock::new(|_granted: Bool, _error: *mut NSError| {});
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &completion,
            );
    }

    fn show(&mut self, tag: &str, title: &str, body: &str, actions: &[Action]) {
        self.request_authorization();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        if !actions.is_empty() {
            let category = self.register_category(actions);
            content.setCategoryIdentifier(&NSString::from_str(&category));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(tag),
            &content,
            None,
        );
        let completion = RcBlock::new(|_error: *mut NSError| {});
        self.center
            .addNotificationRequest_withCompletionHandler(&request, Some(&completion));
    }

    fn register_category(&mut self, actions: &[Action]) -> String {
        if let Some((identifier, _)) = self.categories.get(actions) {
            return identifier.clone();
        }
        let identifier = format!("monodrive-notification-{}", self.categories.len());
        let platform_actions: Vec<Retained<UNNotificationAction>> = actions
            .iter()
            .map(|action| {
                UNNotificationAction::actionWithIdentifier_title_options(
                    &NSString::from_str(&action.id),
                    &NSString::from_str(&action.label),
                    UNNotificationActionOptions::empty(),
                )
            })
            .collect();
        let category =
            UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                &NSString::from_str(&identifier),
                &NSArray::from_retained_slice(&platform_actions),
                &NSArray::new(),
                UNNotificationCategoryOptions::empty(),
            );
        self.categories
            .insert(actions.to_vec(), (identifier.clone(), category));
        let all: Vec<Retained<UNNotificationCategory>> = self
            .categories
            .values()
            .map(|(_, category)| category.clone())
            .collect();
        self.center
            .setNotificationCategories(&NSSet::from_retained_slice(&all));
        identifier
    }

    fn dismiss(&self, tag: &str) {
        let ids = NSArray::from_retained_slice(&[NSString::from_str(tag)]);
        self.center
            .removePendingNotificationRequestsWithIdentifiers(&ids);
        self.center
            .removeDeliveredNotificationsWithIdentifiers(&ids);
    }
}
