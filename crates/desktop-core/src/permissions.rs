//! What macOS lets the app do, read and asked for through macOS itself, for the Permissions card in Settings and for
//! asking at the moment an action is refused.
//!
//! - Accessibility: posting clicks, key presses and scrolls (the pointer, recipes that press keys).
//! - Bluetooth: the watch.
//! - Motion: where the headphones face.
//! - Camera: the hand landmarks.
//!
//! macOS shows its own dialog for each. Accessibility it never grants from a dialog: asking adds the app to the list in
//! System Settings and offers to open it there, where the switch is turned on. Once a permission was refused, only
//! System Settings can change it, so the card also opens the right page there.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionKind {
    Accessibility,
    Bluetooth,
    Motion,
    Camera,
}

impl PermissionKind {
    pub const ALL: [PermissionKind; 4] = [
        PermissionKind::Accessibility,
        PermissionKind::Bluetooth,
        PermissionKind::Motion,
        PermissionKind::Camera,
    ];

    /// The page of System Settings > Privacy & Security that holds this permission.
    pub fn settings_url(self) -> &'static str {
        match self {
            PermissionKind::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            PermissionKind::Bluetooth => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Bluetooth"
            }
            PermissionKind::Motion => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Motion"
            }
            PermissionKind::Camera => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    Granted,
    /// Refused, or restricted (by a profile or parental controls): only System Settings can change it.
    Denied,
    /// Never asked: asking shows macOS's dialog.
    NotAsked,
    /// This macOS cannot say.
    Unknown,
    /// This platform has no such permission.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    NotNeeded,
}

/// macOS's authorisation numbers, the same for Bluetooth, motion and the camera: not determined, restricted, denied,
/// authorised.
fn from_authorization(status: isize) -> PermissionState {
    match status {
        0 => PermissionState::NotAsked,
        1 | 2 => PermissionState::Denied,
        3 => PermissionState::Granted,
        _ => PermissionState::Unknown,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permission {
    pub kind: PermissionKind,
    pub state: PermissionState,
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    use super::{PermissionKind, PermissionState, from_authorization};

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
        static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(object: *const c_void);
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
    }

    // The frameworks whose classes are asked, so they are loaded however the rest of the app is built.
    #[link(name = "CoreBluetooth", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "CoreMotion", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    fn class(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
        AnyClass::get(name)
    }

    pub fn state(kind: PermissionKind) -> PermissionState {
        match kind {
            // SAFETY: a plain query. It cannot tell "never asked" from "refused": both are not trusted.
            PermissionKind::Accessibility => {
                if unsafe { AXIsProcessTrusted() } {
                    PermissionState::Granted
                } else {
                    PermissionState::Denied
                }
            }
            PermissionKind::Bluetooth => match class(c"CBManager") {
                // SAFETY: CBManager's class property `authorization`, an NSInteger (macOS 10.15 and later).
                Some(cls) => from_authorization(unsafe { msg_send![cls, authorization] }),
                None => PermissionState::Unknown,
            },
            PermissionKind::Motion => match class(c"CMHeadphoneMotionManager") {
                // SAFETY: CMHeadphoneMotionManager's class method `authorizationStatus`, an NSInteger (macOS 14 and
                // later).
                Some(cls)
                    if unsafe {
                        msg_send![cls, respondsToSelector: objc2::sel!(authorizationStatus)]
                    } =>
                {
                    from_authorization(unsafe { msg_send![cls, authorizationStatus] })
                }
                _ => PermissionState::Unknown,
            },
            PermissionKind::Camera => match class(c"AVCaptureDevice") {
                Some(cls) => {
                    // AVMediaTypeVideo is the string "vide".
                    let video = NSString::from_str("vide");
                    // SAFETY: AVCaptureDevice's class method `authorizationStatusForMediaType:`, an NSInteger.
                    from_authorization(unsafe {
                        msg_send![cls, authorizationStatusForMediaType: &*video]
                    })
                }
                None => PermissionState::Unknown,
            },
        }
    }

    /// Shows macOS's own Accessibility dialog (once it has been answered, macOS shows nothing more) and puts the app
    /// in the list in System Settings. Whether it is trusted now.
    pub fn ask_accessibility() -> bool {
        // SAFETY: a one-entry CFDictionary of CF constants, released after the call.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            );
            let trusted = AXIsProcessTrustedWithOptions(options);
            if !options.is_null() {
                CFRelease(options);
            }
            trusted
        }
    }

    /// Makes macOS ask for Bluetooth: a Bluetooth manager made for the first time shows its dialog. Kept for the
    /// life of the app, as the watch's own one is.
    pub fn ask_bluetooth() {
        if let Some(cls) = class(c"CBCentralManager") {
            // SAFETY: `new` makes a manager on the main queue; it is kept, never released.
            let _manager: *mut AnyObject = unsafe { msg_send![cls, new] };
        }
    }

    /// Makes macOS ask for motion: headphone motion updates started for the first time show its dialog. They stop
    /// a moment later; the headphones' own tracking starts its own.
    pub fn ask_motion() {
        let Some(cls) = class(c"CMHeadphoneMotionManager") else {
            return;
        };
        // SAFETY: a manager made with `new`, started and stopped with the methods it has, then left to the
        // autorelease of the process (it is small and this is asked rarely).
        unsafe {
            let manager: *mut AnyObject = msg_send![cls, new];
            if manager.is_null() {
                return;
            }
            let manager = &*manager;
            let _: () = msg_send![manager, startDeviceMotionUpdates];
            let address = manager as *const AnyObject as usize;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let manager = address as *const AnyObject;
                let _: () = msg_send![&*manager, stopDeviceMotionUpdates];
            });
        }
    }
}

/// Every permission and whether it is granted.
pub fn all() -> Vec<Permission> {
    PermissionKind::ALL
        .into_iter()
        .map(|kind| Permission {
            kind,
            state: state(kind),
        })
        .collect()
}

pub fn state(kind: PermissionKind) -> PermissionState {
    #[cfg(target_os = "macos")]
    {
        macos::state(kind)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        PermissionState::NotNeeded
    }
}

static ASKED_FOR_ACCESSIBILITY: AtomicBool = AtomicBool::new(false);

/// An action was refused for want of Accessibility: shows macOS's dialog, once each time the app runs, so a refusal is
/// never only a line in the log.
pub fn accessibility_refused() {
    if ASKED_FOR_ACCESSIBILITY.swap(true, Ordering::Relaxed) {
        return;
    }
    info!("an action needs Accessibility; asking macOS");
    #[cfg(target_os = "macos")]
    macos::ask_accessibility();
}

/// Opens the page of System Settings that holds `kind`.
pub fn open_settings(kind: PermissionKind) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(kind.settings_url())
            .status()
            .map_err(|error| format!("could not open System Settings: {error}"))
            .and_then(|status| {
                status
                    .success()
                    .then_some(())
                    .ok_or_else(|| "System Settings did not open".to_string())
            })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Err("this computer has no such setting".into())
    }
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_permissions() -> Vec<Permission> {
    all()
}

/// Asks macOS for `kind`. Where macOS would show nothing (already answered), opens System Settings instead. Returns
/// every permission as it is now.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn request_permission(
    kind: PermissionKind,
    app: crate::host::Host,
) -> Result<Vec<Permission>, String> {
    let now = state(kind);
    match (kind, now) {
        (_, PermissionState::Granted | PermissionState::NotNeeded) => {}
        #[cfg(target_os = "macos")]
        (PermissionKind::Accessibility, _) => {
            if !macos::ask_accessibility() {
                // macOS shows its dialog only the first time; after that the switch is in System Settings.
                open_settings(kind)?;
            }
        }
        #[cfg(target_os = "macos")]
        (PermissionKind::Bluetooth, PermissionState::NotAsked) => {
            app.run_on_main_thread(macos::ask_bluetooth)
                .map_err(|error| error.to_string())?;
        }
        #[cfg(target_os = "macos")]
        (PermissionKind::Motion, PermissionState::NotAsked) => {
            app.run_on_main_thread(macos::ask_motion)
                .map_err(|error| error.to_string())?;
        }
        // The camera is asked for by the page itself (it starts the camera), and anything refused is changed in
        // System Settings.
        _ => open_settings(kind)?,
    }
    let _ = &app;
    Ok(all())
}

/// Clears this app's entry in the Accessibility list and asks again. For a switch that is on in System Settings and
/// still does nothing: it was turned on for an earlier copy of the app (each new build is a new copy to macOS), and
/// only a fresh entry belongs to this one. Returns every permission as it is now.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn reset_accessibility(app: crate::host::Host) -> Result<Vec<Permission>, String> {
    #[cfg(target_os = "macos")]
    {
        let identifier = app.identifier().to_string();
        let status = std::process::Command::new("/usr/bin/tccutil")
            .args(["reset", "Accessibility", &identifier])
            .status()
            .map_err(|error| format!("could not reset the Accessibility entry: {error}"))?;
        if !status.success() {
            return Err("macOS would not reset the Accessibility entry; remove it with − in System Settings instead".into());
        }
        info!(%identifier, "Accessibility entry reset; asking again");
        if !macos::ask_accessibility() {
            open_settings(PermissionKind::Accessibility)?;
        }
    }
    let _ = &app;
    Ok(all())
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn open_permission_settings(kind: PermissionKind) -> Result<(), String> {
    open_settings(kind).inspect_err(|error| warn!(%error, ?kind, "could not open System Settings"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_authorisation_numbers_are_read_as_states() {
        assert_eq!(from_authorization(0), PermissionState::NotAsked);
        assert_eq!(from_authorization(1), PermissionState::Denied);
        assert_eq!(from_authorization(2), PermissionState::Denied);
        assert_eq!(from_authorization(3), PermissionState::Granted);
        assert_eq!(from_authorization(9), PermissionState::Unknown);
    }

    #[test]
    fn each_permission_opens_its_own_page_of_system_settings() {
        let urls: Vec<_> = PermissionKind::ALL
            .iter()
            .map(|kind| kind.settings_url())
            .collect();
        assert!(urls[0].ends_with("Privacy_Accessibility"));
        assert!(urls[1].ends_with("Privacy_Bluetooth"));
        assert!(urls[2].ends_with("Privacy_Motion"));
        assert!(urls[3].ends_with("Privacy_Camera"));
    }
}
