use wgpu;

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

impl GpuBackendKind {
    /// Return the `WGPU_BACKEND` environment value for primary native backends.
    ///
    /// Returns `None` for OpenGL, WebGPU, and Noop so we never force `WGPU_BACKEND=gl`,
    /// which breaks transparent window backgrounds in `wgpu`.
    pub fn primary_env_name(self) -> Option<&'static str> {
        match self {
            Self::Dx12 => Some("dx12"),
            Self::Vulkan => Some("vulkan"),
            Self::Metal => Some("metal"),
            Self::Gl | Self::BrowserWebGpu | Self::Noop => None,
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
    pub driver_info: String,
    pub vendor: u32,
    pub device: u32,
}

impl From<wgpu::AdapterInfo> for GpuAdapterCandidate {
    fn from(info: wgpu::AdapterInfo) -> Self {
        Self {
            name: info.name,
            backend: info.backend.into(),
            device_type: info.device_type.into(),
            driver: info.driver,
            driver_info: info.driver_info,
            vendor: info.vendor,
            device: info.device,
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

    /// Return `true` if this adapter is a hardware discrete GPU.
    pub fn is_discrete_hardware(&self) -> bool {
        self.device_type == GpuDeviceKind::DiscreteGpu && !self.is_software_renderer()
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
        "macos" => match backend {
            GpuBackendKind::Metal => 4,
            GpuBackendKind::Vulkan => 2,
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

/// Planned `WGPU_*` environment variable overrides to apply before UI startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuEnvPlan {
    pub vars: Vec<(&'static str, String)>,
}

/// Build the `WGPU_*` environment plan for a target OS without overwriting user-provided variables.
pub fn build_env_plan_for_os<F>(
    selected: Option<&GpuAdapterCandidate>,
    mode: GpuPreferenceMode,
    _target_os: &str,
    lookup_env: F,
) -> GpuEnvPlan
where
    F: Fn(&str) -> Option<String>,
{
    let Some(adapter) = selected else {
        return GpuEnvPlan { vars: Vec::new() };
    };

    let is_unset =
        |key: &str| -> bool { lookup_env(key).map(|v| v.trim().is_empty()).unwrap_or(true) };

    let mut vars = Vec::new();
    let push_adapter_hints = |vars: &mut Vec<(&'static str, String)>, power_pref: &str| {
        if is_unset("WGPU_POWER_PREF") {
            vars.push(("WGPU_POWER_PREF", power_pref.to_string()));
        }
        if !adapter.name.trim().is_empty() && is_unset("WGPU_ADAPTER_NAME") {
            vars.push(("WGPU_ADAPTER_NAME", adapter.name.clone()));
        }
        if let Some(backend_str) = adapter.backend.primary_env_name()
            && is_unset("WGPU_BACKEND")
        {
            vars.push(("WGPU_BACKEND", backend_str.to_string()));
        }
    };

    if adapter.is_discrete_hardware() && mode != GpuPreferenceMode::Integrated {
        push_adapter_hints(&mut vars, "high");
    } else if mode == GpuPreferenceMode::Integrated && !adapter.is_software_renderer() {
        push_adapter_hints(&mut vars, "low");
    }

    GpuEnvPlan { vars }
}

/// Build the `WGPU_*` environment plan without overwriting user-provided variables.
pub fn build_env_plan<F>(
    selected: Option<&GpuAdapterCandidate>,
    mode: GpuPreferenceMode,
    lookup_env: F,
) -> GpuEnvPlan
where
    F: Fn(&str) -> Option<String>,
{
    build_env_plan_for_os(selected, mode, std::env::consts::OS, lookup_env)
}

/// Result of probing system GPU adapters and configuring `wgpu` environment hints.
#[derive(Debug, Clone)]
pub struct GpuProbeReport {
    pub mode: GpuPreferenceMode,
    pub candidates: Vec<GpuAdapterCandidate>,
    pub selected: Option<GpuAdapterCandidate>,
    pub used_discrete_gpu: bool,
    pub applied_env_vars: Vec<(&'static str, String)>,
}

/// Probe available `wgpu` adapters on a temporary single-threaded runtime, verify driver
/// usability, and apply `WGPU_*` environment hints before `wgpu` initializes.
pub fn configure_preferred_gpu_from_env() -> GpuProbeReport {
    let mode = GpuPreferenceMode::from_env();

    let rt = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to create single-threaded runtime for GPU probe");
            return GpuProbeReport {
                mode,
                candidates: Vec::new(),
                selected: None,
                used_discrete_gpu: false,
                applied_env_vars: Vec::new(),
            };
        }
    };

    let (candidates, selected) = rt.block_on(async {
        let backends = wgpu::Backends::PRIMARY | wgpu::Backends::GL;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let adapters = instance.enumerate_adapters(backends);
        let candidates: Vec<GpuAdapterCandidate> = adapters
            .iter()
            .map(|adapter| GpuAdapterCandidate::from(adapter.get_info()))
            .collect();

        let ranked = rank_candidates_indices(&candidates, mode, std::env::consts::OS);
        let mut selected: Option<GpuAdapterCandidate> = None;

        for idx in ranked {
            let candidate = &candidates[idx];
            match adapters[idx]
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
            {
                Ok((device, queue)) => {
                    drop(queue);
                    drop(device);
                    selected = Some(candidate.clone());
                    break;
                }
                Err(err) => {
                    tracing::warn!(
                        name = %candidate.name,
                        backend = ?candidate.backend,
                        device_type = ?candidate.device_type,
                        driver = %candidate.driver,
                        error = %err,
                        "GPU adapter failed request_device verification; trying next candidate"
                    );
                }
            }
        }

        (candidates, selected)
    });

    // Drop the temporary runtime completely before mutating process environment variables.
    drop(rt);

    if candidates.is_empty() {
        tracing::warn!("No wgpu adapters discovered during startup probe");
    } else {
        for (idx, candidate) in candidates.iter().enumerate() {
            tracing::info!(
                index = idx,
                name = %candidate.name,
                device_type = ?candidate.device_type,
                backend = ?candidate.backend,
                driver = %candidate.driver,
                "Discovered GPU adapter"
            );
        }
    }

    let used_discrete_gpu = selected
        .as_ref()
        .is_some_and(GpuAdapterCandidate::is_discrete_hardware);

    if let Some(ref adapter) = selected {
        if used_discrete_gpu {
            tracing::info!(
                name = %adapter.name,
                backend = ?adapter.backend,
                driver = %adapter.driver,
                "Discrete GPU driver verified and selected"
            );
        } else if mode == GpuPreferenceMode::Discrete {
            tracing::warn!(
                name = %adapter.name,
                device_type = ?adapter.device_type,
                backend = ?adapter.backend,
                "GEHIHI_GPU_MODE=discrete requested, but no usable discrete GPU was found; falling back"
            );
        } else {
            tracing::info!(
                name = %adapter.name,
                device_type = ?adapter.device_type,
                backend = ?adapter.backend,
                ?mode,
                "Verified fallback GPU adapter"
            );
        }
    } else if mode == GpuPreferenceMode::Discrete {
        tracing::warn!(
            "GEHIHI_GPU_MODE=discrete requested, but no GPU adapter passed verification; leaving wgpu defaults"
        );
    } else {
        tracing::warn!("No GPU adapter passed verification; leaving wgpu defaults");
    }

    let env_plan = build_env_plan_for_os(
        selected.as_ref(),
        mode,
        std::env::consts::OS,
        |k| std::env::var(k).ok(),
    );
    for (key, value) in &env_plan.vars {
        // SAFETY: Called once on the main thread during startup after the temporary probe runtime
        // is dropped and before any background threads or UI runtimes are spawned.
        unsafe {
            std::env::set_var(key, value);
        }
        tracing::info!(key = *key, value = %value, "Configured wgpu environment hint");
    }

    GpuProbeReport {
        mode,
        candidates,
        selected,
        used_discrete_gpu,
        applied_env_vars: env_plan.vars,
    }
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
            driver_info: String::new(),
            vendor: 0,
            device: 0,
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

        let mac_candidates = vec![
            make_candidate(
                "Apple M3",
                GpuBackendKind::Vulkan,
                GpuDeviceKind::DiscreteGpu,
                "MoltenVK",
            ),
            make_candidate(
                "Apple M3",
                GpuBackendKind::Metal,
                GpuDeviceKind::DiscreteGpu,
                "Apple",
            ),
        ];
        assert_eq!(
            rank_candidates_indices(&mac_candidates, GpuPreferenceMode::Auto, "macos"),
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

    #[test]
    fn build_env_plan_sets_vars_for_discrete_hardware() {
        let discrete = make_candidate(
            "NVIDIA GeForce RTX 4060",
            GpuBackendKind::Vulkan,
            GpuDeviceKind::DiscreteGpu,
            "NVIDIA",
        );

        let plan = build_env_plan(Some(&discrete), GpuPreferenceMode::Auto, |_| None);
        assert_eq!(
            plan.vars,
            vec![
                ("WGPU_POWER_PREF", "high".to_string()),
                ("WGPU_ADAPTER_NAME", "NVIDIA GeForce RTX 4060".to_string()),
                ("WGPU_BACKEND", "vulkan".to_string()),
            ]
        );
    }

    #[test]
    fn build_env_plan_never_sets_gl_backend() {
        let discrete_gl = make_candidate(
            "NVIDIA GeForce RTX 4060",
            GpuBackendKind::Gl,
            GpuDeviceKind::DiscreteGpu,
            "NVIDIA",
        );

        let plan = build_env_plan(Some(&discrete_gl), GpuPreferenceMode::Discrete, |_| None);
        assert_eq!(
            plan.vars,
            vec![
                ("WGPU_POWER_PREF", "high".to_string()),
                ("WGPU_ADAPTER_NAME", "NVIDIA GeForce RTX 4060".to_string()),
            ]
        );
        assert!(!plan.vars.iter().any(|(k, _)| *k == "WGPU_BACKEND"));
    }

    #[test]
    fn build_env_plan_preserves_user_overrides() {
        let discrete = make_candidate(
            "NVIDIA GeForce RTX 4060",
            GpuBackendKind::Dx12,
            GpuDeviceKind::DiscreteGpu,
            "NVIDIA",
        );

        let plan = build_env_plan(
            Some(&discrete),
            GpuPreferenceMode::Auto,
            map_lookup(&[
                ("WGPU_POWER_PREF", "low"),
                ("WGPU_ADAPTER_NAME", "CustomAdapter"),
                ("WGPU_BACKEND", "vulkan"),
            ]),
        );
        assert!(plan.vars.is_empty());

        let partial_plan = build_env_plan(
            Some(&discrete),
            GpuPreferenceMode::Auto,
            map_lookup(&[("WGPU_BACKEND", "vulkan"), ("WGPU_POWER_PREF", "   ")]),
        );
        assert_eq!(
            partial_plan.vars,
            vec![
                ("WGPU_POWER_PREF", "high".to_string()),
                ("WGPU_ADAPTER_NAME", "NVIDIA GeForce RTX 4060".to_string()),
            ]
        );
    }

    #[test]
    fn build_env_plan_does_not_force_vars_when_auto_falls_back_to_integrated_or_none() {
        let integrated = make_candidate(
            "Intel UHD Graphics",
            GpuBackendKind::Vulkan,
            GpuDeviceKind::IntegratedGpu,
            "Intel",
        );

        let plan_auto =
            build_env_plan_for_os(Some(&integrated), GpuPreferenceMode::Auto, "linux", |_| None);
        assert!(plan_auto.vars.is_empty());

        let plan_discrete = build_env_plan_for_os(
            Some(&integrated),
            GpuPreferenceMode::Discrete,
            "linux",
            |_| None,
        );
        assert!(plan_discrete.vars.is_empty());

        let plan_none = build_env_plan_for_os(None, GpuPreferenceMode::Auto, "linux", |_| None);
        assert!(plan_none.vars.is_empty());
    }

    #[test]
    fn build_env_plan_for_os_windows_leaves_auto_igpu_empty_for_dx12_default() {
        for backend in [GpuBackendKind::Dx12, GpuBackendKind::Vulkan] {
            let integrated = make_candidate(
                "Intel UHD Graphics",
                backend,
                GpuDeviceKind::IntegratedGpu,
                "Intel",
            );

            let plan = build_env_plan_for_os(
                Some(&integrated),
                GpuPreferenceMode::Auto,
                "windows",
                |_| None,
            );
            assert!(plan.vars.is_empty());
        }
    }

    #[test]
    fn build_env_plan_for_os_windows_pins_dx12_for_discrete_and_integrated_modes() {
        let discrete = make_candidate(
            "NVIDIA GeForce RTX 4060",
            GpuBackendKind::Dx12,
            GpuDeviceKind::DiscreteGpu,
            "NVIDIA",
        );
        let plan_discrete = build_env_plan_for_os(
            Some(&discrete),
            GpuPreferenceMode::Discrete,
            "windows",
            |_| None,
        );
        assert_eq!(
            plan_discrete.vars,
            vec![
                ("WGPU_POWER_PREF", "high".to_string()),
                ("WGPU_ADAPTER_NAME", "NVIDIA GeForce RTX 4060".to_string()),
                ("WGPU_BACKEND", "dx12".to_string()),
            ]
        );

        let integrated = make_candidate(
            "Intel UHD Graphics",
            GpuBackendKind::Dx12,
            GpuDeviceKind::IntegratedGpu,
            "Intel",
        );
        let plan_integrated = build_env_plan_for_os(
            Some(&integrated),
            GpuPreferenceMode::Integrated,
            "windows",
            |_| None,
        );
        assert_eq!(
            plan_integrated.vars,
            vec![
                ("WGPU_POWER_PREF", "low".to_string()),
                ("WGPU_ADAPTER_NAME", "Intel UHD Graphics".to_string()),
                ("WGPU_BACKEND", "dx12".to_string()),
            ]
        );
    }

    #[test]
    fn build_env_plan_for_os_windows_does_not_pin_for_software_renderer() {
        let software_vulkan = make_candidate(
            "lavapipe",
            GpuBackendKind::Vulkan,
            GpuDeviceKind::Cpu,
            "llvmpipe",
        );

        let plan = build_env_plan_for_os(
            Some(&software_vulkan),
            GpuPreferenceMode::Auto,
            "windows",
            |_| None,
        );
        assert!(plan.vars.is_empty());
    }

    #[test]
    fn build_env_plan_for_os_windows_respects_user_overrides_for_dx12() {
        let discrete = make_candidate(
            "NVIDIA GeForce RTX 4060",
            GpuBackendKind::Dx12,
            GpuDeviceKind::DiscreteGpu,
            "NVIDIA",
        );

        let plan = build_env_plan_for_os(
            Some(&discrete),
            GpuPreferenceMode::Discrete,
            "windows",
            map_lookup(&[
                ("WGPU_POWER_PREF", "low"),
                ("WGPU_BACKEND", "vulkan"),
                ("WGPU_ADAPTER_NAME", "CustomAdapter"),
            ]),
        );
        assert!(plan.vars.is_empty());
    }

    #[test]
    fn build_env_plan_sets_low_power_when_integrated_mode_selects_igpu() {
        let integrated = make_candidate(
            "Intel UHD Graphics",
            GpuBackendKind::Dx12,
            GpuDeviceKind::IntegratedGpu,
            "Intel",
        );

        let plan = build_env_plan(Some(&integrated), GpuPreferenceMode::Integrated, |_| None);
        assert_eq!(
            plan.vars,
            vec![
                ("WGPU_POWER_PREF", "low".to_string()),
                ("WGPU_ADAPTER_NAME", "Intel UHD Graphics".to_string()),
                ("WGPU_BACKEND", "dx12".to_string()),
            ]
        );
    }
}
