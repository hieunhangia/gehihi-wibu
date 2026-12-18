use anyhow::{Context, Result, anyhow};

pub use avatar_wgpu::AvatarRenderInput;
use avatar_wgpu::{AvatarPipelineConfig, AvatarRenderPipeline};

/// Build a `wgpu::InstanceDescriptor` configured for transparent swapchains on the target OS.
pub fn build_transparent_instance_descriptor_for_os<F>(
    target_os: &str,
    lookup_env: F,
) -> wgpu::InstanceDescriptor
where
    F: Fn(&str) -> Option<String>,
{
    let backends = lookup_env("WGPU_BACKEND")
        .map(|raw| raw.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| wgpu::Backends::from_comma_list(&s))
        .filter(|b| !b.is_empty())
        .unwrap_or(wgpu::Backends::PRIMARY);

    let mut backend_options = wgpu::BackendOptions::from_env_or_default();
    let dx12_pres_unset = lookup_env("WGPU_DX12_PRESENTATION_SYSTEM")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true);
    if target_os == "windows" && dx12_pres_unset {
        backend_options.dx12.presentation_system = wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual;
    }

    wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::empty(),
        backend_options,
        ..Default::default()
    }
}

/// Create a `wgpu::Instance` configured for transparent window surfaces, returning `(instance, backends)`.
pub fn create_transparent_wgpu_instance_with_backends() -> (wgpu::Instance, wgpu::Backends) {
    let desc =
        build_transparent_instance_descriptor_for_os(std::env::consts::OS, |k| std::env::var(k).ok());
    let backends = desc.backends;
    (wgpu::Instance::new(&desc), backends)
}

/// Create a `wgpu::Instance` configured for transparent window surfaces.
pub fn create_transparent_wgpu_instance() -> wgpu::Instance {
    create_transparent_wgpu_instance_with_backends().0
}

/// Select the best available composite alpha mode for transparent window presentation.
pub fn select_transparent_alpha_mode(
    alpha_modes: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    const PRIORITY: [wgpu::CompositeAlphaMode; 4] = [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::PostMultiplied,
        wgpu::CompositeAlphaMode::Inherit,
        wgpu::CompositeAlphaMode::Auto,
    ];
    for candidate in PRIORITY {
        if alpha_modes.contains(&candidate) {
            return candidate;
        }
    }
    wgpu::CompositeAlphaMode::Auto
}

/// Select the preferred surface texture format, favoring non-sRGB `Bgra8Unorm`/`Rgba8Unorm`
/// for `egui-wgpu` and DXGI DirectComposition compatibility.
pub fn select_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    const PRIORITY: [wgpu::TextureFormat; 4] = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ];
    for candidate in PRIORITY {
        if formats.contains(&candidate) {
            return Some(candidate);
        }
    }
    formats.first().copied()
}

/// Compute the adaptive offscreen render target dimensions and blit filter radius.
pub fn compute_vrm_offscreen_size(
    base_w: u32,
    base_h: u32,
    pixels_per_point: f32,
    max_tex_dim: u32,
    ssaa_override: Option<u32>,
) -> (u32, u32, f32) {
    avatar_wgpu::compute_offscreen_size(
        base_w,
        base_h,
        pixels_per_point,
        max_tex_dim,
        ssaa_override,
    )
}

/// Native `wgpu` + `egui-wgpu` rendering engine for transparent desktop windows.
pub struct NativeRenderer {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    avatar_pipeline: AvatarRenderPipeline,
    egui_renderer: egui_wgpu::Renderer,
}

impl NativeRenderer {
    /// Initialize a native transparent `wgpu` surface, 3D VRM avatar pipeline, and `egui` renderer.
    pub fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {
        let (instance, backends) = create_transparent_wgpu_instance_with_backends();
        let surface = instance
            .create_surface(target)
            .context("failed to create wgpu surface")?;
        Self::from_surface(instance, backends, surface, width_px, height_px)
    }

    /// Initialize a native transparent renderer from an unsafe raw window/display surface target
    /// (e.g., a Wayland `wlr-layer-shell` surface via `raw-window-handle`).
    ///
    /// # Safety
    /// The display and window handles inside `target` MUST remain valid for the entire lifetime
    /// of the returned `NativeRenderer` (drop `NativeRenderer` before destroying the Wayland surface
    /// or connection).
    pub unsafe fn new_unsafe(
        target: wgpu::SurfaceTargetUnsafe,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {
        let (instance, backends) = create_transparent_wgpu_instance_with_backends();
        // SAFETY: Caller guarantees raw handles outlive `NativeRenderer`.
        let surface = unsafe { instance.create_surface_unsafe(target) }
            .context("failed to create unsafe wgpu surface")?;
        Self::from_surface(instance, backends, surface, width_px, height_px)
    }

    fn from_surface(
        instance: wgpu::Instance,
        backends: wgpu::Backends,
        surface: wgpu::Surface<'static>,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {
        let has_user_wgpu_override = ["WGPU_ADAPTER_NAME", "WGPU_POWER_PREF", "WGPU_BACKEND"]
            .iter()
            .any(|k| {
                std::env::var(k)
                    .ok()
                    .is_some_and(|v| !v.trim().is_empty())
            });
        let gpu_mode = crate::ui::gpu::GpuPreferenceMode::from_env();

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .context("failed to build temporary runtime for wgpu initialization")?;

        let (adapter, device, queue) = rt.block_on(async {
            if has_user_wgpu_override
                && let Ok(adapter) =
                    wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
                        .await
                && let Ok((device, queue)) =
                    adapter.request_device(&wgpu::DeviceDescriptor::default()).await
            {
                return Ok::<_, anyhow::Error>((adapter, device, queue));
            }

            let all_adapters = instance.enumerate_adapters(backends);
            let supported_adapters: Vec<wgpu::Adapter> = all_adapters
                .into_iter()
                .filter(|a| a.is_surface_supported(&surface))
                .collect();
            let candidates: Vec<crate::ui::gpu::GpuAdapterCandidate> = supported_adapters
                .iter()
                .map(|a| crate::ui::gpu::GpuAdapterCandidate::from(a.get_info()))
                .collect();
            let ranked =
                crate::ui::gpu::rank_candidates_indices(&candidates, gpu_mode, std::env::consts::OS);

            for idx in ranked {
                let candidate = &candidates[idx];
                match supported_adapters[idx]
                    .request_device(&wgpu::DeviceDescriptor::default())
                    .await
                {
                    Ok((device, queue)) => {
                        return Ok((supported_adapters[idx].clone(), device, queue));
                    }
                    Err(err) => {
                        tracing::warn!(
                            name = %candidate.name,
                            backend = ?candidate.backend,
                            device_type = ?candidate.device_type,
                            error = %err,
                            "GPU adapter failed request_device verification; trying next candidate"
                        );
                    }
                }
            }

            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::from_env()
                        .unwrap_or(wgpu::PowerPreference::HighPerformance),
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                })
                .await
                .context("failed to request compatible wgpu adapter")?;

            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .context("failed to request wgpu device")?;

            Ok::<_, anyhow::Error>((adapter, device, queue))
        })?;
        drop(rt);

        device.on_uncaptured_error(std::sync::Arc::new(|err| {
            tracing::error!(error = %err, "Uncaptured wgpu device error");
        }));

        let caps = surface.get_capabilities(&adapter);
        let format = select_surface_format(&caps.formats)
            .ok_or_else(|| anyhow!("surface has no supported formats"))?;
        let alpha_mode = select_transparent_alpha_mode(&caps.alpha_modes);
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width_px.max(1),
            height: height_px.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let adapter_info = adapter.get_info();
        tracing::info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            device_type = ?adapter_info.device_type,
            format = ?format,
            alpha_mode = ?alpha_mode,
            available_alpha_modes = ?caps.alpha_modes,
            "Initialized native wgpu renderer"
        );

        let ssaa_override = match std::env::var("GEHIHI_VRM_SSAA").ok().as_deref().map(str::trim) {
            Some("1") => Some(1),
            Some("2") => Some(2),
            _ => None,
        };
        let avatar_pipeline = AvatarRenderPipeline::new(
            &device,
            &queue,
            AvatarPipelineConfig {
                surface_format: format,
                ssaa_override,
                post_multiplied: alpha_mode == wgpu::CompositeAlphaMode::PostMultiplied,
            },
        );
        let egui_renderer =
            egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());

        Ok(Self {
            _instance: instance,
            surface,
            device,
            queue,
            surface_config,
            avatar_pipeline,
            egui_renderer,
        })
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_config.format
    }

    pub fn alpha_mode(&self) -> wgpu::CompositeAlphaMode {
        self.surface_config.alpha_mode
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.surface_config.width, self.surface_config.height)
    }

    pub fn cached_avatar_model_id(&self) -> Option<u64> {
        self.avatar_pipeline.cached_model_id()
    }

    /// Resize the swapchain surface. Zero-dimension resizes (e.g. minimized window) are ignored.
    pub fn resize(&mut self, width_px: u32, height_px: u32) {
        if width_px == 0 || height_px == 0 {
            return;
        }
        if self.surface_config.width != width_px || self.surface_config.height != height_px {
            self.surface_config.width = width_px;
            self.surface_config.height = height_px;
            self.surface.configure(&self.device, &self.surface_config);
        }
    }

    /// Reconfigure the swapchain surface with the current configuration.
    pub fn reconfigure(&mut self) {
        self.surface.configure(&self.device, &self.surface_config);
    }

    /// Render a single frame containing the optional 3D VRM avatar and the `egui` HUD overlay.
    pub fn render_frame(
        &mut self,
        avatar: Option<AvatarRenderInput<'_>>,
        egui_ctx: &egui::Context,
        full_output: egui::FullOutput,
        pixels_per_point: f32,
    ) -> std::result::Result<(), wgpu::SurfaceError> {
        if self.surface_config.width == 0 || self.surface_config.height == 0 {
            return Ok(());
        }

        let safe_ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };

        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("native_frame_encoder"),
            });

        let draw_vrm = if let Some(input) = avatar {
            let model = input.model;
            self.avatar_pipeline.prepare(
                &self.device,
                &self.queue,
                input,
                [self.surface_config.width, self.surface_config.height],
                safe_ppp,
            );
            self.avatar_pipeline.render_offscreen(&mut encoder, model);
            true
        } else {
            false
        };

        for (id, image_delta) in &full_output.textures_delta.set {
            self.egui_renderer
                .update_texture(&self.device, &self.queue, *id, image_delta);
        }

        let paint_jobs = egui_ctx.tessellate(full_output.shapes, safe_ppp);
        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.surface_config.width, self.surface_config.height],
            pixels_per_point: safe_ppp,
        };
        let egui_cmd_buffers = self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint_jobs,
            &screen_descriptor,
        );

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("native_main_surface_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            if draw_vrm {
                self.avatar_pipeline.render_blit(&mut pass);
            }

            let mut pass_static = pass.forget_lifetime();
            self.egui_renderer
                .render(&mut pass_static, &paint_jobs, &screen_descriptor);
        }

        self.queue
            .submit(egui_cmd_buffers.into_iter().chain(std::iter::once(encoder.finish())));
        frame.present();

        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }

        Ok(())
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

    #[test]
    fn build_transparent_instance_descriptor_sets_dxgi_from_visual_on_windows() {
        let desc = build_transparent_instance_descriptor_for_os("windows", |_| None);
        assert_eq!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual
        );
    }

    #[test]
    fn build_transparent_instance_descriptor_respects_user_dx12_presentation_system() {
        let desc = build_transparent_instance_descriptor_for_os(
            "windows",
            map_lookup(&[("WGPU_DX12_PRESENTATION_SYSTEM", "hwnd")]),
        );
        assert_ne!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual
        );
    }

    #[test]
    fn build_transparent_instance_descriptor_leaves_linux_dx12_default() {
        let desc = build_transparent_instance_descriptor_for_os("linux", |_| None);
        assert_eq!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromHwnd
        );
    }

    #[test]
    fn select_transparent_alpha_mode_prefers_premultiplied_then_postmultiplied() {
        assert_eq!(
            select_transparent_alpha_mode(&[
                wgpu::CompositeAlphaMode::PostMultiplied,
                wgpu::CompositeAlphaMode::PreMultiplied,
                wgpu::CompositeAlphaMode::Opaque,
            ]),
            wgpu::CompositeAlphaMode::PreMultiplied
        );

        assert_eq!(
            select_transparent_alpha_mode(&[
                wgpu::CompositeAlphaMode::Opaque,
                wgpu::CompositeAlphaMode::PostMultiplied,
            ]),
            wgpu::CompositeAlphaMode::PostMultiplied
        );

        assert_eq!(
            select_transparent_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque]),
            wgpu::CompositeAlphaMode::Auto
        );
    }

    #[test]
    fn select_surface_format_prefers_non_srgb_then_srgb() {
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Bgra8UnormSrgb,
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Bgra8Unorm,
            ]),
            Some(wgpu::TextureFormat::Bgra8Unorm)
        );
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Rgba8Unorm,
            ]),
            Some(wgpu::TextureFormat::Rgba8Unorm)
        );
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ]),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(select_surface_format(&[]), None);
    }

    #[test]
    fn compute_vrm_offscreen_size_cases() {
        // Low-DPI small viewport -> 2x SSAA with 0.5 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, 1.0, 2048, None),
            (520, 640, 0.5)
        );
        // HiDPI viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(520, 640, 2.0, 2048, None),
            (520, 640, 0.0)
        );
        // Large viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(1000, 1200, 1.0, 2048, None),
            (1000, 1200, 0.0)
        );
        // Explicit override Some(1) / Some(2)
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, 1.0, 2048, Some(1)),
            (260, 320, 0.0)
        );
        assert_eq!(
            compute_vrm_offscreen_size(520, 640, 2.0, 2048, Some(2)),
            (1040, 1280, 0.5)
        );
        // Clamping to max_tex_dim
        assert_eq!(
            compute_vrm_offscreen_size(600, 700, 1.0, 1024, Some(2)),
            (1024, 1024, 0.5)
        );
        assert_eq!(
            compute_vrm_offscreen_size(1500, 1500, 1.0, 1024, None),
            (1024, 1024, 0.0)
        );
        // Non-finite ppp & zero dimensions
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, f32::NAN, 2048, None),
            (520, 640, 0.5)
        );
        assert_eq!(
            compute_vrm_offscreen_size(0, 0, 1.0, 2048, None),
            (2, 2, 0.5)
        );
    }
}
