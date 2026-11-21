//! Controls for the parts of the computer a gesture recipe can drive besides volume: screen brightness,
//! scrolling, the mouse pointer, media keys and keyboard shortcuts. Each is a small trait with one adapter per platform, so the recipe engine never knows which OS it
//! is on, and so the quantizing logic that sits above them can be tested without touching the real machine.

mod accumulator;
mod brightness;
mod front_app;
mod media;
mod pointer;
mod scroll;
mod shortcut;

pub use accumulator::Accumulator;
pub use brightness::{BrightnessController, platform_brightness_controller, prepare_brightness};
pub use front_app::front_app;
pub use media::{MediaController, MediaKey, platform_media_controller};
pub use pointer::{
    MAX_POINTER_PIXELS_PER_CALL, PointerController, TouchPhase, platform_pointer_controller,
};
pub use scroll::{MAX_PIXELS_PER_CALL, ScrollController, platform_scroll_controller};
pub use shortcut::{Key, KeyCombo, NamedKey, ShortcutController, platform_shortcut_controller};

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Clone)]
pub enum ControlError {
    #[error("{0} is not supported on this platform")]
    Unsupported(&'static str),
    /// The OS refused because the app lacks a permission the user can grant.
    #[error("{0}")]
    PermissionNeeded(String),
    #[error("{0}")]
    Backend(String),
}
