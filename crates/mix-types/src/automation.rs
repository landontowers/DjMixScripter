use serde::{Deserialize, Serialize};

use crate::ir::{AstOrigin, ParamTarget};
use crate::tempo::TempoMap;

/// Resolved timeline coordinate for a keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimelineTime {
    pub beat: f64,
    pub sample: u64,
}

impl TimelineTime {
    pub fn from_beat(beat: f64, tempo_map: &TempoMap, sample_rate: u32) -> Self {
        let sample = tempo_map.beat_to_sample(beat, sample_rate).max(0.0).round() as u64;
        Self { beat, sample }
    }

    pub fn from_sample(sample: u64, tempo_map: &TempoMap, sample_rate: u32) -> Self {
        let beat = tempo_map.sample_to_beat(sample as f64, sample_rate);
        Self { beat, sample }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum CurveType {
    #[default]
    Linear,
    SCurve,
    Exponential {
        tension: f64,
    },
    Logarithmic {
        tension: f64,
    },
    Step,
}

impl CurveType {
    /// Interpolates normalized progress `u` in `[0.0, 1.0]`.
    pub fn shape(&self, u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        match *self {
            CurveType::Linear => u,
            CurveType::SCurve => 0.5 - 0.5 * (std::f64::consts::PI * u).cos(),
            CurveType::Exponential { tension } => {
                let p = tension.max(0.01);
                u.powf(p)
            }
            CurveType::Logarithmic { tension } => {
                let p = tension.max(0.01);
                1.0 - (1.0 - u).powf(p)
            }
            CurveType::Step => {
                if u >= 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub time: TimelineTime,
    pub value: f64,
    pub curve: CurveType,
    pub origin: Option<AstOrigin>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationTrack {
    pub target: ParamTarget,
    pub default_value: f64,
    pub keyframes: Vec<Keyframe>,
}

impl AutomationTrack {
    pub fn new(target: ParamTarget, default_value: f64) -> Self {
        Self {
            target,
            default_value,
            keyframes: Vec::new(),
        }
    }

    /// Evaluates the curve at an exact sample index.
    pub fn evaluate_at_sample(&self, sample: u64) -> f64 {
        if self.keyframes.is_empty() {
            return self.default_value;
        }
        if sample < self.keyframes[0].time.sample {
            return self.default_value;
        }
        if sample == self.keyframes[0].time.sample {
            return self.keyframes[0].value;
        }
        let last = &self.keyframes[self.keyframes.len() - 1];
        if sample >= last.time.sample {
            return last.value;
        }

        let idx = self
            .keyframes
            .partition_point(|k| k.time.sample <= sample)
            .saturating_sub(1);
        let k0 = &self.keyframes[idx];
        let k1 = &self.keyframes[idx + 1];

        let span = k1.time.sample.saturating_sub(k0.time.sample);
        if span == 0 {
            return k1.value;
        }

        let u = (sample - k0.time.sample) as f64 / span as f64;
        let shaped = k0.curve.shape(u);
        k0.value + (k1.value - k0.value) * shaped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::ParamTarget;

    #[test]
    fn evaluates_linear_and_scurve_keyframes() {
        let tm = TempoMap::constant(120.0); // 24000 samples per beat at 48kHz
        let mut track = AutomationTrack::new(
            ParamTarget::DeckFader {
                deck: "A".into(),
            },
            1.0,
        );
        track.keyframes = vec![
            Keyframe {
                time: TimelineTime::from_beat(0.0, &tm, 48_000),
                value: 0.5,
                curve: CurveType::Linear,
                origin: None,
            },
            Keyframe {
                time: TimelineTime::from_beat(2.0, &tm, 48_000),
                value: 1.0,
                curve: CurveType::SCurve,
                origin: None,
            },
            Keyframe {
                time: TimelineTime::from_beat(4.0, &tm, 48_000),
                value: 0.0,
                curve: CurveType::Linear,
                origin: None,
            },
        ];

        assert!((track.evaluate_at_sample(0) - 0.5).abs() < 1e-9);
        assert!((track.evaluate_at_sample(24_000) - 0.75).abs() < 1e-9);
        assert!((track.evaluate_at_sample(48_000) - 1.0).abs() < 1e-9);
        assert!((track.evaluate_at_sample(72_000) - 0.5).abs() < 1e-9);
        assert!((track.evaluate_at_sample(96_000) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn curve_types_and_edge_cases() {
        assert!((CurveType::Linear.shape(-0.5) - 0.0).abs() < 1e-9);
        assert!((CurveType::Linear.shape(1.5) - 1.0).abs() < 1e-9);
        assert!((CurveType::Exponential { tension: 2.0 }.shape(0.5) - 0.25).abs() < 1e-9);
        assert!((CurveType::Logarithmic { tension: 2.0 }.shape(0.5) - 0.75).abs() < 1e-9);
        assert!((CurveType::Step.shape(0.99) - 0.0).abs() < 1e-9);
        assert!((CurveType::Step.shape(1.0) - 1.0).abs() < 1e-9);

        let tm = TempoMap::constant(120.0);
        let t = TimelineTime::from_sample(24_000, &tm, 48_000);
        assert!((t.beat - 1.0).abs() < 1e-9);

        let empty = AutomationTrack::new(ParamTarget::Crossfader, -0.25);
        assert!((empty.evaluate_at_sample(12345) + 0.25).abs() < 1e-9);
    }
}
