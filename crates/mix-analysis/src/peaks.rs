use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeakBucket {
    pub min: f32,
    pub max: f32,
    pub rms: f32,
}

/// Downsampled waveform peak representation for fast GUI rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformPeaks {
    pub samples_per_bucket: usize,
    pub buckets: Vec<PeakBucket>,
}

impl WaveformPeaks {
    pub fn compute(left: &[f64], right: &[f64], samples_per_bucket: usize) -> Self {
        let step = samples_per_bucket.max(1);
        let len = left.len().min(right.len());
        let mut buckets = Vec::with_capacity(len.div_ceil(step));

        for start in (0..len).step_by(step) {
            let end = (start + step).min(len);
            let mut min_v = f32::MAX;
            let mut max_v = f32::MIN;
            let mut sum_sq = 0.0_f64;

            for i in start..end {
                let mono = 0.5 * (left[i] + right[i]);
                let m32 = mono as f32;
                min_v = min_v.min(m32);
                max_v = max_v.max(m32);
                sum_sq += mono * mono;
            }

            let count = (end - start) as f64;
            let rms = (sum_sq / count).sqrt() as f32;
            buckets.push(PeakBucket {
                min: min_v,
                max: max_v,
                rms,
            });
        }

        Self {
            samples_per_bucket: step,
            buckets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_peak_buckets_and_handles_empty() {
        let empty = WaveformPeaks::compute(&[], &[], 4);
        assert!(empty.buckets.is_empty());

        let l = [0.0, 0.5, -0.5, 1.0, 0.2];
        let r = [0.0, 0.5, -0.5, 1.0, 0.2];
        let peaks = WaveformPeaks::compute(&l, &r, 4);
        assert_eq!(peaks.buckets.len(), 2);
        assert!((peaks.buckets[0].min + 0.5).abs() < 1e-6);
        assert!((peaks.buckets[0].max - 1.0).abs() < 1e-6);
        assert!((peaks.buckets[1].rms - 0.2).abs() < 1e-6);
    }
}
