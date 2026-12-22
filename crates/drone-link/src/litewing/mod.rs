//! Flies a CircuitDigest LiteWing, an ESP32-S3 drone running Espressif's ESP-Drone firmware, which speaks the
//! Crazyflie protocol (CRTP) over Wi-Fi.
//!
//! Unlike the WIFI UAV drones, it reports back, and with its optical-flow and distance module it holds its own height
//! and position. So the desktop asks for a height and gentle speeds rather than raw sticks, and reads battery,
//! position and attitude back. [`crtp`] holds the wire format, [`Flight`] decides what may be sent, and [`LiteWing`]
//! sends it over UDP, or over USB through a [`Flipzero`]. The format is written up in `docs/protocols/litewing-crtp.md`.

pub mod crtp;
mod flight;
mod ground;
mod leds;
mod link;
mod log;
mod param;
mod reckoning;
mod recorder;
mod usb;

pub use flight::{
    AfterSteering, Cutout, Flight, FlightConfig, FlightError, FlightPhase, Goal, HoldMode, Motion,
    RouteProgress, Setpoint, Spot, Step,
};
pub use ground::{GroundReading, GroundStage, GroundStatus, Separated, Tilt};
pub use leds::{Blink, Colour, LED_COUNT, Leds};
pub use link::{Event, LiteWing, LiteWingConfig, LiteWingEndpoint, LiteWingError, LiteWingStatus};
pub use log::{Telemetry, TelemetryPhase, TelemetryReader};
pub use param::{
    FLOW_FOUND, FLOW_IGNORED, FLOW_RESTART, HOME_RESET, LED_COUNT_SETTING, ParamPhase, ParamReader,
    ParamWrite, RANGE_IGNORED, SETTINGS, Setting, WriteError, WriteOutcome, setting_names,
};
pub use reckoning::{Gains, Reckoned, Reckoning, ReckoningConfig};
pub use recorder::{FlightRecorder, HEADER as RECORDING_HEADER};
pub use usb::{Flipzero, FlipzeroStatus};
