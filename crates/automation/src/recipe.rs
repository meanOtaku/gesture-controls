use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::device::Device;

pub const MAX_STAGES: usize = 6;
pub const MAX_RECIPE_NAME_CHARS: usize = 40;

/// What a recipe controls. Each action names the one resource it drives, which is how conflicts are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Volume,
    Brightness,
    Scroll,
    /// Play or pause the current media. A trigger: it fires once, it is not turned.
    PlayPause,
    NextTrack,
    PreviousTrack,
    /// Toggle the system mute.
    Mute,
    /// Press the recipe's keyboard shortcut ([`Recipe::keys`]) once. A trigger.
    Shortcut,
    /// Move the mouse pointer with the hand and click with a pinch. Its last stage is a [`Stage::Pointer`].
    Pointer,
}

impl Action {
    /// A trigger fires once when its chain completes, instead of following the wrist. Its recipe has no wrist
    /// rotation stage and its device is unused.
    pub fn is_trigger(self) -> bool {
        matches!(
            self,
            Action::PlayPause
                | Action::NextTrack
                | Action::PreviousTrack
                | Action::Mute
                | Action::Shortcut
        )
    }

    /// Two recipes conflict when they drive the same resource.
    pub fn resource(self) -> &'static str {
        match self {
            Action::Volume => "volume",
            Action::Brightness => "brightness",
            Action::Scroll => "scroll",
            Action::PlayPause => "playPause",
            Action::NextTrack => "nextTrack",
            Action::PreviousTrack => "previousTrack",
            Action::Mute => "mute",
            Action::Shortcut => "shortcut",
            Action::Pointer => "pointer",
        }
    }
}

/// A wrist rotation axis of the watch body: roll is about the forearm (the case's 9-3 direction), the other
/// two are the case's 12-6 and its face normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Axis {
    Roll,
    Pitch,
    Yaw,
}

/// A gesture that must be held for the chain to continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hold {
    /// The watch STEM button held down.
    StemButton,
    /// A quick shake of the wrist, in any direction. It is a moment, not something held, so it counts as "holding"
    /// for a short while after it is recognised: it presses a button, or switches a dial on and off.
    Shake,
    /// A shake in and out along the forearm, like a pump.
    ShakeAlong,
    /// A shake up and down against gravity, like a salt shaker, however the hand is turned.
    ShakeVertical,
    /// A shake side to side, level with the ground, like wiping.
    ShakeSideways,
    /// A quick twist of the wrist back and forth, like rattling a door knob.
    Wiggle,
    /// The fist brought down on the other palm, or a clap: the moving arm stopping dead.
    Hammer,
    /// A quick swipe of the hand, read from the watch's acceleration. A moment, like a shake.
    SwipeLeft,
    SwipeRight,
    SwipeUp,
    SwipeDown,
    /// One knock of a finger on the watch.
    Tap,
    /// Two quick knocks.
    DoubleTap,
    /// A quick twist of the wrist, one way or the other: the one-shot cousin of the roll that turns a dial.
    #[serde(alias = "rotateClockwise")]
    RollClockwise,
    #[serde(alias = "rotateCounterClockwise")]
    RollCounterClockwise,
    /// A quick tilt of the hand up or down at the wrist, like a nod of the hand.
    PitchUp,
    PitchDown,
}

impl Hold {
    /// A shake or swipe is over in a moment: it counts as "holding" for a short while after it is recognised. In a
    /// button recipe it presses the button; in a dial recipe it switches the dial on, and off again the next time.
    pub fn is_momentary(self) -> bool {
        !matches!(self, Hold::StemButton)
    }
}

/// How a recipe uses a model's detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelHold {
    /// The label counts while it stays detected, like a pinch. Can keep a dial turning.
    Held,
    /// The label counts for a short moment after it is first detected, like a shake: it presses a button, or
    /// switches a dial on and off.
    OneShot,
}

pub const MAX_LABEL_CHARS: usize = 48;

pub const MAX_GESTURE_ID_CHARS: usize = 64;

/// A Gesture library id: letters, digits, hyphens and underscores.
pub fn is_valid_gesture_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_GESTURE_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The same shape a model label has everywhere: a lowercase slug.
pub fn is_valid_label(label: &str) -> bool {
    let mut chars = label.chars();
    label.len() <= MAX_LABEL_CHARS
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Stage {
    /// The head dwells on a calibrated location (by id).
    HeadAt { location: String },
    /// A gesture held down.
    Hold { hold: Hold },
    /// A trained model's label, detected by the label runtime.
    Model { label: String, hold: ModelHold },
    /// A fresh start grabs until a separate end event. Both labels must remain healthy.
    ModelPair {
        start_label: String,
        end_label: String,
    },
    /// A gesture from the Gesture library (by id), seen by the camera. Only works while the app is open and its
    /// camera is on; see `report_camera_gestures` in the desktop.
    Camera { gesture: String, hold: ModelHold },
    /// The hand moving the mouse pointer: pointing the forearm left and right moves it across, raising and lowering
    /// the hand moves it up and down. The last stage of a [`Action::Pointer`] recipe, and only of one.
    ///
    /// Clicks come from three model labels. A fresh `press_label` start freezes the pointer and puts it back where it
    /// was `lookback_ms` before, undoing the pinch's own movement and the detection's delay. A `release_label` start
    /// soon after is a click. If `hold_label` is detected first, the button goes down and stays down (dragging as the
    /// hand moves) until `release_label`, until `hold_label` has been gone a while, or until pointer mode ends.
    Pointer {
        pixels_per_degree: f64,
        press_label: String,
        hold_label: String,
        release_label: String,
        lookback_ms: u32,
        /// Whether the hand always moves the pointer (a mouse) or only while the palm faces down (a trackpad).
        #[serde(default)]
        mode: crate::PointerMode,
        /// Whether the watch (where the forearm points) or the headphones (where the head faces) move the pointer.
        #[serde(default)]
        source: crate::PointerSource,
        /// Flip left and right, or up and down.
        #[serde(default)]
        reverse_across: bool,
        #[serde(default)]
        reverse_up: bool,
        /// Following the head, how far it turns to cross the screen; without one it moves at `pixels_per_degree`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head_range: Option<crate::HeadRange>,
        /// Following the head, draw the app's own pointer where it faces, measured from Center, and leave the mouse's
        /// pointer alone until a click takes it there.
        #[serde(default)]
        own_pointer: bool,
    },
    /// The wrist rotating about an axis, measured from where the hold began. Always the last stage; it
    /// supplies the continuous value. Movement inside `dead_zone_degrees` of the start is ignored, and
    /// `invert` flips the direction for a watch worn the other way round.
    Drive {
        axis: Axis,
        dead_zone_degrees: f64,
        invert: bool,
    },
}

impl Stage {
    /// A step that is over in a moment: a shake, swipe, tap or flick, or a model label or camera gesture used once.
    pub fn is_momentary(&self) -> bool {
        match self {
            Stage::Hold { hold } => hold.is_momentary(),
            Stage::Model { hold, .. } | Stage::Camera { hold, .. } => *hold == ModelHold::OneShot,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipe {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub stages: Vec<Stage>,
    pub device: Device,
    pub action: Action,
    /// The keyboard shortcut a [`Action::Shortcut`] recipe presses, such as `cmd+shift+4`. The host checks it can be
    /// pressed; here it only has to be there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    /// The apps this recipe works in, by the name the system shows for them ("Safari"). Empty means everywhere. With
    /// any named, the recipe only runs while one of them is in front, so the same gesture can do different things in
    /// different apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
    /// Where the overlay of a volume or brightness recipe is shown; `None` is where its look-at location is (see
    /// [`Recipe::overlay_anchor`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_at: Option<crate::ScreenAnchor>,
}

pub const MAX_KEYS_CHARS: usize = 40;
pub const MAX_POINTER_PIXELS_PER_DEGREE: f64 = 200.0;
pub const MAX_POINTER_LOOKBACK_MS: u32 = 1500;
pub const MAX_APPS: usize = 8;
pub const MAX_APP_NAME_CHARS: usize = 60;

fn same_app(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Recipe {
    /// Whether this recipe may run with `front` as the app in front. One that names no apps always may; one that names
    /// some needs to know which app is in front, so when that is unknown it does not run.
    pub fn runs_in(&self, front: Option<&str>) -> bool {
        self.apps.is_empty()
            || front.is_some_and(|front| self.apps.iter().any(|app| same_app(app, front)))
    }

    /// Whether this recipe and `other` can both be running at some moment: either works everywhere, or they share an
    /// app.
    pub fn shares_an_app_with(&self, other: &Recipe) -> bool {
        self.apps.is_empty()
            || other.apps.is_empty()
            || self
                .apps
                .iter()
                .any(|mine| other.apps.iter().any(|theirs| same_app(mine, theirs)))
    }

    /// The one thing this recipe drives. Two enabled recipes with the same resource conflict. Each keyboard shortcut is
    /// a resource of its own, so two recipes may press different shortcuts but not the same one.
    pub fn resource(&self) -> String {
        match (self.action, &self.keys) {
            (Action::Shortcut, Some(keys)) => format!("shortcut {}", keys.trim().to_lowercase()),
            (action, _) => action.resource().to_string(),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RecipeError {
    #[error("give the recipe a name of 1 to {MAX_RECIPE_NAME_CHARS} characters")]
    InvalidName,
    #[error("a recipe needs at least one stage")]
    NoStages,
    #[error("a recipe can have at most {MAX_STAGES} stages")]
    TooManyStages,
    #[error("the last stage must be the wrist rotation that drives the device")]
    MustEndWithDrive,
    #[error("only the last stage can be a wrist rotation")]
    DriveNotLast,
    #[error("a head location is used twice")]
    RepeatedStage,
    #[error("an action that fires once cannot have a wrist rotation: remove it")]
    TriggerHasDrive,
    #[error("a model step needs a label made of lowercase letters, digits and underscores")]
    InvalidLabel,
    #[error(
        "use one paired model step with two different labels and a continuous action, and no shake, swipe, tap, flick or one-shot step beside it"
    )]
    InvalidModelPair,
    #[error("a camera gesture step needs a Gesture library gesture")]
    InvalidCameraGesture,
    #[error("a keyboard shortcut recipe needs its shortcut, such as cmd+shift+4")]
    MissingKeys,
    #[error(
        "name at most {MAX_APPS} apps, each once, by the name the system shows (1 to {MAX_APP_NAME_CHARS} characters)"
    )]
    InvalidApps,
    #[error("the dead zone must be from 0 to under 90 degrees")]
    InvalidDeadZone,
    #[error("the device settings are out of range")]
    InvalidDevice,
    #[error(
        "a pointer recipe ends with the pointer step, and has no wrist rotation or grab/release pair"
    )]
    PointerNeedsPointerStage,
    #[error("a pointer recipe needs a step before the pointer that switches it on, such as a snap")]
    PointerNeedsSwitch,
    #[error("only a pointer recipe can have the pointer step")]
    PointerStageOnlyForPointer,
    #[error(
        "the pointer step needs a speed of more than 0 and at most {MAX_POINTER_PIXELS_PER_DEGREE} pixels a degree, a look-back of at most {MAX_POINTER_LOOKBACK_MS} ms, and valid model labels, with press and release different"
    )]
    InvalidPointer,
}

/// Checks a recipe is well formed. It does not check that locations exist; the host knows those.
pub fn validate_recipe(recipe: &Recipe) -> Result<(), RecipeError> {
    let name = recipe.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_RECIPE_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(RecipeError::InvalidName);
    }
    let (last, rest) = recipe.stages.split_last().ok_or(RecipeError::NoStages)?;
    let pairs: Vec<_> = recipe
        .stages
        .iter()
        .filter_map(|s| match s {
            Stage::ModelPair {
                start_label,
                end_label,
            } => Some((start_label, end_label)),
            _ => None,
        })
        .collect();
    if pairs.len() > 1
        || pairs
            .iter()
            .any(|(a, b)| a == b || !is_valid_label(a) || !is_valid_label(b))
        || (!pairs.is_empty() && recipe.action.is_trigger())
    {
        return Err(RecipeError::InvalidModelPair);
    }

    if recipe
        .stages
        .iter()
        .any(|stage| matches!(stage, Stage::Model { label, .. } if !is_valid_label(label)))
    {
        return Err(RecipeError::InvalidLabel);
    }
    if recipe.stages.iter().any(
        |stage| matches!(stage, Stage::Camera { gesture, .. } if !is_valid_gesture_id(gesture)),
    ) {
        return Err(RecipeError::InvalidCameraGesture);
    }
    if recipe.stages.len() > MAX_STAGES {
        return Err(RecipeError::TooManyStages);
    }
    let bad_app = |app: &String| {
        let name = app.trim();
        name.is_empty()
            || name.chars().count() > MAX_APP_NAME_CHARS
            || name.chars().any(char::is_control)
    };
    if recipe.apps.len() > MAX_APPS
        || recipe.apps.iter().any(bad_app)
        || recipe.apps.iter().enumerate().any(|(index, app)| {
            recipe.apps[..index]
                .iter()
                .any(|earlier| same_app(earlier, app))
        })
    {
        return Err(RecipeError::InvalidApps);
    }
    let pointer_stages = recipe
        .stages
        .iter()
        .filter(|stage| matches!(stage, Stage::Pointer { .. }))
        .count();
    if recipe.action == Action::Pointer {
        if pointer_stages != 1
            || !matches!(last, Stage::Pointer { .. })
            || recipe
                .stages
                .iter()
                .any(|stage| matches!(stage, Stage::Drive { .. } | Stage::ModelPair { .. }))
        {
            return Err(RecipeError::PointerNeedsPointerStage);
        }
        if rest.is_empty() {
            // With nothing to switch it on, the hand would drive the mouse whenever the watch is connected.
            return Err(RecipeError::PointerNeedsSwitch);
        }
        if let Stage::Pointer {
            pixels_per_degree,
            press_label,
            hold_label,
            release_label,
            lookback_ms,
            head_range,
            ..
        } = last
            && !(head_range.is_none_or(|range| range.is_valid())
                && pixels_per_degree.is_finite()
                && *pixels_per_degree > 0.0
                && *pixels_per_degree <= MAX_POINTER_PIXELS_PER_DEGREE
                && *lookback_ms <= MAX_POINTER_LOOKBACK_MS
                && is_valid_label(press_label)
                && is_valid_label(hold_label)
                && is_valid_label(release_label)
                && press_label != release_label)
        {
            return Err(RecipeError::InvalidPointer);
        }
        for (index, stage) in rest.iter().enumerate() {
            if rest[..index].contains(stage) {
                return Err(RecipeError::RepeatedStage);
            }
        }
        return recipe
            .device
            .validate()
            .map_err(|_| RecipeError::InvalidDevice);
    }
    if pointer_stages > 0 {
        return Err(RecipeError::PointerStageOnlyForPointer);
    }
    if recipe.action == Action::Shortcut
        && !recipe.keys.as_deref().is_some_and(|keys| {
            let keys = keys.trim();
            !keys.is_empty()
                && keys.chars().count() <= MAX_KEYS_CHARS
                && !keys.chars().any(char::is_control)
        })
    {
        return Err(RecipeError::MissingKeys);
    }
    if recipe.action.is_trigger() {
        if recipe
            .stages
            .iter()
            .any(|stage| matches!(stage, Stage::Drive { .. }))
        {
            return Err(RecipeError::TriggerHasDrive);
        }
        for (index, stage) in recipe.stages.iter().enumerate() {
            if recipe.stages[..index].contains(stage) {
                return Err(RecipeError::RepeatedStage);
            }
        }
        // The device is unused, but it is stored, so it must still be well formed.
        return recipe
            .device
            .validate()
            .map_err(|_| RecipeError::InvalidDevice);
    }
    if !matches!(last, Stage::Drive { .. }) {
        return Err(RecipeError::MustEndWithDrive);
    }
    // A momentary step switches the dial on and off. A grab/release pair already says when the dial is on, so the two
    // cannot be mixed.
    if !pairs.is_empty() && recipe.stages.iter().any(Stage::is_momentary) {
        return Err(RecipeError::InvalidModelPair);
    }
    if rest
        .iter()
        .any(|stage| matches!(stage, Stage::Drive { .. }))
    {
        return Err(RecipeError::DriveNotLast);
    }
    for (index, stage) in rest.iter().enumerate() {
        if rest[..index].contains(stage) {
            return Err(RecipeError::RepeatedStage);
        }
    }
    if let Stage::Drive {
        dead_zone_degrees, ..
    } = last
        && !(dead_zone_degrees.is_finite() && (0.0..90.0).contains(dead_zone_degrees))
    {
        return Err(RecipeError::InvalidDeadZone);
    }
    recipe
        .device
        .validate()
        .map_err(|_| RecipeError::InvalidDevice)
}
