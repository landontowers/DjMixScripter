use mix_types::MixError;
use rubato::{
    Resampler, SincFixedOut, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

/// Vinyl-style variable-speed stereo resampler (pitch shifts proportionally with tempo).
pub struct VinylResampler {
    inner: SincFixedOut<f64>,
    scratch_in: [Vec<f64>; 2],
    scratch_out: [Vec<f64>; 2],
}

impl VinylResampler {
    pub fn new(initial_ratio: f64, output_block_size: usize) -> Result<Self, MixError> {
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let inner = SincFixedOut::<f64>::new(
            initial_ratio.clamp(0.25, 4.0),
            4.0,
            params,
            output_block_size,
            2,
        )
        .map_err(|e| MixError::DspInit(format!("rubato init failed: {e}")))?;

        let max_in = inner.input_frames_max();
        Ok(Self {
            inner,
            scratch_in: [Vec::with_capacity(max_in), Vec::with_capacity(max_in)],
            scratch_out: [
                vec![0.0; output_block_size],
                vec![0.0; output_block_size],
            ],
        })
    }

    pub fn input_frames_next(&self) -> usize {
        self.inner.input_frames_next()
    }

    pub fn set_resample_ratio(&mut self, ratio: f64) -> Result<(), MixError> {
        self.inner
            .set_resample_ratio(ratio.clamp(0.25, 4.0), true)
            .map_err(|e| MixError::DspProcess(format!("rubato ratio error: {e}")))
    }

    pub fn process_block(
        &mut self,
        in_left: &[f64],
        in_right: &[f64],
        out_left: &mut [f64],
        out_right: &mut [f64],
    ) -> Result<(), MixError> {
        self.scratch_in[0].clear();
        self.scratch_in[1].clear();
        self.scratch_in[0].extend_from_slice(in_left);
        self.scratch_in[1].extend_from_slice(in_right);

        let (_, out_frames) = self
            .inner
            .process_into_buffer(&self.scratch_in, &mut self.scratch_out, None)
            .map_err(|e| MixError::DspProcess(format!("rubato process error: {e}")))?;

        let n = out_frames.min(out_left.len()).min(out_right.len());
        out_left[..n].copy_from_slice(&self.scratch_out[0][..n]);
        out_right[..n].copy_from_slice(&self.scratch_out[1][..n]);
        Ok(())
    }

    pub fn reset(&mut self) {
        self.inner.reset();
    }
}

/// Converts a stereo `f64` buffer from `src_rate` to `dst_rate` using windowed-sinc interpolation.
pub fn resample_stereo(
    src_rate: u32,
    dst_rate: u32,
    left: &[f64],
    right: &[f64],
) -> Result<(Vec<f64>, Vec<f64>), MixError> {
    if left.len() != right.len() {
        return Err(MixError::DspProcess(
            "left and right channel lengths must match for resampling".into(),
        ));
    }
    if src_rate == dst_rate || left.is_empty() {
        return Ok((left.to_vec(), right.to_vec()));
    }

    let ratio = dst_rate as f64 / src_rate as f64;
    let out_chunk = 1024_usize;
    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Cubic,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let mut resampler = SincFixedOut::<f64>::new(ratio, 1.0, params, out_chunk, 2)
        .map_err(|e| MixError::DspInit(format!("rubato src init failed: {e}")))?;

    let expected_out = (left.len() as f64 * ratio).round() as usize;
    let mut out_l = Vec::with_capacity(expected_out + out_chunk);
    let mut out_r = Vec::with_capacity(expected_out + out_chunk);

    let max_in = resampler.input_frames_max();
    let mut in_buf = [Vec::with_capacity(max_in), Vec::with_capacity(max_in)];
    let mut out_buf = [vec![0.0; out_chunk], vec![0.0; out_chunk]];
    let mut pos = 0_usize;

    while out_l.len() < expected_out {
        let need = resampler.input_frames_next();
        in_buf[0].clear();
        in_buf[1].clear();

        let avail = left.len().saturating_sub(pos);
        let take = avail.min(need);
        in_buf[0].extend_from_slice(&left[pos..pos + take]);
        in_buf[1].extend_from_slice(&right[pos..pos + take]);
        if take < need {
            in_buf[0].resize(need, 0.0);
            in_buf[1].resize(need, 0.0);
        }
        pos = (pos + take).min(left.len());

        let (_, got) = resampler
            .process_into_buffer(&in_buf, &mut out_buf, None)
            .map_err(|e| MixError::DspProcess(format!("rubato src process failed: {e}")))?;

        out_l.extend_from_slice(&out_buf[0][..got]);
        out_r.extend_from_slice(&out_buf[1][..got]);
    }

    out_l.truncate(expected_out);
    out_r.truncate(expected_out);
    Ok((out_l, out_r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vinyl_resampler_processes_and_updates_ratio() {
        let mut r = VinylResampler::new(1.05, 512).expect("resampler init");
        let need = r.input_frames_next();
        assert!(need > 0);
        let in_l = vec![0.25; need];
        let in_r = vec![-0.25; need];
        let mut out_l = vec![0.0; 512];
        let mut out_r = vec![0.0; 512];
        r.process_block(&in_l, &in_r, &mut out_l, &mut out_r)
            .expect("process");
        r.set_resample_ratio(0.95).expect("set ratio");
        r.reset();
    }

    #[test]
    fn resample_stereo_converts_44100_to_48000_preserving_duration_and_tone() {
        let src_sr = 44_100;
        let dst_sr = 48_000;
        let in_l: Vec<f64> = (0..src_sr as usize)
            .map(|i| 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / src_sr as f64).sin())
            .collect();
        let in_r = in_l.clone();

        let (id_l, _) = resample_stereo(src_sr, src_sr, &in_l, &in_r).unwrap();
        assert_eq!(id_l.len(), src_sr as usize);

        let (out_l, out_r) = resample_stereo(src_sr, dst_sr, &in_l, &in_r).unwrap();
        assert_eq!(out_l.len(), dst_sr as usize);
        assert_eq!(out_r.len(), dst_sr as usize);

        // Verify 1 kHz tone amplitude is preserved in steady-state middle
        let peak = out_l[4000..44_000]
            .iter()
            .fold(0.0_f64, |m, &x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.02, "expected ~0.5 peak, got {peak}");
    }
}
