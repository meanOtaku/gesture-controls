//! How the person wants the LiteWing to fly, hold still and light up. Chosen on the Drone page, remembered in
//! `litewing.json`, and given to the link for every session.

use std::time::Duration;

use drone_link::litewing::{
    AfterSteering, FlightConfig, Gains, HoldMode, LED_COUNT, Leds, ReckoningConfig,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hold {
    #[default]
    Spot,
    Laptop,
    Speed,
    Height,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlightOptions {
    pub hold: Hold,
    pub takeoff_height: f32,
    pub gentle_climb: bool,
    pub hover_test: bool,
    pub altitude_test: bool,
    pub landing_speed: f32,
    /// Zero never lands by itself.
    pub auto_land_seconds: f32,
    pub trim_forward: f32,
    pub trim_left: f32,
    pub lean_forward: f32,
    pub lean_left: f32,
    pub steer_lean: f32,
    pub steer_speed: f32,
    pub turn_speed: f32,
    pub climb_speed: f32,
    pub return_after_steering: bool,
    pub room: f32,
    pub step_speed: f32,
    pub arrive_within: f32,
    pub settle_seconds: f32,
    pub side_seconds: f32,
    pub record_flights: bool,
    /// Lands when the floor is too dark for the optical flow.
    pub land_when_dark: bool,
    pub laptop: LaptopHold,
}

/// The position hold worked out on this computer. See `drone_link::litewing::ReckoningConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LaptopHold {
    pub position_p: f32,
    pub position_i: f32,
    pub position_d: f32,
    pub speed_p: f32,
    pub speed_i: f32,
    pub speed_d: f32,
    pub limit: f32,
    pub smoothing: f32,
    pub still_below: f32,
    pub pull_back: f32,
    /// Zero never starts again.
    pub restart_seconds: f32,
    pub farthest: f32,
    pub scale: f32,
    pub invert: bool,
    pub use_height: bool,
    pub flat_scale: f32,
}

impl Default for LaptopHold {
    fn default() -> Self {
        let standard = ReckoningConfig::default();
        Self {
            position_p: standard.position.p,
            position_i: standard.position.i,
            position_d: standard.position.d,
            speed_p: standard.speed.p,
            speed_i: standard.speed.i,
            speed_d: standard.speed.d,
            limit: standard.limit,
            smoothing: standard.smoothing,
            still_below: standard.still_below,
            pull_back: standard.pull_back,
            restart_seconds: standard.restart_every.as_secs_f32(),
            farthest: standard.farthest,
            scale: standard.scale,
            invert: standard.invert,
            use_height: standard.use_height,
            flat_scale: standard.flat_scale,
        }
    }
}

impl Default for FlightOptions {
    fn default() -> Self {
        let standard = FlightConfig::default();
        Self {
            hold: Hold::Spot,
            takeoff_height: standard.takeoff_height,
            gentle_climb: standard.gentle_climb,
            hover_test: false,
            altitude_test: false,
            landing_speed: standard.landing_speed,
            auto_land_seconds: 0.0,
            trim_forward: 0.0,
            trim_left: 0.0,
            lean_forward: 0.0,
            lean_left: 0.0,
            steer_lean: standard.steer_lean,
            steer_speed: standard.speed_limit,
            turn_speed: standard.yaw_rate_limit,
            climb_speed: standard.climb_limit,
            return_after_steering: false,
            room: standard.room_limit,
            step_speed: standard.step_speed,
            arrive_within: standard.arrive_within,
            settle_seconds: standard.settle.as_secs_f32(),
            side_seconds: standard.leg_timeout.as_secs_f32(),
            record_flights: true,
            land_when_dark: standard.land_when_dark,
            laptop: LaptopHold::default(),
        }
    }
}

fn seconds(value: f32, longest: f32) -> Duration {
    if value.is_finite() {
        Duration::from_secs_f32(value.clamp(0.0, longest))
    } else {
        Duration::ZERO
    }
}

impl FlightOptions {
    /// The link keeps every value within what is safe to fly.
    pub fn config(&self, fence: Option<f32>) -> FlightConfig {
        let standard = FlightConfig::default();
        if self.hover_test {
            // Temporary test profile. Preserve the pilot's ordinary options and tighter boundaries.
            return FlightConfig {
                hover_test: true,
                hold: if self.altitude_test {
                    HoldMode::Level
                } else {
                    HoldMode::Spot
                },
                gentle_climb: true,
                takeoff_height: 0.30,
                climb_limit: 0.12,
                auto_land: Duration::from_secs(if self.altitude_test { 3 } else { 5 }),
                max_drift: fence.unwrap_or(standard.max_drift).min(0.30),
                room_limit: self.room.min(standard.room_limit),
                land_when_dark: self.land_when_dark,
                ..standard
            };
        }
        let laptop = &self.laptop;
        FlightConfig {
            hold: match self.hold {
                Hold::Spot => HoldMode::Spot,
                Hold::Laptop => HoldMode::Laptop,
                Hold::Speed => HoldMode::Speed,
                Hold::Height => HoldMode::Level,
            },
            takeoff_height: self.takeoff_height,
            gentle_climb: self.gentle_climb,
            landing_speed: self.landing_speed,
            auto_land: seconds(self.auto_land_seconds, 600.0),
            trim_forward: self.trim_forward,
            trim_left: self.trim_left,
            lean_forward: self.lean_forward,
            lean_left: self.lean_left,
            steer_lean: self.steer_lean,
            speed_limit: self.steer_speed,
            yaw_rate_limit: self.turn_speed,
            climb_limit: self.climb_speed,
            after_steering: if self.return_after_steering {
                AfterSteering::Return
            } else {
                AfterSteering::HoldHere
            },
            room_limit: self.room,
            land_when_dark: self.land_when_dark,
            step_speed: self.step_speed,
            arrive_within: self.arrive_within,
            settle: seconds(self.settle_seconds, 10.0),
            leg_timeout: seconds(self.side_seconds, 300.0).max(Duration::from_secs(5)),
            max_drift: fence.unwrap_or(standard.max_drift),
            reckoning: ReckoningConfig {
                smoothing: laptop.smoothing,
                still_below: laptop.still_below,
                pull_back: laptop.pull_back,
                restart_every: seconds(laptop.restart_seconds, 600.0),
                farthest: laptop.farthest,
                scale: laptop.scale,
                invert: laptop.invert,
                use_height: laptop.use_height,
                flat_scale: laptop.flat_scale,
                position: Gains {
                    p: laptop.position_p,
                    i: laptop.position_i,
                    d: laptop.position_d,
                },
                speed: Gains {
                    p: laptop.speed_p,
                    i: laptop.speed_i,
                    d: laptop.speed_d,
                },
                limit: laptop.limit,
            },
            ..standard
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LedMode {
    /// The colour says how the drone is doing.
    #[default]
    Status,
    /// The chosen colours.
    Chosen,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LedOptions {
    pub mode: LedMode,
    /// From 0 to 1. At full, the four draw a good part of an ampere and are hard to look at.
    pub brightness: f32,
    pub colours: [[u8; 3]; LED_COUNT],
    pub blink: bool,
    pub on_ms: u16,
    pub off_ms: u16,
}

impl Default for LedOptions {
    fn default() -> Self {
        Self {
            mode: LedMode::Status,
            brightness: 0.3,
            colours: [[0, 120, 255]; LED_COUNT],
            blink: false,
            on_ms: 500,
            off_ms: 500,
        }
    }
}

/// What the lights say in [`LedMode::Status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    /// Passes every check.
    Ready,
    /// Something in the list does not pass.
    NotReady,
    BatteryLow,
    /// Something other than a person cut the motors.
    Cut,
    Flying,
    /// More than half way to the fence.
    Drifting,
    Landing,
    DryRun,
}

impl LedOptions {
    pub fn leds(&self, mood: Mood) -> Leds {
        let leds = match self.mode {
            LedMode::Off => Leds::OFF,
            LedMode::Chosen => {
                let chosen = Leds {
                    colours: self.colours,
                    blink: None,
                };
                if self.blink {
                    chosen.blinking(self.on_ms.max(20), self.off_ms.max(20))
                } else {
                    chosen
                }
            }
            LedMode::Status => match mood {
                Mood::Ready => Leds::all([0, 255, 0]),
                Mood::NotReady => Leds::all([255, 120, 0]),
                Mood::BatteryLow => Leds::all([255, 0, 0]).blinking(500, 500),
                Mood::Cut => Leds::all([255, 0, 0]),
                Mood::Flying => Leds::all([0, 0, 255]),
                Mood::Drifting => Leds::all([255, 120, 0]).blinking(150, 150),
                Mood::Landing => Leds::all([0, 0, 255]).blinking(250, 250),
                Mood::DryRun => Leds::all([160, 0, 255]),
            },
        };
        leds.dimmed(self.brightness)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_test_uses_a_bounded_profile_without_overwriting_settings() {
        let opts = FlightOptions {
            hover_test: true,
            hold: Hold::Height,
            takeoff_height: 0.8,
            ..Default::default()
        };
        let config = opts.config(Some(0.2));
        assert_eq!(config.hold, HoldMode::Spot);
        assert_eq!(config.max_drift, 0.2);
        assert_eq!(config.auto_land, Duration::from_secs(5));
        assert_eq!(config.takeoff_height, 0.3);
        assert!(config.gentle_climb);
        assert_eq!(opts.takeoff_height, 0.8);
    }

    #[test]
    fn landing_in_the_dark_is_on_unless_turned_off_even_in_the_hover_test() {
        let saved: FlightOptions = serde_json::from_str(r#"{"takeoffHeight": 0.4}"#).unwrap();
        assert!(saved.land_when_dark, "also for options saved before it");
        for hover_test in [false, true] {
            for land_when_dark in [false, true] {
                let options = FlightOptions {
                    hover_test,
                    land_when_dark,
                    ..saved
                };
                assert_eq!(options.config(None).land_when_dark, land_when_dark);
            }
        }
    }

    #[test]
    fn height_test_is_only_active_in_the_locked_test_profile() {
        let mut opts = FlightOptions {
            altitude_test: true,
            ..Default::default()
        };
        assert_eq!(opts.config(None).hold, HoldMode::Spot);
        opts.hover_test = true;
        assert_eq!(opts.config(None).hold, HoldMode::Level);
        assert_eq!(opts.config(None).auto_land, Duration::from_secs(3));
    }

    #[test]
    fn the_defaults_fly_as_the_link_does_by_default() {
        assert_eq!(
            FlightOptions::default().config(None),
            FlightConfig::default()
        );
    }

    #[test]
    fn older_or_partial_files_fall_back_to_the_defaults() {
        let options: FlightOptions =
            serde_json::from_str(r#"{"hold":"laptop","laptop":{"scale":2.0}}"#).unwrap();
        assert_eq!(options.hold, Hold::Laptop);
        assert_eq!(options.laptop.scale, 2.0);
        assert_eq!(options.laptop.position_p, 1.0);
        assert_eq!(options.takeoff_height, 0.3);
    }

    #[test]
    fn lights_follow_the_mode() {
        let mut leds = LedOptions {
            brightness: 1.0,
            ..LedOptions::default()
        };
        assert_eq!(leds.leds(Mood::Ready), Leds::all([0, 255, 0]));
        assert!(leds.leds(Mood::BatteryLow).blink.is_some());
        leds.mode = LedMode::Chosen;
        leds.colours[1] = [1, 2, 3];
        assert_eq!(leds.leds(Mood::Ready).colours[1], [1, 2, 3]);
        leds.mode = LedMode::Off;
        assert_eq!(leds.leds(Mood::Cut), Leds::OFF);
    }
}
