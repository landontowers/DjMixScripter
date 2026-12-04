use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::error::Verify;
use mix_types::MixError;

/// Metadata extracted from a FLAC stream header without full decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacInfo {
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub total_samples: Option<u64>,
}

/// Decoded stereo `f64` audio in `[-1.0, 1.0]`.
#[derive(Debug, Clone)]
pub struct DecodedFlac {
    pub info: FlacInfo,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

/// Header and Vorbis comment metadata extracted without decoding audio samples.
#[derive(Debug, Clone, PartialEq)]
pub struct FlacMetadata {
    pub info: FlacInfo,
    pub duration_sec: Option<f64>,
    pub title: Option<String>,
    pub artist: Option<String>,
}

pub fn read_flac_info(path: &Path) -> Result<FlacInfo, MixError> {
    let reader = claxon::FlacReader::open(path)
        .map_err(|e| MixError::DspInit(format!("failed to open FLAC {}: {e}", path.display())))?;
    let si = reader.streaminfo();
    Ok(FlacInfo {
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        total_samples: si.samples,
    })
}

/// Reads stream duration and optional `TITLE`/`ARTIST` tags from a FLAC header without decoding.
pub fn read_flac_metadata(path: &Path) -> Result<FlacMetadata, MixError> {
    let reader = claxon::FlacReader::open(path)
        .map_err(|e| MixError::DspInit(format!("failed to open FLAC {}: {e}", path.display())))?;
    let si = reader.streaminfo();
    let info = FlacInfo {
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        total_samples: si.samples,
    };
    let duration_sec = si
        .samples
        .filter(|_| si.sample_rate > 0)
        .map(|s| s as f64 / si.sample_rate as f64);
    let mut title = None;
    let mut artist = None;
    for (k, v) in reader.tags() {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("TITLE") && title.is_none() {
            title = Some(trimmed.to_string());
        } else if k.eq_ignore_ascii_case("ARTIST") && artist.is_none() {
            artist = Some(trimmed.to_string());
        }
    }
    Ok(FlacMetadata {
        info,
        duration_sec,
        title,
        artist,
    })
}

pub fn decode_flac_stereo(path: &Path) -> Result<DecodedFlac, MixError> {
    let mut reader = claxon::FlacReader::open(path)
        .map_err(|e| MixError::DspInit(format!("failed to open FLAC {}: {e}", path.display())))?;
    let si = reader.streaminfo();
    let info = FlacInfo {
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        total_samples: si.samples,
    };

    let scale = 1.0 / (1_u64 << (si.bits_per_sample.saturating_sub(1))) as f64;
    let channels = si.channels as usize;
    let est_frames = si.samples.unwrap_or(0) as usize;
    let mut left = Vec::with_capacity(est_frames);
    let mut right = Vec::with_capacity(est_frames);

    if channels == 1 {
        for sample in reader.samples() {
            let s = sample.map_err(|e| MixError::DspProcess(format!("FLAC decode error: {e}")))?;
            let v = s as f64 * scale;
            left.push(v);
            right.push(v);
        }
    } else if channels >= 2 {
        let mut samples_iter = reader.samples();
        loop {
            let Some(first) = samples_iter.next() else {
                break;
            };
            let l = first.map_err(|e| MixError::DspProcess(format!("FLAC decode error: {e}")))?;
            let r = samples_iter
                .next()
                .ok_or_else(|| MixError::DspProcess("truncated stereo frame in FLAC".into()))?
                .map_err(|e| MixError::DspProcess(format!("FLAC decode error: {e}")))?;

            // Skip extra channels if surround
            for _ in 2..channels {
                let _ = samples_iter
                    .next()
                    .transpose()
                    .map_err(|e| MixError::DspProcess(format!("FLAC decode error: {e}")))?;
            }

            left.push(l as f64 * scale);
            right.push(r as f64 * scale);
        }
    } else {
        return Err(MixError::DspInit("FLAC has 0 channels".into()));
    }

    Ok(DecodedFlac { info, left, right })
}

/// Encodes stereo `f64` samples (`[-1.0, 1.0]`) to a 24-bit lossless FLAC file.
pub fn encode_flac_24bit(
    path: &Path,
    sample_rate: u32,
    left: &[f64],
    right: &[f64],
) -> Result<(), MixError> {
    if left.len() != right.len() {
        return Err(MixError::DspProcess(
            "left and right channel lengths must match for FLAC encode".into(),
        ));
    }

    const BITS: usize = 24;
    let max_val = ((1_i64 << (BITS - 1)) - 1) as f64;
    let min_val = -(1_i64 << (BITS - 1)) as f64;

    let mut interleaved = Vec::with_capacity(left.len() * 2);
    for (&l, &r) in left.iter().zip(right.iter()) {
        let ql = (l * max_val).round().clamp(min_val, max_val) as i32;
        let qr = (r * max_val).round().clamp(min_val, max_val) as i32;
        interleaved.push(ql);
        interleaved.push(qr);
    }

    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| MixError::DspInit(format!("flacenc config error: {e:?}")))?;

    let source =
        flacenc::source::MemSource::from_samples(&interleaved, 2, BITS, sample_rate as usize);
    let flac_stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| MixError::DspProcess(format!("flacenc encode error: {e:?}")))?;

    let mut sink = ByteSink::new();
    flac_stream
        .write(&mut sink)
        .map_err(|e| MixError::DspProcess(format!("flacenc write error: {e:?}")))?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, sink.as_slice())?;
    Ok(())
}

/// Incremental frame-by-frame FLAC reader for bounded-memory streaming.
pub struct StreamingFlacReader {
    reader: claxon::FlacReader<BufReader<File>>,
    info: FlacInfo,
    scale: f64,
    pending_l: Vec<f64>,
    pending_r: Vec<f64>,
    pending_pos: usize,
    decoded_frames: u64,
    eof: bool,
}

impl StreamingFlacReader {
    pub fn open(path: &Path) -> Result<Self, MixError> {
        let file = BufReader::new(File::open(path)?);
        let reader = claxon::FlacReader::new(file)
            .map_err(|e| MixError::DspInit(format!("failed to open FLAC {}: {e}", path.display())))?;
        let si = reader.streaminfo();
        let info = FlacInfo {
            sample_rate: si.sample_rate,
            channels: si.channels,
            bits_per_sample: si.bits_per_sample,
            total_samples: si.samples,
        };
        let scale = 1.0 / (1_u64 << (si.bits_per_sample.saturating_sub(1))) as f64;
        Ok(Self {
            reader,
            info,
            scale,
            pending_l: Vec::new(),
            pending_r: Vec::new(),
            pending_pos: 0,
            decoded_frames: 0,
            eof: false,
        })
    }

    pub fn info(&self) -> FlacInfo {
        self.info
    }

    /// Reads up to `frames` stereo samples into `out_l` / `out_r`, returning frames read.
    pub fn read_frames(&mut self, out_l: &mut [f64], out_r: &mut [f64]) -> Result<usize, MixError> {
        let want = out_l.len().min(out_r.len());
        let mut written = 0;

        while written < want {
            if self.pending_pos < self.pending_l.len() {
                let avail = self.pending_l.len() - self.pending_pos;
                let take = avail.min(want - written);
                out_l[written..written + take]
                    .copy_from_slice(&self.pending_l[self.pending_pos..self.pending_pos + take]);
                out_r[written..written + take]
                    .copy_from_slice(&self.pending_r[self.pending_pos..self.pending_pos + take]);
                self.pending_pos += take;
                written += take;
                continue;
            }

            if self.eof {
                break;
            }

            self.decode_next_block()?;
        }

        if written < want {
            out_l[written..want].fill(0.0);
            out_r[written..want].fill(0.0);
        }
        Ok(written)
    }

    /// Skips `frames` from the current position without allocating output buffers.
    pub fn skip_frames(&mut self, mut frames: u64) -> Result<(), MixError> {
        let mut scratch_l = vec![0.0; 2048];
        let mut scratch_r = vec![0.0; 2048];
        while frames > 0 && !self.eof {
            let chunk = (frames as usize).min(2048);
            let read = self.read_frames(&mut scratch_l[..chunk], &mut scratch_r[..chunk])?;
            if read == 0 {
                break;
            }
            frames -= read as u64;
        }
        Ok(())
    }

    fn decode_next_block(&mut self) -> Result<(), MixError> {
        self.pending_l.clear();
        self.pending_r.clear();
        self.pending_pos = 0;

        let mut raw_buf = Vec::new();
        match self
            .reader
            .blocks()
            .read_next_or_eof(raw_buf)
            .map_err(|e| MixError::DspProcess(format!("FLAC block decode error: {e}")))?
        {
            Some(block) => {
                let frames = block.duration() as usize;
                self.pending_l.reserve(frames);
                self.pending_r.reserve(frames);
                let ch = self.info.channels;
                if ch == 1 {
                    for i in 0..frames {
                        let v = block.sample(0, i as u32) as f64 * self.scale;
                        self.pending_l.push(v);
                        self.pending_r.push(v);
                    }
                } else {
                    for i in 0..frames {
                        let l = block.sample(0, i as u32) as f64 * self.scale;
                        let r = block.sample(1, i as u32) as f64 * self.scale;
                        self.pending_l.push(l);
                        self.pending_r.push(r);
                    }
                }
                self.decoded_frames += frames as u64;
                raw_buf = block.into_buffer();
                let _ = raw_buf;
            }
            None => {
                self.eof = true;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flac_io_reports_errors_cleanly() {
        assert!(read_flac_info(Path::new("/nonexistent/file.flac")).is_err());
        assert!(decode_flac_stereo(Path::new("/nonexistent/file.flac")).is_err());
        assert!(
            encode_flac_24bit(Path::new("/tmp/unused.flac"), 48_000, &[0.0; 4], &[0.0; 2])
                .is_err()
        );
    }

    #[test]
    fn streaming_flac_reader_skips_and_reads_exact_frames() {
        let dir = std::env::temp_dir().join(format!("djms_flac_stream_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tone.flac");

        let sr = 48_000;
        let n = 4096;
        let l: Vec<f64> = (0..n).map(|i| 0.5 * (i as f64 / n as f64)).collect();
        let r: Vec<f64> = (0..n).map(|i| -0.5 * (i as f64 / n as f64)).collect();
        encode_flac_24bit(&path, sr, &l, &r).expect("encode temp flac");

        let mut reader = StreamingFlacReader::open(&path).expect("open stream");
        assert_eq!(reader.info().sample_rate, sr);
        assert_eq!(reader.info().total_samples, Some(n as u64));

        reader.skip_frames(1000).expect("skip");
        let mut out_l = vec![0.0; 500];
        let mut out_r = vec![0.0; 500];
        let got = reader.read_frames(&mut out_l, &mut out_r).expect("read");
        assert_eq!(got, 500);
        for i in 0..500 {
            assert!((out_l[i] - l[1000 + i]).abs() < 1e-5, "left mismatch at {i}");
            assert!((out_r[i] - r[1000 + i]).abs() < 1e-5, "right mismatch at {i}");
        }

        // Read to EOF and verify zero-padding of trailing remainder
        reader.skip_frames((n - 1500 - 10) as u64).expect("skip near eof");
        let mut tail_l = vec![99.0; 32];
        let mut tail_r = vec![99.0; 32];
        let got_tail = reader.read_frames(&mut tail_l, &mut tail_r).expect("read eof");
        assert_eq!(got_tail, 10);
        assert!(tail_l[10..].iter().all(|&x| x == 0.0));
        assert!(tail_r[10..].iter().all(|&x| x == 0.0));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
