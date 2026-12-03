use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use mix_dsp::{StreamResampler, resample_stereo};
use mix_types::MixError;

use crate::renderer::{MixPlaybackEngine, RenderedAudio};

/// Non-blocking live-streaming audio preview transport for GUI/interactive playback.
pub struct PreviewTransport {
    cursor: Arc<AtomicUsize>,
    paused: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    loop_range: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    total_frames: usize,
    sample_rate: u32,
    _stream: cpal::Stream,
    _producer: Option<JoinHandle<()>>,
}

// Safety: cpal::Stream is kept alive on the owning thread/mutex; all shared state is atomic.
unsafe impl Send for PreviewTransport {}

impl PreviewTransport {
    /// Starts instantaneous live-streaming playback directly from `MixPlaybackEngine`.
    pub fn start_live(mut engine: MixPlaybackEngine, loop_range: bool) -> Result<Self, MixError> {
        let (device, config) = open_default_output()?;
        let sample_rate = engine.sample_rate();
        let device_rate = config.sample_rate;
        let channels = config.channels as usize;
        let total_frames = engine.total_samples();
        let mut feeder = RingFeeder::new(sample_rate, device_rate, engine.block_size())?;
        // The ring and the callback run at the device rate; the cursor counts mix samples.
        let mix_frames_per_device_frame = sample_rate as f64 / device_rate as f64;

        const RING_CAP: usize = 16_384; // ~370 ms buffer at 44.1 kHz
        let ring = Arc::new(Mutex::new(VecDeque::<(f32, f32)>::with_capacity(RING_CAP)));

        let cursor = Arc::new(AtomicUsize::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let loop_flag = Arc::new(AtomicBool::new(loop_range));
        let finished = Arc::new(AtomicBool::new(false));

        // Pre-fill 2 blocks (~23 ms) so audio starts instantaneously
        {
            let mut q = ring.lock().unwrap();
            for _ in 0..2 {
                if let Ok(Some((l, r, _))) = engine.next_block() {
                    feeder.push(&mut q, l, r)?;
                } else {
                    finished.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }

        let ring_prod = Arc::clone(&ring);
        let stopped_prod = Arc::clone(&stopped);
        let loop_prod = Arc::clone(&loop_flag);
        let finished_prod = Arc::clone(&finished);

        let producer = std::thread::Builder::new()
            .name("mix-live-audio".into())
            .spawn(move || {
                while !stopped_prod.load(Ordering::Relaxed) {
                    let current_len = { ring_prod.lock().unwrap().len() };
                    if current_len >= RING_CAP - 1024 {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }

                    match engine.next_block() {
                        Ok(Some((l, r, _))) => {
                            let mut q = ring_prod.lock().unwrap();
                            if feeder.push(&mut q, l, r).is_err() {
                                finished_prod.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        Ok(None) => {
                            if loop_prod.load(Ordering::Relaxed) {
                                engine.reset_to_start();
                            } else {
                                finished_prod.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        Err(_) => {
                            finished_prod.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            })
            .map_err(|e| MixError::DspInit(format!("failed to spawn audio producer: {e}")))?;

        let ring_cb = Arc::clone(&ring);
        let cursor_cb = Arc::clone(&cursor);
        let paused_cb = Arc::clone(&paused);
        let stopped_cb = Arc::clone(&stopped);
        let loop_cb = Arc::clone(&loop_flag);
        let mut cursor_frac = 0.0_f64;

        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    let frames_needed = data.len() / channels.max(1);
                    if stopped_cb.load(Ordering::Relaxed) || paused_cb.load(Ordering::Relaxed) {
                        data.fill(0.0);
                        return;
                    }
                    let mut q = ring_cb.lock().unwrap();
                    let mut advanced = 0usize;
                    for f in 0..frames_needed {
                        if let Some((l, r)) = q.pop_front() {
                            write_frame(data, f, channels, l, r);
                            advanced += 1;
                        } else {
                            write_frame(data, f, channels, 0.0, 0.0);
                        }
                    }
                    if advanced > 0 {
                        let exact = advanced as f64 * mix_frames_per_device_frame + cursor_frac;
                        let step = exact.floor();
                        cursor_frac = exact - step;
                        let step = step as usize;
                        let prev = cursor_cb.load(Ordering::Relaxed);
                        let next = if loop_cb.load(Ordering::Relaxed) && total_frames > 0 {
                            (prev + step) % total_frames
                        } else {
                            (prev + step).min(total_frames)
                        };
                        cursor_cb.store(next, Ordering::Relaxed);
                    }
                },
                |err| eprintln!("cpal stream error: {err}"),
                None,
            )
            .map_err(|e| MixError::DspInit(format!("build_output_stream failed: {e}")))?;

        stream
            .play()
            .map_err(|e| MixError::DspProcess(format!("stream play failed: {e}")))?;

        Ok(Self {
            cursor,
            paused,
            stopped,
            loop_range: loop_flag,
            finished,
            total_frames,
            sample_rate,
            _stream: stream,
            _producer: Some(producer),
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn set_loop(&self, loop_range: bool) {
        self.loop_range.store(loop_range, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn cursor_sample(&self) -> usize {
        self.cursor.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        if self.stopped.load(Ordering::Relaxed) || self.paused.load(Ordering::Relaxed) {
            return false;
        }
        if self.loop_range.load(Ordering::Relaxed) {
            return true;
        }
        !self.finished.load(Ordering::Relaxed) || self.cursor.load(Ordering::Relaxed) < self.total_frames
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

impl Drop for PreviewTransport {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(handle) = self._producer.take() {
            let _ = handle.join();
        }
    }
}

/// Opens the default output device at the rate it is already running at.
///
/// Asking for the mix's own rate instead behaves differently per platform: ALSA/PipeWire
/// resample silently, but CoreAudio retunes the device for every app on the system, or fails
/// outright when the device can't run at that rate (common with Bluetooth headphones).
/// Callers resample to the returned rate themselves.
fn open_default_output() -> Result<(cpal::Device, cpal::StreamConfig), MixError> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| MixError::DspInit("no default audio output device available".into()))?;
    let config = device
        .default_output_config()
        .map_err(|e| MixError::DspInit(format!("output config error: {e}")))?
        .into();
    Ok((device, config))
}

/// Pushes engine blocks into the device-rate playback ring, resampling when the rates differ.
struct RingFeeder {
    resampler: Option<StreamResampler>,
}

impl RingFeeder {
    fn new(mix_rate: u32, device_rate: u32, block_size: usize) -> Result<Self, MixError> {
        let resampler = if mix_rate == device_rate {
            None
        } else {
            Some(StreamResampler::new(mix_rate, device_rate, block_size)?)
        };
        Ok(Self { resampler })
    }

    fn push(
        &mut self,
        ring: &mut VecDeque<(f32, f32)>,
        left: &[f64],
        right: &[f64],
    ) -> Result<(), MixError> {
        let (left, right) = match &mut self.resampler {
            Some(rs) => rs.process(left, right)?,
            None => (left, right),
        };
        ring.extend(left.iter().zip(right).map(|(&l, &r)| (l as f32, r as f32)));
        Ok(())
    }
}

#[inline]
fn write_frame(data: &mut [f32], frame: usize, channels: usize, l: f32, r: f32) {
    if channels == 1 {
        data[frame] = 0.5 * (l + r);
    } else if channels >= 2 {
        data[frame * channels] = l;
        data[frame * channels + 1] = r;
        for c in 2..channels {
            data[frame * channels + c] = 0.0;
        }
    }
}

/// Streams `RenderedAudio` directly to the OS default audio output device via `cpal`.
pub fn play_audio_blocking(audio: &RenderedAudio) -> Result<(), MixError> {
    let (device, config) = open_default_output()?;
    let channels = config.channels as usize;
    let (left, right) =
        resample_stereo(audio.sample_rate, config.sample_rate, &audio.left, &audio.right)?;
    let total_frames = left.len();
    let cursor = Arc::new(AtomicUsize::new(0));
    let cursor_cb = Arc::clone(&cursor);

    let left = Arc::new(left);
    let right = Arc::new(right);

    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _| {
                let pos = cursor_cb.load(Ordering::Relaxed);
                let frames_needed = data.len() / channels.max(1);
                for f in 0..frames_needed {
                    let idx = pos + f;
                    let (l, r) = if idx < total_frames {
                        (left[idx] as f32, right[idx] as f32)
                    } else {
                        (0.0, 0.0)
                    };
                    write_frame(data, f, channels, l, r);
                }
                cursor_cb.store((pos + frames_needed).min(total_frames), Ordering::Relaxed);
            },
            |err| eprintln!("cpal stream error: {err}"),
            None,
        )
        .map_err(|e| MixError::DspInit(format!("build_output_stream failed: {e}")))?;

    stream
        .play()
        .map_err(|e| MixError::DspProcess(format!("stream play failed: {e}")))?;

    while cursor.load(Ordering::Relaxed) < total_frames {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100));
    Ok(())
}
