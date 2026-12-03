use std::time::{SystemTime, UNIX_EPOCH};

use mix_analysis::{
    AnalysisCache, StreamingFlacReader, decode_flac_stereo, encode_flac_24bit, read_flac_info,
};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("djmix_test_{name}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn flac_round_trip_streaming_and_analysis() {
    let dir = temp_dir("m2");
    let flac_path = dir.join("kick_128bpm.flac");

    // Generate 12 seconds of a 128 BPM synthetic kick/click pulse at 48 kHz
    let sr = 48_000_u32;
    let duration_sec = 12;
    let total_frames = sr as usize * duration_sec;
    let samples_per_beat = (sr as f64 * 60.0 / 128.0).round() as usize;

    let mut left = vec![0.0_f64; total_frames];
    let mut right = vec![0.0_f64; total_frames];

    for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
        let pos_in_beat = i % samples_per_beat;
        let s = if pos_in_beat < 1200 {
            let env = (-(pos_in_beat as f64) / 300.0).exp();
            let tone = (2.0 * std::f64::consts::PI * 90.0 * pos_in_beat as f64 / sr as f64).sin();
            0.7 * env * tone
        } else {
            0.0
        };
        *l = s;
        *r = s;
    }

    encode_flac_24bit(&flac_path, sr, &left, &right).expect("encode 24-bit FLAC");

    let info = read_flac_info(&flac_path).expect("read info");
    assert_eq!(info.sample_rate, sr);
    assert_eq!(info.channels, 2);
    assert_eq!(info.bits_per_sample, 24);
    assert_eq!(info.total_samples, Some(total_frames as u64));

    // Full decode check
    let decoded = decode_flac_stereo(&flac_path).expect("decode FLAC");
    assert_eq!(decoded.left.len(), total_frames);
    let max_err = decoded
        .left
        .iter()
        .zip(left.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f64, f64::max);
    assert!(max_err < 1e-6, "24-bit quantization error too high: {max_err}");

    // Streaming reader check
    let mut stream = StreamingFlacReader::open(&flac_path).expect("open stream");
    stream.skip_frames(1000).expect("skip 1000 frames");
    let mut sl = vec![0.0; 512];
    let mut sr_buf = vec![0.0; 512];
    let got = stream.read_frames(&mut sl, &mut sr_buf).expect("read stream");
    assert_eq!(got, 512);
    for i in 0..512 {
        assert!((sl[i] - decoded.left[1000 + i]).abs() < 1e-9);
    }

    // Analysis + BLAKE3 cache check
    let cache = AnalysisCache::new(dir.join("cache")).expect("cache init");
    let analyzed = cache
        .load_or_analyze("kick".into(), &flac_path)
        .expect("analyze track");
    assert!(
        (analyzed.asset.beatgrid.bpm - 128.0).abs() < 2.0,
        "expected ~128 BPM, got {}",
        analyzed.asset.beatgrid.bpm
    );
    assert!(!analyzed.peaks.buckets.is_empty());

    // Second call should hit cache cleanly
    let cached = cache
        .load_or_analyze("kick2".into(), &flac_path)
        .expect("cache hit");
    assert_eq!(cached.asset.id, "kick2");
    assert_eq!(cached.asset.beatgrid.bpm, analyzed.asset.beatgrid.bpm);
    let orig_beats = analyzed.asset.beatgrid.custom_beats_sec.as_ref().unwrap();
    let cached_beats = cached.asset.beatgrid.custom_beats_sec.as_ref().unwrap();
    assert_eq!(cached_beats.len(), orig_beats.len());
    assert!(
        cached_beats
            .iter()
            .zip(orig_beats.iter())
            .all(|(a, b)| (a - b).abs() < 1e-12)
    );

    let cleared = cache.clear().expect("clear cache");
    assert_eq!(cleared, 1);
    assert_eq!(cache.clear().expect("clear empty cache"), 0);

    let _ = std::fs::remove_dir_all(&dir);
}
