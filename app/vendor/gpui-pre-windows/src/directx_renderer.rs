//! VELUM PATCH: DirectX 12 GPUI renderer backend powered by `gpui-pre-wgpu`
//! (`wgpu 30` on `wgpu::Backends::DX12`), replacing the legacy DX11 renderer
//! while keeping the full Windows platform layer (DirectWrite fonts, IME,
//! DirectManipulation, demand-driven vsync, titlebar clicks).

use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use gpui::*;
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::DirectWrite::*,
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::Interface,
};

use crate::DirectXDevices;

pub(crate) const DISABLE_DIRECT_COMPOSITION: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";

#[allow(dead_code)]
pub(crate) struct FontInfo {
    pub gamma_ratios: [f32; 4],
    pub grayscale_enhanced_contrast: f32,
    pub subpixel_enhanced_contrast: f32,
    pub is_bgr: bool,
}

#[derive(Clone, Debug)]
struct Win32SurfaceHandle {
    hwnd: NonZeroIsize,
}

impl HasWindowHandle for Win32SurfaceHandle {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(self.hwnd);
        // Safety: The HWND outlives the WgpuRenderer (dropped before DestroyWindow).
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

impl HasDisplayHandle for Win32SurfaceHandle {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        let handle = WindowsDisplayHandle::new();
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Windows(handle)) })
    }
}

thread_local! {
    static SHARED_DX12_CONTEXT: GpuContext = Rc::new(RefCell::new(None));
}

pub(crate) struct DirectXRenderer {
    hwnd: HWND,
    wgpu: Option<WgpuRenderer>,
    sprite_atlas: Arc<dyn PlatformAtlas>,
    skip_draws: bool,
}

impl DirectXRenderer {
    fn create_wgpu(hwnd: HWND) -> Result<WgpuRenderer> {
        let raw_hwnd = NonZeroIsize::new(hwnd.0 as isize)
            .context("HWND is null when initializing DX12 renderer")?;
        let surface_handle = Win32SurfaceHandle { hwnd: raw_hwnd };

        let mut rect = RECT::default();
        let (width, height) = unsafe {
            if GetClientRect(hwnd, &mut rect).is_ok() {
                (
                    (rect.right - rect.left).max(1),
                    (rect.bottom - rect.top).max(1),
                )
            } else {
                (1, 1)
            }
        };

        let config = WgpuSurfaceConfig {
            size: Size {
                width: DevicePixels(width),
                height: DevicePixels(height),
            },
            transparent: false,
            preferred_present_mode: Some(wgpu::PresentMode::Fifo),
        };

        let gpu_context = SHARED_DX12_CONTEXT.with(Rc::clone);
        let renderer = WgpuRenderer::new(gpu_context, &surface_handle, config, None)
            .context("Creating DX12 WgpuRenderer")?;

        if let Some(specs) = renderer.gpu_specs() {
            let line = format!(
                "VelumCode GPUI DX12 renderer active: {} (driver={} {})",
                specs.device_name, specs.driver_name, specs.driver_info
            );
            log::info!("{line}");
            if std::env::var_os("VELUM_ISOLATED_TEST").is_some() {
                let _ = std::fs::write(std::env::temp_dir().join("velum-dx12-status.txt"), line);
            }
        }
        Ok(renderer)
    }

    pub(crate) fn new(
        hwnd: HWND,
        _directx_devices: &DirectXDevices,
        _disable_direct_composition: bool,
    ) -> Result<Self> {
        let wgpu = Self::create_wgpu(hwnd)?;
        let sprite_atlas = wgpu.sprite_atlas().clone();
        Ok(Self {
            hwnd,
            wgpu: Some(wgpu),
            sprite_atlas,
            skip_draws: false,
        })
    }

    pub(crate) fn destroy(&mut self) {
        if let Some(mut wgpu) = self.wgpu.take() {
            wgpu.destroy();
        }
    }

    pub(crate) fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.wgpu
            .as_ref()
            .map(|wgpu| {
                let atlas: Arc<dyn PlatformAtlas> = wgpu.sprite_atlas().clone();
                atlas
            })
            .unwrap_or_else(|| self.sprite_atlas.clone())
    }

    pub(crate) fn handle_device_lost(&mut self, _directx_devices: &DirectXDevices) -> Result<()> {
        self.destroy();
        SHARED_DX12_CONTEXT.with(|ctx| {
            *ctx.borrow_mut() = None;
        });
        let wgpu = Self::create_wgpu(self.hwnd)?;
        self.sprite_atlas = wgpu.sprite_atlas().clone();
        self.wgpu = Some(wgpu);
        self.skip_draws = true;
        Ok(())
    }

    pub(crate) fn draw(
        &mut self,
        scene: &Scene,
        _background_appearance: WindowBackgroundAppearance,
    ) -> Result<bool> {
        if self.skip_draws {
            return Ok(true);
        }
        let Some(wgpu) = self.wgpu.as_mut() else {
            return Ok(true);
        };
        Ok(wgpu.draw(scene))
    }

    #[allow(dead_code)]
    pub(crate) fn render_to_image(
        &mut self,
        _scene: &Scene,
        _background_appearance: WindowBackgroundAppearance,
    ) -> Result<image::RgbaImage> {
        anyhow::bail!("render_to_image is not supported on windowed DX12 swapchains")
    }

    pub(crate) fn resize(&mut self, new_size: Size<DevicePixels>) -> Result<()> {
        if new_size.width.0 <= 0 || new_size.height.0 <= 0 {
            return Ok(());
        }
        let Some(wgpu) = self.wgpu.as_mut() else {
            return Ok(());
        };
        wgpu.update_drawable_size(new_size);
        Ok(())
    }

    pub(crate) fn gpu_specs(&self) -> Result<GpuSpecs> {
        let Some(wgpu) = self.wgpu.as_ref() else {
            anyhow::bail!("DX12 WgpuRenderer has been destroyed");
        };
        wgpu.gpu_specs()
            .context("DX12 WgpuRenderer has no active adapter")
    }

    pub(crate) fn get_font_info() -> &'static FontInfo {
        static CACHED_FONT_INFO: OnceLock<FontInfo> = OnceLock::new();
        CACHED_FONT_INFO.get_or_init(|| {
            let init = || -> windows::core::Result<FontInfo> {
                unsafe {
                    let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
                    let render_params: IDWriteRenderingParams1 =
                        factory.CreateRenderingParams()?.cast()?;
                    Ok(FontInfo {
                        gamma_ratios: gpui::get_gamma_correction_ratios(render_params.GetGamma()),
                        grayscale_enhanced_contrast: render_params.GetGrayscaleEnhancedContrast(),
                        subpixel_enhanced_contrast: render_params.GetEnhancedContrast(),
                        is_bgr: render_params.GetPixelGeometry() == DWRITE_PIXEL_GEOMETRY_BGR,
                    })
                }
            };
            match init() {
                Ok(info) => info,
                Err(err) => {
                    log::warn!(
                        "DirectWrite font info unavailable ({err}); using default rendering params"
                    );
                    FontInfo {
                        gamma_ratios: gpui::get_gamma_correction_ratios(1.8),
                        grayscale_enhanced_contrast: 0.5,
                        subpixel_enhanced_contrast: 0.5,
                        is_bgr: false,
                    }
                }
            }
        })
    }

    pub(crate) fn mark_drawable(&mut self) {
        self.skip_draws = false;
    }
}

impl Drop for DirectXRenderer {
    fn drop(&mut self) {
        self.destroy();
    }
}
