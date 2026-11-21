//! Gesture recipes: chains of gesture stages that drive a virtual device, which drives one action.
//!
//! A recipe such as "look at top right -> pinch to hold -> roll the wrist" is `[Gate, Hold, Drive]` feeding a
//! [`Device`] feeding an [`Action`]. Every stage before the drive must hold for the drive to do anything;
//! releasing any of them ends the interaction. Nothing here touches hardware, windows or the OS: it consumes
//! plain [`Signals`] and produces plain [`Output`]s, so the same engine can run in the foreground app today and
//! in a background host later.

mod anchor;
mod conflicts;
mod device;
mod flick;
mod hammer;
mod heuristics;
mod pitch;
mod pointer;
mod recipe;
mod roll;
mod runner;
mod shake;
mod swipe;
mod tap;
mod wiggle;

pub use anchor::ScreenAnchor;
pub use conflicts::{Conflict, blocked_recipes, find_conflicts};
pub use device::{Device, DeviceKind, Output};
pub use hammer::{HammerConfig, HammerDetector};
pub use heuristics::HeuristicGestures;
pub use pitch::{PitchConfig, PitchDetector, PitchDirection};
pub use pointer::{
    DEFAULT_HEAD_RANGE, HeadAim, HeadRange, LIFT_TILT_DEGREES, MAX_HEAD_RANGE_DEGREES,
    MIN_HEAD_RANGE_DEGREES, PointerConfig, PointerEvent, PointerInputs, PointerMode, PointerSource,
    PointerTracker, TOUCH_TILT_DEGREES,
};
pub use recipe::{
    Action, Axis, Hold, MAX_APP_NAME_CHARS, MAX_APPS, MAX_KEYS_CHARS, MAX_POINTER_LOOKBACK_MS,
    MAX_POINTER_PIXELS_PER_DEGREE, MAX_STAGES, ModelHold, Recipe, RecipeError, Stage,
    is_valid_gesture_id, is_valid_label, validate_recipe,
};
pub use roll::{RollConfig, RollDetector, RollDirection};
pub use runner::{POINTER_IDLE_NS, RecipeRunner, RunnerPhase, Signals, TOGGLE_IDLE_NS};
pub use shake::{Shake, ShakeAxis, ShakeConfig, ShakeDetector};
pub use swipe::{CrownSide, SwipeConfig, SwipeDetector, SwipeDirection, Wrist};
pub use tap::{TapConfig, TapDetector, TapKind};
pub use wiggle::{WiggleConfig, WiggleDetector};
