use std::path::PathBuf;
use std::sync::Mutex;

use burn::backend::ndarray::NdArray;
use burn::backend::wgpu::{graphics::AutoGraphicsApi, init_setup, RuntimeOptions, Wgpu};
use cubecl::config::{autotune::AutotuneConfig, cache::CacheConfig, GlobalConfig};
use demucs_core::listener::{ForwardEvent, ForwardListener};
use demucs_core::model::metadata::StemId;
use demucs_core::{Demucs, ModelOptions};

use crate::model::ensure_htdemucs_weights;
use crate::{Result, StemKind, StemSplitProgress, StemsError};

/// Hardware / CPU execution backend used for HTDemucs inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExecutionProviderKind {
    Vulkan,
    Metal,
    DirectX12,
    WebGpu,
    CpuSimd,
}

impl ExecutionProviderKind {
    pub fn default_gpu_for_target() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Metal
        }
        #[cfg(target_os = "windows")]
        {
            Self::DirectX12
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            Self::Vulkan
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Vulkan => "Vulkan GPU",
            Self::Metal => "Metal GPU",
            Self::DirectX12 => "DX12 GPU",
            Self::WebGpu => "WebGPU",
            Self::CpuSimd => "CPU SIMD",
        }
    }
}

enum LoadedBackend {
    Gpu {
        provider: ExecutionProviderKind,
        model: Demucs<Wgpu>,
    },
    Cpu(Demucs<NdArray<f32>>),
}

struct ProgressBridge<'a, F: FnMut(StemSplitProgress)> {
    provider: ExecutionProviderKind,
    on_progress: &'a mut F,
}

impl<'a, F: FnMut(StemSplitProgress)> ForwardListener for ProgressBridge<'a, F> {
    fn on_event(&mut self, event: ForwardEvent) {
        if let ForwardEvent::ChunkDone { index, total } = event {
            (self.on_progress)(StemSplitProgress::Separating {
                completed_chunks: (index + 1).min(total),
                total_chunks: total.max(1),
                provider: self.provider,
            });
        }
    }
}

/// Reusable hardware-accelerated HTDemucs engine (Vulkan/Metal/DX12 GPU with SIMD CPU fallback).
pub struct StemEngine {
    cache_root: PathBuf,
    loaded: Mutex<Option<LoadedBackend>>,
}

impl StemEngine {
    pub fn new(cache_root: impl Into<PathBuf>) -> Self {
        Self {
            cache_root: cache_root.into(),
            loaded: Mutex::new(None),
        }
    }

    pub fn active_provider(&self) -> Option<ExecutionProviderKind> {
        self.loaded.lock().ok().and_then(|g| {
            g.as_ref().map(|b| match b {
                LoadedBackend::Gpu { provider, .. } => *provider,
                LoadedBackend::Cpu(_) => ExecutionProviderKind::CpuSimd,
            })
        })
    }

    fn ensure_loaded<F>(&self, on_progress: &mut F) -> Result<()>
    where
        F: FnMut(StemSplitProgress),
    {
        {
            let guard = self
                .loaded
                .lock()
                .map_err(|_| StemsError::Runtime("stem engine lock poisoned".into()))?;
            if guard.is_some() {
                return Ok(());
            }
        }

        let weights_path = ensure_htdemucs_weights(&self.cache_root, |p| on_progress(p))?;
        let bytes = std::fs::read(&weights_path)?;

        let backend = if std::env::var_os("DJMS_STEMS_FORCE_CPU").is_none() {
            let gpu_kind = ExecutionProviderKind::default_gpu_for_target();
            on_progress(StemSplitProgress::LoadingModel { provider: gpu_kind });
            match Self::init_gpu_backend(&bytes, gpu_kind, on_progress) {
                Ok(b) => b,
                Err(_) => {
                    on_progress(StemSplitProgress::LoadingModel {
                        provider: ExecutionProviderKind::CpuSimd,
                    });
                    Self::init_cpu_backend(&bytes)?
                }
            }
        } else {
            on_progress(StemSplitProgress::LoadingModel {
                provider: ExecutionProviderKind::CpuSimd,
            });
            Self::init_cpu_backend(&bytes)?
        };

        let mut guard = self
            .loaded
            .lock()
            .map_err(|_| StemsError::Runtime("stem engine lock poisoned".into()))?;
        *guard = Some(backend);
        Ok(())
    }

    fn init_gpu_backend<F>(
        bytes: &[u8],
        provider: ExecutionProviderKind,
        on_progress: &mut F,
    ) -> Result<LoadedBackend>
    where
        F: FnMut(StemSplitProgress),
    {
        let init_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<LoadedBackend> {
            let _ = GlobalConfig::set(GlobalConfig {
                autotune: AutotuneConfig {
                    cache: CacheConfig::Global,
                    ..Default::default()
                },
                ..Default::default()
            });
            let device = Default::default();
            init_setup::<AutoGraphicsApi>(
                &device,
                RuntimeOptions {
                    tasks_max: 128,
                    ..Default::default()
                },
            );
            let model = Demucs::<Wgpu>::from_bytes(ModelOptions::FourStem, bytes, device)
                .map_err(|e| StemsError::Demucs(e.to_string()))?;

            let autotune_dir = CacheConfig::Global.root().join("autotune");
            let has_autotune_cache = autotune_dir.is_dir()
                && std::fs::read_dir(&autotune_dir).is_ok_and(|mut d| d.next().is_some());
            if !has_autotune_cache {
                on_progress(StemSplitProgress::WarmingShaders { provider });
                pollster::block_on(model.warmup());
            }
            Ok(LoadedBackend::Gpu { provider, model })
        }));
        match init_result {
            Ok(res) => res,
            Err(_) => Err(StemsError::Runtime("GPU initialization panicked".into())),
        }
    }

    fn init_cpu_backend(bytes: &[u8]) -> Result<LoadedBackend> {
        let device = Default::default();
        let model = Demucs::<NdArray<f32>>::from_bytes(ModelOptions::FourStem, bytes, device)
            .map_err(|e| StemsError::Demucs(e.to_string()))?;
        Ok(LoadedBackend::Cpu(model))
    }

    /// Separates stereo audio at `sample_rate` into `[Vocals, Drums, Bass, Other]`,
    /// preserving the exact input sample rate and frame count.
    pub fn separate_stereo<F>(
        &self,
        left: &[f32],
        right: &[f32],
        sample_rate: u32,
        mut on_progress: F,
    ) -> Result<(ExecutionProviderKind, [[Vec<f32>; 2]; 4])>
    where
        F: FnMut(StemSplitProgress),
    {
        if left.len() != right.len() || left.is_empty() {
            return Err(StemsError::InvalidAudio(
                "input audio is empty or L/R channel lengths differ".into(),
            ));
        }

        self.ensure_loaded(&mut on_progress)?;

        let expected_len = left.len();
        let mut guard = self
            .loaded
            .lock()
            .map_err(|_| StemsError::Runtime("stem engine lock poisoned".into()))?;
        let backend = guard
            .as_mut()
            .ok_or_else(|| StemsError::Runtime("stem backend not initialized".into()))?;

        let (provider, raw_stems) = match backend {
            LoadedBackend::Gpu { provider, model } => {
                let p = *provider;
                let mut bridge = ProgressBridge {
                    provider: p,
                    on_progress: &mut on_progress,
                };
                match pollster::block_on(model.separate_with_listener(
                    left,
                    right,
                    sample_rate,
                    &mut bridge,
                )) {
                    Ok(stems) if stems_are_finite(&stems) => (p, stems),
                    Ok(_) | Err(_) => {
                        // Fall back cleanly to CPU SIMD if GPU produced non-finite values or failed.
                        let weights_path =
                            ensure_htdemucs_weights(&self.cache_root, |ev| on_progress(ev))?;
                        let bytes = std::fs::read(&weights_path)?;
                        let cpu = Self::init_cpu_backend(&bytes)?;
                        *backend = cpu;
                        let LoadedBackend::Cpu(cpu_model) = backend else {
                            unreachable!();
                        };
                        let mut cpu_bridge = ProgressBridge {
                            provider: ExecutionProviderKind::CpuSimd,
                            on_progress: &mut on_progress,
                        };
                        let stems = pollster::block_on(cpu_model.separate_with_listener(
                            left,
                            right,
                            sample_rate,
                            &mut cpu_bridge,
                        ))
                        .map_err(|e| StemsError::Demucs(e.to_string()))?;
                        (ExecutionProviderKind::CpuSimd, stems)
                    }
                }
            }
            LoadedBackend::Cpu(model) => {
                let mut bridge = ProgressBridge {
                    provider: ExecutionProviderKind::CpuSimd,
                    on_progress: &mut on_progress,
                };
                let stems = pollster::block_on(model.separate_with_listener(
                    left,
                    right,
                    sample_rate,
                    &mut bridge,
                ))
                .map_err(|e| StemsError::Demucs(e.to_string()))?;
                (ExecutionProviderKind::CpuSimd, stems)
            }
        };

        let mut out: [Option<[Vec<f32>; 2]>; 4] = [None, None, None, None];
        for mut stem in raw_stems {
            let slot = match stem.id {
                StemId::Vocals => Some(0),
                StemId::Drums => Some(1),
                StemId::Bass => Some(2),
                StemId::Other => Some(3),
                _ => None,
            };
            if let Some(idx) = slot {
                stem.left.resize(expected_len, 0.0);
                stem.right.resize(expected_len, 0.0);
                out[idx] = Some([stem.left, stem.right]);
            }
        }

        let [vocals, drums, bass, other] = out;
        let result = [
            vocals.ok_or_else(|| StemsError::Runtime("missing vocals stem".into()))?,
            drums.ok_or_else(|| StemsError::Runtime("missing drums stem".into()))?,
            bass.ok_or_else(|| StemsError::Runtime("missing bass stem".into()))?,
            other.ok_or_else(|| StemsError::Runtime("missing other stem".into()))?,
        ];

        for (idx, pair) in result.iter().enumerate() {
            if !pair[0].iter().all(|v| v.is_finite()) || !pair[1].iter().all(|v| v.is_finite()) {
                return Err(StemsError::Runtime(format!(
                    "non-finite output in {} stem",
                    StemKind::ALL[idx].as_str()
                )));
            }
        }

        Ok((provider, result))
    }
}

fn stems_are_finite(stems: &[demucs_core::Stem]) -> bool {
    !stems.is_empty()
        && stems
            .iter()
            .all(|s| s.left.iter().all(|v| v.is_finite()) && s.right.iter().all(|v| v.is_finite()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "downloads 84MB weights and tests hardware Vulkan/Metal separation"]
    fn benchmark_htdemucs_wgpu_separation() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let cache_root = PathBuf::from(home).join(".cache").join("djmixscripter");
        let engine = StemEngine::new(&cache_root);

        let sr = 48_000u32;
        let n = 48_000usize * 15;
        let left: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 80.0 * t).sin()
            })
            .collect();
        let right = left.clone();

        let t0 = Instant::now();
        let (provider, stems) = engine
            .separate_stereo(&left, &right, sr, |p| eprintln!("progress: {p:?}"))
            .expect("stem separation succeeded");
        let elapsed = t0.elapsed();
        eprintln!(
            "Separated 15s @ 48kHz audio on {:?} in {:.2}s ({:.1}x real-time)",
            provider,
            elapsed.as_secs_f64(),
            15.0 / elapsed.as_secs_f64()
        );
        for (idx, stem) in stems.iter().enumerate() {
            assert_eq!(stem[0].len(), n, "stem {idx} len");
            assert_eq!(stem[1].len(), n, "stem {idx} len");
        }
    }
}
