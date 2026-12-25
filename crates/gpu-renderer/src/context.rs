use wgpu::*;

/// Everything that survives the window surface being destroyed. Clones share it.
#[derive(Clone)]
pub struct GpuContext {
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
}

impl GpuContext {
    /// `surface` restricts the choice to adapters that can present to it.
    pub fn new(instance: Instance, surface: Option<&Surface<'_>>) -> Result<Self, String> {
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference:
                PowerPreference::from_env().unwrap_or(PowerPreference::HighPerformance),
            compatible_surface: surface,
            ..Default::default()
        }))
        .map_err(|e| format!("no usable GPU: {e}"))?;

        // Staying on downlevel limits keeps desktop development honest about what
        // Mali and Adreno devices can run.
        let limits = Limits::downlevel_defaults().using_resolution(adapter.limits());
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: Some("i-create"),
            required_limits: limits,
            // The default reserves GPU memory 256 MB at a time, which can take over 20 ms, in
            // the middle of a stroke. A tile slab is 22 MB.
            memory_hints: MemoryHints::Manual {
                suballocated_device_memory_block_size: 32 << 20..32 << 20,
            },
            ..Default::default()
        }))
        .map_err(|e| format!("could not open the GPU: {e}"))?;

        let info = adapter.get_info();
        log::info!("GPU: {} ({:?})", info.name, info.backend);
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    pub fn describe(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} / {:?}", info.name, info.backend)
    }

    /// Whether something it was told to do is not done yet.
    pub fn is_busy(&self) -> bool {
        !matches!(self.device.poll(PollType::Poll), Ok(PollStatus::QueueEmpty))
    }

    pub fn wait_idle(&self) {
        if let Err(e) = self.device.poll(PollType::wait_indefinitely()) {
            log::warn!("waiting for the GPU failed: {e}");
        }
    }
}
