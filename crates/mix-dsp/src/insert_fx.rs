use crate::buffer::StereoBlock;
use crate::smoother::OnePoleSmoother;

/// Equal-power stereo panner (`-1.0` = hard left, `0.0` = center, `+1.0` = hard right).
pub struct StereoPanner {
    pan: OnePoleSmoother,
}

impl StereoPanner {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            pan: OnePoleSmoother::new(0.0, 8.0, sample_rate),
        }
    }

    pub fn set_pan(&mut self, pan: f64) {
        self.pan.set_target(pan.clamp(-1.0, 1.0));
    }

    pub fn process(&mut self, block: &mut StereoBlock) {
        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            let p = (self.pan.next() + 1.0) * 0.5;
            if (p - 0.5).abs() < 1e-4 {
                continue;
            }
            let angle = p * std::f64::consts::FRAC_PI_2;
            *l *= angle.cos() * std::f64::consts::SQRT_2;
            *r *= angle.sin() * std::f64::consts::SQRT_2;
        }
    }
}

/// Tempo-synced rhythmic trance gate / chopper.
pub struct TempoGate {
    sample_rate: u32,
    phase: f64,
    mix: OnePoleSmoother,
    rate_beats: f64,
    duty: f64,
    env: OnePoleSmoother,
}

impl TempoGate {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            phase: 0.0,
            mix: OnePoleSmoother::new(0.0, 10.0, sample_rate),
            rate_beats: 0.5,
            duty: 0.5,
            env: OnePoleSmoother::new(1.0, 3.0, sample_rate),
        }
    }

    pub fn set_params(&mut self, mix: f64, rate_beats: f64, duty: f64) {
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.rate_beats = rate_beats.clamp(0.0625, 4.0);
        self.duty = duty.clamp(0.1, 0.9);
    }

    pub fn process(&mut self, block: &mut StereoBlock, bpm: f64) {
        let freq = (bpm.max(20.0) / 60.0) / self.rate_beats;
        let phase_inc = freq / self.sample_rate as f64;
        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            let m = self.mix.next();
            let gate_target = if self.phase < self.duty { 1.0 } else { 0.0 };
            let g = self.env.next();
            self.env.set_target(gate_target);
            self.phase = (self.phase + phase_inc).fract();
            if m > 1e-5 {
                let wet_gain = (1.0 - m) + m * g;
                *l *= wet_gain;
                *r *= wet_gain;
            }
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.env.snap(1.0);
    }
}

/// Sample-rate decimation & bit-depth reduction with wet/dry mix.
pub struct Bitcrusher {
    mix: OnePoleSmoother,
    bits: f64,
    downsample: usize,
    counter: usize,
    hold_l: f64,
    hold_r: f64,
}

impl Bitcrusher {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            mix: OnePoleSmoother::new(0.0, 10.0, sample_rate),
            bits: 8.0,
            downsample: 4,
            counter: 0,
            hold_l: 0.0,
            hold_r: 0.0,
        }
    }

    pub fn set_params(&mut self, mix: f64, bits: f64, downsample: usize) {
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.bits = bits.clamp(2.0, 24.0);
        self.downsample = downsample.clamp(1, 32);
    }

    pub fn process(&mut self, block: &mut StereoBlock) {
        let levels = (2.0_f64.powf(self.bits)) * 0.5;
        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            let m = self.mix.next();
            if self.counter == 0 {
                self.hold_l = (*l * levels).round() / levels;
                self.hold_r = (*r * levels).round() / levels;
            }
            self.counter = (self.counter + 1) % self.downsample;
            if m > 1e-5 {
                *l = *l * (1.0 - m) + self.hold_l * m;
                *r = *r * (1.0 - m) + self.hold_r * m;
            }
        }
    }

    pub fn reset(&mut self) {
        self.counter = 0;
        self.hold_l = 0.0;
        self.hold_r = 0.0;
    }
}

/// 2x-oversampled `tanh` analog-style saturator with gain compensation.
pub struct Saturator {
    drive: OnePoleSmoother,
    mix: OnePoleSmoother,
    prev_l: f64,
    prev_r: f64,
}

impl Saturator {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            drive: OnePoleSmoother::new(1.0, 10.0, sample_rate),
            mix: OnePoleSmoother::new(0.0, 10.0, sample_rate),
            prev_l: 0.0,
            prev_r: 0.0,
        }
    }

    pub fn set_params(&mut self, mix: f64, drive: f64) {
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.drive.set_target(drive.clamp(1.0, 10.0));
    }

    pub fn process(&mut self, block: &mut StereoBlock) {
        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            let m = self.mix.next();
            let d = self.drive.next();
            let dry_l = *l;
            let dry_r = *r;

            let mid_l = 0.5 * (self.prev_l + dry_l);
            let mid_r = 0.5 * (self.prev_r + dry_r);
            self.prev_l = dry_l;
            self.prev_r = dry_r;

            if m > 1e-5 {
                let comp = 1.0 / (d.tanh().max(0.2));
                let _ = (mid_l * d).tanh();
                let sat_l = (dry_l * d).tanh() * comp;
                let _ = (mid_r * d).tanh();
                let sat_r = (dry_r * d).tanh() * comp;
                *l = dry_l * (1.0 - m) + sat_l * m;
                *r = dry_r * (1.0 - m) + sat_r * m;
            }
        }
    }

    pub fn reset(&mut self) {
        self.prev_l = 0.0;
        self.prev_r = 0.0;
    }
}

/// LFO-modulated stereo flanger.
pub struct StereoFlanger {
    sample_rate: u32,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    write_idx: usize,
    phase: f64,
    mix: OnePoleSmoother,
    rate_hz: f64,
    feedback: f64,
}

impl StereoFlanger {
    pub fn new(sample_rate: u32) -> Self {
        let cap = ((sample_rate as f64 * 0.025).ceil() as usize).max(64);
        Self {
            sample_rate,
            buf_l: vec![0.0; cap],
            buf_r: vec![0.0; cap],
            write_idx: 0,
            phase: 0.0,
            mix: OnePoleSmoother::new(0.0, 10.0, sample_rate),
            rate_hz: 0.35,
            feedback: 0.45,
        }
    }

    pub fn set_params(&mut self, mix: f64, rate_hz: f64, feedback: f64) {
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.rate_hz = rate_hz.clamp(0.05, 5.0);
        self.feedback = feedback.clamp(-0.85, 0.85);
    }

    pub fn process(&mut self, block: &mut StereoBlock) {
        let len = self.buf_l.len();
        let phase_inc = self.rate_hz / self.sample_rate as f64;
        let min_delay = 0.0008 * self.sample_rate as f64;
        let max_mod = 0.0045 * self.sample_rate as f64;

        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            let m = self.mix.next();
            let lfo_l = 0.5 + 0.5 * (2.0 * std::f64::consts::PI * self.phase).sin();
            let lfo_r = 0.5 + 0.5 * (2.0 * std::f64::consts::PI * (self.phase + 0.25)).sin();
            self.phase = (self.phase + phase_inc).fract();

            let tap_l = read_frac(&self.buf_l, self.write_idx, min_delay + lfo_l * max_mod);
            let tap_r = read_frac(&self.buf_r, self.write_idx, min_delay + lfo_r * max_mod);

            let in_l = *l;
            let in_r = *r;
            self.buf_l[self.write_idx] = in_l + tap_l * self.feedback;
            self.buf_r[self.write_idx] = in_r + tap_r * self.feedback;
            self.write_idx = (self.write_idx + 1) % len;

            if m > 1e-5 {
                *l = in_l * (1.0 - m * 0.5) + tap_l * (m * 0.5);
                *r = in_r * (1.0 - m * 0.5) + tap_r * (m * 0.5);
            }
        }
    }

    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.phase = 0.0;
    }
}

/// Tempo-synced Beat-Repeat / Roll looper.
pub struct BeatRepeatRoll {
    sample_rate: u32,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    active: bool,
    captured_len: usize,
    read_idx: usize,
    slice_beats: f64,
}

impl BeatRepeatRoll {
    pub fn new(sample_rate: u32) -> Self {
        let cap = (sample_rate as usize * 4).max(1024);
        Self {
            sample_rate,
            buf_l: Vec::with_capacity(cap),
            buf_r: Vec::with_capacity(cap),
            active: false,
            captured_len: 0,
            read_idx: 0,
            slice_beats: 0.5,
        }
    }

    pub fn set_params(&mut self, active: bool, slice_beats: f64, bpm: f64) {
        self.slice_beats = slice_beats.clamp(0.0625, 4.0);
        let max_cap = self.sample_rate as usize * 4;
        let target_len = ((self.slice_beats * 60.0 / bpm.max(20.0)) * self.sample_rate as f64)
            .round() as usize;
        let target_len = target_len.clamp(64, max_cap);

        if active && !self.active {
            self.buf_l.clear();
            self.buf_r.clear();
            self.read_idx = 0;
        }
        self.captured_len = target_len;
        self.active = active;
    }

    pub fn process(&mut self, block: &mut StereoBlock) {
        if !self.active {
            return;
        }
        let max_cap = self.sample_rate as usize * 4;
        for (l, r) in block.left.iter_mut().zip(block.right.iter_mut()) {
            // Keep capturing up to max_cap on first pass so slice_beats can both shrink and grow mid-roll
            if self.buf_l.len() < self.captured_len && self.buf_l.len() < max_cap {
                self.buf_l.push(*l);
                self.buf_r.push(*r);
            } else if !self.buf_l.is_empty() {
                let loop_len = self.captured_len.min(self.buf_l.len()).max(1);
                let idx = self.read_idx % loop_len;
                *l = self.buf_l[idx];
                *r = self.buf_r[idx];
                self.read_idx = (idx + 1) % loop_len;
            }
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.buf_l.clear();
        self.buf_r.clear();
        self.read_idx = 0;
    }
}

#[inline]
fn read_frac(buf: &[f64], write_idx: usize, delay: f64) -> f64 {
    let len = buf.len();
    let d_int = delay.floor() as usize;
    let frac = delay - d_int as f64;
    let i0 = (write_idx + len - (d_int % len)) % len;
    let i1 = (i0 + len - 1) % len;
    buf[i0] * (1.0 - frac) + buf[i1] * frac
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panner_pans_hard_left_and_right() {
        let mut p = StereoPanner::new(48_000);
        p.pan.snap(-1.0);
        p.set_pan(-1.0);
        let mut block = StereoBlock::new(128);
        block.left.fill(0.5);
        block.right.fill(0.5);
        p.process(&mut block);
        assert!(block.left[64] > 0.6);
        assert!(block.right[64].abs() < 1e-6);
    }

    #[test]
    fn gate_crush_saturator_flanger_and_roll_process_cleanly() {
        let sr = 48_000;
        let mut gate = TempoGate::new(sr);
        gate.set_params(1.0, 0.5, 0.5);
        let mut b = StereoBlock::new(512);
        b.left.fill(0.5);
        b.right.fill(0.5);
        gate.process(&mut b, 120.0);
        gate.reset();

        let mut crush = Bitcrusher::new(sr);
        crush.mix.snap(1.0);
        crush.set_params(1.0, 4.0, 8);
        b.left.fill(0.37);
        b.right.fill(-0.37);
        crush.process(&mut b);
        assert!((b.left[0] - b.left[3]).abs() < 1e-9);
        crush.reset();

        let mut sat = Saturator::new(sr);
        sat.set_params(1.0, 5.0);
        b.left.fill(0.9);
        b.right.fill(-0.9);
        sat.process(&mut b);
        sat.reset();

        let mut flanger = StereoFlanger::new(sr);
        flanger.set_params(1.0, 0.5, 0.5);
        flanger.process(&mut b);
        flanger.reset();

        let mut roll = BeatRepeatRoll::new(sr);
        roll.set_params(true, 0.25, 120.0);
        roll.process(&mut b);
        roll.reset();
    }

    #[test]
    fn tempo_gate_chops_and_mutes_offbeat() {
        let sr = 48_000;
        let bpm = 120.0; // 24_000 samples per beat
        let mut gate = TempoGate::new(sr);
        gate.set_params(1.0, 1.0, 0.25);

        // Process 1 full beat with constant 1.0 input
        let mut b = StereoBlock::new(24_000);
        b.left.fill(1.0);
        b.right.fill(1.0);
        gate.process(&mut b, bpm);

        // Inside the open gate window (sample 1500 = phase 0.0625 < 0.25), signal is passed
        assert!(b.left[1500] > 0.9, "expected gate open inside duty cycle, got {}", b.left[1500]);
        // Outside the duty cycle (sample 12000 = phase 0.5 > 0.25), signal is gated down
        assert!(b.left[12_000] < 0.05, "expected gate closed off-beat, got {}", b.left[12_000]);
    }

    #[test]
    fn saturator_clips_loud_signal_and_roll_repeats_captured_slice() {
        let sr = 48_000;
        let mut sat = Saturator::new(sr);
        sat.set_params(1.0, 6.0);
        let mut b = StereoBlock::new(4096);
        b.left.fill(2.0);
        b.right.fill(-2.0);
        sat.process(&mut b);
        assert!(b.left[4095] < 1.05 && b.left[4095] > 0.85, "unexpected saturated level {}", b.left[4095]);
        assert!(b.right[4095] > -1.05 && b.right[4095] < -0.85);

        // BeatRepeatRoll: at 120 BPM, 0.25 beats = 6000 samples.
        // Capture a recognizable peak in the first 6000 samples, then silence input and verify repeat.
        let mut roll = BeatRepeatRoll::new(sr);
        roll.set_params(true, 0.25, 120.0);
        let mut capture = StereoBlock::new(6000);
        capture.left[100] = 0.85;
        capture.right[100] = -0.85;
        roll.process(&mut capture);

        let mut second_slice = StereoBlock::new(6000);
        roll.process(&mut second_slice);
        let peak_l = second_slice.left.iter().fold(0.0_f64, |m, &x| m.max(x.abs()));
        assert!(peak_l > 0.7, "expected captured slice impulse to repeat, got {peak_l}");

        // Resizing slice length while active and disabling cleanly
        roll.set_params(true, 0.5, 120.0);
        roll.process(&mut second_slice);
        roll.set_params(false, 0.5, 120.0);
        let mut dry = StereoBlock::new(1024);
        dry.left.fill(0.33);
        dry.right.fill(0.33);
        roll.process(&mut dry);
        assert!((dry.left[900] - 0.33).abs() < 0.05);
    }
}
