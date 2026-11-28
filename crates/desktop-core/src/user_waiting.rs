//! Keeps macOS from napping the app while someone waits on its work.
//!
//! An app whose window is not in front is App Napped: its threads are held to the slow cores and its timers coalesced.
//! A replay in parts that took 18 s took over two minutes, and live detection would lag the same way while you use
//! another app, which is when the gestures matter.

/// While it lives, macOS treats the app's work as something the user is waiting on: no App Nap. It does not stop the
/// Mac from idle-sleeping (that is [`crate::keep_awake`]'s job).
pub struct UserWaiting {
    #[cfg(target_os = "macos")]
    activity: Option<(
        objc2::rc::Retained<objc2_foundation::NSProcessInfo>,
        ActivityToken,
    )>,
}

#[cfg(target_os = "macos")]
type ActivityToken =
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>;

// SAFETY: NSProcessInfo is thread-safe, and the activity token is an opaque object only handed back to
// `endActivity:`, which may be called from any thread. Nothing reaches either through `&UserWaiting`.
#[cfg(target_os = "macos")]
unsafe impl Send for UserWaiting {}
#[cfg(target_os = "macos")]
unsafe impl Sync for UserWaiting {}

impl UserWaiting {
    pub fn begin(reason: &str) -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
            let info = NSProcessInfo::processInfo();
            let token = info.beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                &NSString::from_str(reason),
            );
            Self {
                activity: Some((info, token)),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = reason;
            Self {}
        }
    }
}

impl Drop for UserWaiting {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((info, token)) = self.activity.take() {
            // SAFETY: the token is the one `beginActivityWithOptions:reason:` gave, ended once.
            unsafe { info.endActivity(&token) };
        }
    }
}
