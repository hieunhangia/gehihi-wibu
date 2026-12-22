/// User preference for GPU adapter selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuPreferenceMode {
    /// Automatically prefer a working discrete GPU, falling back to integrated GPU.
    #[default]
    Auto,
    /// Prefer a discrete/high-performance GPU.
    Discrete,
    /// Prefer an integrated/low-power GPU.
    Integrated,
}

impl GpuPreferenceMode {
    /// Parse `GEHIHI_GPU_MODE` using a custom environment lookup function.
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let Some(raw) = lookup("GEHIHI_GPU_MODE") else {
            return Self::Auto;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::Auto;
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "discrete" | "high" | "dedicated" => Self::Discrete,
            "integrated" | "low" | "igpu" => Self::Integrated,
            "auto" => Self::Auto,
            _ => {
                tracing::warn!(
                    value = trimmed,
                    "Unrecognized GEHIHI_GPU_MODE value; defaulting to auto"
                );
                Self::Auto
            }
        }
    }

    /// Parse `GEHIHI_GPU_MODE` from process environment variables.
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

/// Graphics backend kind mapped from `wgpu::Backend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuBackendKind {
    Dx12,
    Vulkan,
    Metal,
    Gl,
    BrowserWebGpu,
    Noop,
}

impl From<wgpu::Backend> for GpuBackendKind {
    fn from(backend: wgpu::Backend) -> Self {
        match backend {
            wgpu::Backend::Dx12 => Self::Dx12,
            wgpu::Backend::Vulkan => Self::Vulkan,
            wgpu::Backend::Metal => Self::Metal,
            wgpu::Backend::Gl => Self::Gl,
            wgpu::Backend::BrowserWebGpu => Self::BrowserWebGpu,
            wgpu::Backend::Noop => Self::Noop,
        }
    }
}

/// GPU device type mapped from `wgpu::DeviceType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuDeviceKind {
    DiscreteGpu,
    IntegratedGpu,
    VirtualGpu,
    Other,
    Cpu,
}

impl From<wgpu::DeviceType> for GpuDeviceKind {
    fn from(device_type: wgpu::DeviceType) -> Self {
        match device_type {
            wgpu::DeviceType::DiscreteGpu => Self::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu => Self::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu => Self::VirtualGpu,
            wgpu::DeviceType::Other => Self::Other,
            wgpu::DeviceType::Cpu => Self::Cpu,
        }
    }
}

/// Metadata describing a discovered `wgpu` adapter candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuAdapterCandidate {
    pub name: String,
    pub backend: GpuBackendKind,
    pub device_type: GpuDeviceKind,
    pub driver: String,
}

impl From<wgpu::AdapterInfo> for GpuAdapterCandidate {
    fn from(info: wgpu::AdapterInfo) -> Self {
        Self {
            name: info.name,
            backend: info.backend.into(),
            device_type: info.device_type.into(),
            driver: info.driver,
        }
    }
}

impl GpuAdapterCandidate {
    /// Return `true` if this adapter is a software rasterizer.
    pub fn is_software_renderer(&self) -> bool {
        if self.device_type == GpuDeviceKind::Cpu {
            return true;
        }
        let name_lower = self.name.to_ascii_lowercase();
        let driver_lower = self.driver.to_ascii_lowercase();
        const SOFTWARE_MARKERS: [&str; 6] = [
            "llvmpipe",
            "lavapipe",
            "swiftshader",
            "microsoft basic render driver",
            "basic render driver",
            "software rasterizer",
        ];
        SOFTWARE_MARKERS
            .iter()
            .any(|marker| name_lower.contains(marker) || driver_lower.contains(marker))
    }
}

fn device_tier_score(device_type: GpuDeviceKind, mode: GpuPreferenceMode) -> u8 {
    match mode {
        GpuPreferenceMode::Auto | GpuPreferenceMode::Discrete => match device_type {
            GpuDeviceKind::DiscreteGpu => 4,
            GpuDeviceKind::IntegratedGpu => 3,
            GpuDeviceKind::VirtualGpu => 2,
            GpuDeviceKind::Other => 1,
            GpuDeviceKind::Cpu => 0,
        },
        GpuPreferenceMode::Integrated => match device_type {
            GpuDeviceKind::IntegratedGpu => 4,
            GpuDeviceKind::DiscreteGpu => 3,
            GpuDeviceKind::VirtualGpu => 2,
            GpuDeviceKind::Other => 1,
            GpuDeviceKind::Cpu => 0,
        },
    }
}

fn backend_score(backend: GpuBackendKind, target_os: &str) -> u8 {
    match target_os {
        // Windows uses DX12 DirectComposition (`DxgiFromVisual` + `PreMultiplied`) for
        // reliable per-pixel window transparency across NVIDIA/AMD/Intel GPUs.
        "windows" => match backend {
            GpuBackendKind::Dx12 => 4,
            GpuBackendKind::Vulkan => 3,
            GpuBackendKind::Gl => 1,
            _ => 0,
        },
        "linux" => match backend {
            GpuBackendKind::Vulkan => 4,
            GpuBackendKind::Gl => 1,
            _ => 0,
        },
        _ => match backend {
            GpuBackendKind::Vulkan | GpuBackendKind::Dx12 | GpuBackendKind::Metal => 3,
            GpuBackendKind::Gl => 1,
            _ => 0,
        },
    }
}

/// Rank candidate adapter indices from best to worst for the given mode and OS.
pub fn rank_candidates_indices(
    candidates: &[GpuAdapterCandidate],
    mode: GpuPreferenceMode,
    target_os: &str,
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..candidates.len()).collect();
    indices.sort_by(|&a, &b| {
        let ca = &candidates[a];
        let cb = &candidates[b];
        let score_a = (
            !ca.is_software_renderer(),
            device_tier_score(ca.device_type, mode),
            backend_score(ca.backend, target_os),
            !ca.driver.trim().is_empty(),
            std::cmp::Reverse(a),
        );
        let score_b = (
            !cb.is_software_renderer(),
            device_tier_score(cb.device_type, mode),
            backend_score(cb.backend, target_os),
            !cb.driver.trim().is_empty(),
            std::cmp::Reverse(b),
        );
        score_b.cmp(&score_a)
    });
    indices
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn make_candidate(
        name: &str,
        backend: GpuBackendKind,
        device_type: GpuDeviceKind,
        driver: &str,
    ) -> GpuAdapterCandidate {
        GpuAdapterCandidate {
            name: name.to_string(),
            backend,
            device_type,
            driver: driver.to_string(),
        }
    }

    #[test]
    fn gpu_preference_mode_from_lookup_parses_variants() {
        assert_eq!(
            GpuPreferenceMode::from_lookup(|_| None),
            GpuPreferenceMode::Auto
        );
        assert_eq!(
            GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", "")])),
            GpuPreferenceMode::Auto
        );
        assert_eq!(
            GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", "   ")])),
            GpuPreferenceMode::Auto
        );
        assert_eq!(
            GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", "AUTO")])),
            GpuPreferenceMode::Auto
        );
        assert_eq!(
            GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", "unknown-value")])),
            GpuPreferenceMode::Auto
        );

        for val in ["discrete", " Discrete ", "HIGH", "dedicated"] {
            assert_eq!(
                GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", val)])),
                GpuPreferenceMode::Discrete
            );
        }

        for val in ["integrated", " Integrated ", "LOW", "igpu"] {
            assert_eq!(
                GpuPreferenceMode::from_lookup(map_lookup(&[("GEHIHI_GPU_MODE", val)])),
                GpuPreferenceMode::Integrated
            );
        }
    }

    #[test]
    fn rank_prefers_discrete_over_integrated_and_software_in_auto_and_discrete() {
        let candidates = vec![
            make_candidate(
                "llvmpipe",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::Cpu,
                "LLVM",
            ),
            make_candidate(
                "Intel UHD Graphics",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::IntegratedGpu,
                "Intel",
            ),
            make_candidate(
                "NVIDIA GeForce RTX 4060",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
        ];

        for mode in [GpuPreferenceMode::Auto, GpuPreferenceMode::Discrete] {
            let ranked = rank_candidates_indices(&candidates, mode, "linux");
            assert_eq!(ranked, vec![2, 1, 0]);
        }
    }

    #[test]
    fn rank_prefers_native_backends_per_os() {
        let win_candidates = vec![
            make_candidate(
                "RTX 4060",
                GpuBackendKind::Gl,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
            make_candidate(
                "RTX 4060",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
            make_candidate(
                "RTX 4060",
                GpuBackendKind::Dx12,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
        ];
        assert_eq!(
            rank_candidates_indices(&win_candidates, GpuPreferenceMode::Auto, "windows"),
            vec![2, 1, 0]
        );

        let linux_candidates = vec![
            make_candidate(
                "RTX 4060",
                GpuBackendKind::Gl,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
            make_candidate(
                "RTX 4060",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
        ];
        assert_eq!(
            rank_candidates_indices(&linux_candidates, GpuPreferenceMode::Auto, "linux"),
            vec![1, 0]
        );
    }

    #[test]
    fn rank_treats_misreported_software_renderers_below_hardware() {
        let candidates = vec![
            make_candidate(
                "llvmpipe (LLVM 17.0.6, 256 bits)",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::Other,
                "llvmpipe",
            ),
            make_candidate(
                "Microsoft Basic Render Driver",
                GpuBackendKind::Dx12,
                GpuDeviceKind::Other,
                "",
            ),
            make_candidate(
                "AMD Radeon Graphics",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::IntegratedGpu,
                "radv",
            ),
        ];

        assert!(candidates[0].is_software_renderer());
        assert!(candidates[1].is_software_renderer());
        assert!(!candidates[2].is_software_renderer());

        let ranked = rank_candidates_indices(&candidates, GpuPreferenceMode::Auto, "windows");
        assert_eq!(ranked[0], 2);
    }

    #[test]
    fn rank_prefers_integrated_over_discrete_when_mode_is_integrated() {
        let candidates = vec![
            make_candidate(
                "NVIDIA GeForce RTX 4060",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::DiscreteGpu,
                "NVIDIA",
            ),
            make_candidate(
                "Intel Iris Xe",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::IntegratedGpu,
                "Intel",
            ),
        ];

        let ranked = rank_candidates_indices(&candidates, GpuPreferenceMode::Integrated, "linux");
        assert_eq!(ranked, vec![1, 0]);
    }
}
