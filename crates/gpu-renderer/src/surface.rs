use crate::GpuContext;
use wgpu::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentPreference {
    /// Vsync. Available everywhere.
    #[default]
    Fifo,
    /// Newest frame wins. Falls back to Fifo where unsupported.
    Mailbox,
}

/// The droppable half of the renderer: a platform surface and its swapchain settings.
pub struct WindowSurface {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
}

pub enum Acquired {
    Frame(SurfaceTexture),
    /// Nothing to draw to right now, try again later.
    Skip,
    /// The screen did not give back any of the images in time, usually a second.
    Late,
    /// The surface is gone and must be recreated by the platform.
    Lost,
}

impl WindowSurface {
    pub fn new(
        gpu: &GpuContext,
        surface: Surface<'static>,
        width: u32,
        height: u32,
        present: PresentPreference,
        frame_latency: u32,
    ) -> Result<Self, String> {
        let caps = surface.get_capabilities(&gpu.adapter);
        // Canvas pixels are already sRGB-encoded, so an sRGB target would encode them twice.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm))
            .ok_or_else(|| format!("no 8-bit UNORM surface format in {:?}", caps.formats))?;
        let present_mode = match present {
            PresentPreference::Mailbox if caps.present_modes.contains(&PresentMode::Mailbox) => {
                PresentMode::Mailbox
            }
            _ => PresentMode::Fifo,
        };
        let mut config = surface
            .get_default_config(&gpu.adapter, width.max(1), height.max(1))
            .ok_or("surface is not supported by this GPU")?;
        config.format = format;
        config.present_mode = present_mode;
        config.desired_maximum_frame_latency = frame_latency;
        surface.configure(&gpu.device, &config);
        log::info!("surface: {width}x{height} {format:?} {present_mode:?} latency {frame_latency}");
        Ok(Self { surface, config })
    }

    pub fn format(&self) -> TextureFormat {
        self.config.format
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn present_mode(&self) -> PresentMode {
        self.config.present_mode
    }

    pub fn resize(&mut self, gpu: &GpuContext, width: u32, height: u32) {
        if width > 0 && height > 0 && (width, height) != self.size() {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&gpu.device, &self.config);
        }
    }

    /// Set it up again as it is, with new images. Returns whether that worked. The GPU has to
    /// be idle, or this waits for it.
    pub fn reconfigure(&self, gpu: &GpuContext) -> bool {
        // Without this, an error would end the program.
        let errors = gpu.device.push_error_scope(ErrorFilter::Validation);
        self.surface.configure(&gpu.device, &self.config);
        match pollster::block_on(errors.pop()) {
            None => true,
            Some(e) => {
                log::warn!("could not set up the surface again: {e}");
                false
            }
        }
    }

    /// Blocks until the swapchain has a free image.
    pub fn acquire(&self, gpu: &GpuContext) -> Acquired {
        match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(frame) => Acquired::Frame(frame),
            // Still presentable. A resize message follows if the size really changed, and
            // some Android drivers report this on every frame while rotated.
            CurrentSurfaceTexture::Suboptimal(frame) => Acquired::Frame(frame),
            CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&gpu.device, &self.config);
                match self.surface.get_current_texture() {
                    CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => {
                        Acquired::Frame(f)
                    }
                    CurrentSurfaceTexture::Timeout => Acquired::Late,
                    _ => Acquired::Skip,
                }
            }
            CurrentSurfaceTexture::Timeout => Acquired::Late,
            CurrentSurfaceTexture::Occluded => Acquired::Skip,
            CurrentSurfaceTexture::Lost | CurrentSurfaceTexture::Validation => Acquired::Lost,
        }
    }
}
