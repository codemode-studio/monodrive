use super::{Haptic, Sound};
use objc2_app_kit::{
    NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
    NSHapticFeedbackPerformer,
};
use objc2_core_foundation::CFURL;
use std::sync::OnceLock;

impl Sound {
    fn path(self) -> &'static str {
        match self {
            Self::MoveToTrash => {
                "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/finder/move to trash.aif"
            }
            Self::EmptyTrash => {
                "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/finder/empty trash.aif"
            }
            Self::Invite => {
                "/System/Library/PrivateFrameworks/Sharing.framework/Versions/A/Resources/airdrop_invite.caf"
            }
        }
    }
}

static MOVE_TO_TRASH: OnceLock<Option<u32>> = OnceLock::new();
static EMPTY_TRASH: OnceLock<Option<u32>> = OnceLock::new();
static INVITE: OnceLock<Option<u32>> = OnceLock::new();

pub(super) fn haptic(kind: Haptic) {
    let pattern = match kind {
        Haptic::Generic => NSHapticFeedbackPattern::Generic,
        Haptic::Alignment => NSHapticFeedbackPattern::Alignment,
        Haptic::LevelChange => NSHapticFeedbackPattern::LevelChange,
    };
    NSHapticFeedbackManager::defaultPerformer()
        .performFeedbackPattern_performanceTime(pattern, NSHapticFeedbackPerformanceTime::Now);
}

pub(super) fn sound(kind: Sound) {
    let cell = match kind {
        Sound::MoveToTrash => &MOVE_TO_TRASH,
        Sound::EmptyTrash => &EMPTY_TRASH,
        Sound::Invite => &INVITE,
    };
    let id = cell.get_or_init(|| {
        let url = CFURL::from_file_path(kind.path())?;
        let mut id = 0;
        // SAFETY: a valid URL and somewhere to write the id.
        let status = unsafe { AudioServicesCreateSystemSoundID(&url, &mut id) };
        (status == 0).then_some(id)
    });
    if let Some(id) = *id {
        // SAFETY: an id registered above. Plays asynchronously as an interface sound.
        unsafe { AudioServicesPlaySystemSound(id) };
    }
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioServicesCreateSystemSoundID(url: &CFURL, id: *mut u32) -> i32;
    fn AudioServicesPlaySystemSound(id: u32);
}
