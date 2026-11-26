//! The kinds of pinch-start model this app runs, and what each reads.
//!
//! * [`ModelKind::PpgImu`], which Model Lab trains by default: the pulse sensor's 1,701 features
//!   ([`pinch_inference::ppg_onset`]) and the motion sensors' 1,032 ([`pinch_inference::imu_onset`]), in that order, read by
//!   trees.
//! * [`ModelKind::CnnMedian`], which Model Lab can train instead: the last second of motion and pulse, each channel scaled
//!   by its recent median ([`pinch_inference::cnn_input`]), read by a small convolutional network ([`crate::cnn`]).
//! * [`ModelKind::CnnV2`], the v2 CNN Model Lab can also train: the same channels plus the accelerometer's jerk envelope
//!   at 100 Hz ([`pinch_inference::cnn_input::inputs_v2`]), one branch per sensor ([`crate::cnn_branches`]), behind a peak
//!   gate its manifest sets ([`crate::bundle::Gate`]).
//! * [`ModelKind::CnnV3`], the v3 CNN: many gestures from your recordings and other people's, 1.5 s scaled against
//!   itself with a pulse-present channel ([`pinch_inference::cnn_input::inputs_v3`]), its pulse branch gated by it.
//! * [`ModelKind::Cnn`], the earlier CNN: the same network and inputs scaled by a rolling mean and deviation, which a burst
//!   of motion upsets for 10 s. Versions trained on it keep running as they were.
//! * [`ModelKind::PpgOnly`], the earlier model: the pulse sensor's features alone. Versions trained before the motion model
//!   keep running.
//!
//! A bundle says which it is by its preprocessing kind, and must then declare exactly that kind's sources and features.

use std::sync::LazyLock;

use model_lab_core::{InputContract, StreamSource};
use pinch_inference::cnn_input::{self, Scaling};
use pinch_inference::{imu_onset, ppg_onset};

use crate::bundle::{STRIDE_MS, WINDOW_MS};
use crate::training::MIN_WINDOW_SAMPLES;

pub const PPG_ONLY_PREPROCESSING: &str = "ppg_multiscale_onset";
pub const PPG_IMU_PREPROCESSING: &str = "ppg_imu_onset";
pub const CNN_PREPROCESSING: &str = "ppg_imu_cnn";
pub const CNN_MEDIAN_PREPROCESSING: &str = "ppg_imu_cnn_median";
pub const CNN_V2_PREPROCESSING: &str = "ppg_imu_cnn_v2";
pub const CNN_V3_PREPROCESSING: &str = "ppg_imu_cnn_v3";
/// The history a v3 decision reads: its 1.5 s window, which it is scaled against.
pub const CNN_V3_WINDOW_MS: u32 = 1_500;
/// The fewest pulse samples a v3 window needs: one, as the pulse is optional to it.
pub const CNN_V3_MIN_SAMPLES: u32 = 1;
/// The history a CNN decision reads: its grid of 10.96 s, rounded up.
pub const CNN_WINDOW_MS: u32 = 11_000;

static PPG_IMU_FEATURE_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    ppg_onset::FEATURE_NAMES
        .iter()
        .chain(imu_onset::FEATURE_NAMES.iter())
        .cloned()
        .collect()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    PpgOnly,
    PpgImu,
    Cnn,
    CnnMedian,
    CnnV2,
    CnnV3,
}

impl ModelKind {
    /// The kind a bundle's preprocessing names, if this app runs it.
    pub fn from_preprocessing(kind: &str) -> Option<Self> {
        match kind {
            PPG_ONLY_PREPROCESSING => Some(Self::PpgOnly),
            PPG_IMU_PREPROCESSING => Some(Self::PpgImu),
            CNN_PREPROCESSING => Some(Self::Cnn),
            CNN_MEDIAN_PREPROCESSING => Some(Self::CnnMedian),
            CNN_V2_PREPROCESSING => Some(Self::CnnV2),
            CNN_V3_PREPROCESSING => Some(Self::CnnV3),
            _ => None,
        }
    }

    pub fn preprocessing(self) -> &'static str {
        match self {
            Self::PpgOnly => PPG_ONLY_PREPROCESSING,
            Self::PpgImu => PPG_IMU_PREPROCESSING,
            Self::Cnn => CNN_PREPROCESSING,
            Self::CnnMedian => CNN_MEDIAN_PREPROCESSING,
            Self::CnnV2 => CNN_V2_PREPROCESSING,
            Self::CnnV3 => CNN_V3_PREPROCESSING,
        }
    }

    /// The model file format a model of this kind is stored in (`crate::trees` or `crate::cnn`).
    pub fn model_format(self) -> &'static str {
        match self {
            Self::PpgOnly | Self::PpgImu => crate::bundle::MODEL_FORMAT,
            Self::Cnn | Self::CnnMedian => crate::bundle::CNN_MODEL_FORMAT,
            Self::CnnV2 | Self::CnnV3 => crate::bundle::CNN_BRANCHES_MODEL_FORMAT,
        }
    }

    /// How a CNN's inputs are scaled; `None` for a model of trees.
    pub fn cnn_scaling(self) -> Option<Scaling> {
        match self {
            Self::PpgOnly | Self::PpgImu => None,
            Self::Cnn => Some(Scaling::Rolling),
            Self::CnnMedian | Self::CnnV2 | Self::CnnV3 => Some(Scaling::Median),
        }
    }

    /// Whether the model reads the motion sensors as well as the pulse.
    pub fn reads_motion(self) -> bool {
        self != Self::PpgOnly
    }

    pub fn sources(self) -> Vec<StreamSource> {
        match self {
            Self::PpgOnly => vec![StreamSource::WatchPpg],
            Self::PpgImu | Self::Cnn | Self::CnnMedian | Self::CnnV2 | Self::CnnV3 => {
                vec![StreamSource::WatchPpg, StreamSource::WatchOrientation]
            }
        }
    }

    pub fn feature_names(self) -> &'static [String] {
        match self {
            Self::PpgOnly => &ppg_onset::FEATURE_NAMES,
            Self::PpgImu => &PPG_IMU_FEATURE_NAMES,
            Self::Cnn | Self::CnnMedian => &cnn_input::FEATURE_NAMES,
            Self::CnnV2 => &cnn_input::V2_FEATURE_NAMES,
            Self::CnnV3 => &cnn_input::V3_FEATURE_NAMES,
        }
    }

    pub fn feature_count(self) -> usize {
        match self {
            Self::PpgOnly => ppg_onset::FEATURE_COUNT,
            Self::PpgImu => ppg_onset::FEATURE_COUNT + imu_onset::FEATURE_COUNT,
            Self::Cnn | Self::CnnMedian => cnn_input::FEATURE_COUNT,
            Self::CnnV2 => cnn_input::V2_CHANNELS * cnn_input::CnnGrid::HZ_100.window,
            Self::CnnV3 => cnn_input::V3_CHANNELS * cnn_input::V3_GRID.window,
        }
    }

    /// The features of a model of this kind whose manifest names motion rate `motion_hz`: for the median-scaled CNN at
    /// 100 Hz, 9 channels of 100 ticks; otherwise [`ModelKind::feature_names`] (the trees' motion features keep their names
    /// at either rate, being over the same spans).
    pub fn feature_names_at(self, motion_hz: Option<u32>) -> &'static [String] {
        match (self, motion_hz) {
            (Self::CnnMedian, Some(hz)) => cnn_input::CnnGrid::at_hz(hz)
                .map_or(&cnn_input::FEATURE_NAMES[..], |g| g.feature_names()),
            // A v2 CNN at 25, 50 or 100 Hz: 10 channels of that rate's ticks.
            (Self::CnnV2, Some(hz)) => cnn_input::CnnGrid::at_hz(hz)
                .map_or(&cnn_input::V2_FEATURE_NAMES[..], |g| g.v2_feature_names()),
            _ => self.feature_names(),
        }
    }

    /// What a model of this kind reads: its sources and features, a decision every 40 ms from the pulse's last 5.6 s (the
    /// motion's 4.3 s lie inside it), or for the CNN the last 11 s of both. The trainer's manifest must declare exactly this.
    pub fn contract(self) -> InputContract {
        self.contract_at(None)
    }

    /// [`ModelKind::contract`] for a model whose manifest names motion rate `motion_hz`.
    pub fn contract_at(self, motion_hz: Option<u32>) -> InputContract {
        InputContract {
            sources: self.sources(),
            features: self.feature_names_at(motion_hz).to_vec(),
            window_ms: self.window_ms(),
            stride_ms: STRIDE_MS,
            max_gap_ms: ppg_onset::MAX_GAP_MS as u32,
            // A v3 window may have no pulse at all: it decides whenever the motion is whole.
            min_samples: if self == Self::CnnV3 { CNN_V3_MIN_SAMPLES } else { MIN_WINDOW_SAMPLES },
        }
    }
}

impl ModelKind {
    /// How much history a decision reads.
    pub fn window_ms(self) -> u32 {
        match self {
            Self::PpgOnly | Self::PpgImu => WINDOW_MS,
            Self::Cnn | Self::CnnMedian | Self::CnnV2 => CNN_WINDOW_MS,
            Self::CnnV3 => CNN_V3_WINDOW_MS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_reads_its_own_sources_and_features() {
        assert_eq!(ModelKind::PpgImu.feature_count(), 2733);
        assert_eq!(ModelKind::PpgImu.feature_names().len(), 2733);
        assert_eq!(
            ModelKind::PpgImu.feature_names()[1701],
            "imu_accel_x_raw_n320ms_q10"
        );
        assert_eq!(
            ModelKind::PpgOnly.feature_names(),
            &ppg_onset::FEATURE_NAMES[..]
        );
        assert_eq!(ModelKind::Cnn.feature_count(), 450);
        assert_eq!(ModelKind::Cnn.feature_names()[0], "cnn_accel_x_t00");
        assert!(ModelKind::Cnn.reads_motion());
        assert_eq!(ModelKind::Cnn.contract().window_ms, 11_000);
        assert_eq!(
            ModelKind::CnnMedian.contract(),
            ModelKind::Cnn.contract(),
            "the kinds differ only in how they scale"
        );
        assert_eq!(ModelKind::Cnn.cnn_scaling(), Some(Scaling::Rolling));
        assert_eq!(ModelKind::CnnMedian.cnn_scaling(), Some(Scaling::Median));
        assert_eq!(ModelKind::PpgImu.cnn_scaling(), None);
        for kind in [
            ModelKind::PpgOnly,
            ModelKind::PpgImu,
            ModelKind::Cnn,
            ModelKind::CnnMedian,
            ModelKind::CnnV2,
        ] {
            assert_eq!(
                ModelKind::from_preprocessing(kind.preprocessing()),
                Some(kind)
            );
            kind.contract().validate().unwrap();
        }
        assert_eq!(ModelKind::from_preprocessing("spike_extraction"), None);
        assert_eq!(ModelKind::CnnV2.feature_count(), 1000);
        assert_eq!(
            ModelKind::CnnV2.feature_names()[999],
            "cnn_accel_jerk_env_t99"
        );
        assert_eq!(ModelKind::CnnV2.model_format(), "cnn-branches");
    }
}
