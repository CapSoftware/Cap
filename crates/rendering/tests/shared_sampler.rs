//! Run: cargo test -p cap-rendering --test shared_sampler

/// A Vulkan device hands one sampler to every caller that describes it the
/// same way, so the same description is created from many threads at once.
#[test]
fn one_sampler_description_from_many_threads() {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        return;
    };
    let Ok((device, _queue)) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };
    let descriptor = wgpu::SamplerDescriptor {
        label: Some("shared sampler"),
        ..Default::default()
    };
    let _held = device.create_sampler(&descriptor);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..2_000 {
                    drop(device.create_sampler(&descriptor));
                }
            });
        }
    });
}
