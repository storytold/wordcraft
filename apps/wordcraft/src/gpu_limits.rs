//! The wgpu device asks for no more than its GPU has, so a small one starts too.

use eframe::egui_wgpu::WgpuSetupCreateNew;
use eframe::wgpu::{DeviceDescriptor, Limits};

/// `descriptor` with each limit the adapter can't give lowered to what it has. wgpu refuses the whole device over one
/// limit, and eframe asks for fixed ones: 16 values between shader stages and textures of 8,192 pixels, where a
/// Raspberry Pi 5 has 15 on Vulkan and 4,096 on OpenGL (#3565). Limits the adapter meets stay as asked for.
fn within(descriptor: DeviceDescriptor<'static>, adapter: &Limits) -> DeviceDescriptor<'static> {
    DeviceDescriptor { required_limits: descriptor.required_limits.clone().or_worse_values_from(adapter), ..descriptor }
}

/// Wraps the device descriptor eframe builds. Call after the craft GPU setup, which may replace the descriptor.
pub fn keep_within_adapter(create: &mut WgpuSetupCreateNew) {
    let describe = std::sync::Arc::clone(&create.device_descriptor);
    create.device_descriptor = std::sync::Arc::new(move |adapter| within(describe(adapter), &adapter.limits()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_the_gpu_does_not_have_is_lowered_to_what_it_has() {
        // What eframe asks for, on the GPU of a Raspberry Pi 5.
        let asked = || DeviceDescriptor {
            label: Some("kept"),
            required_limits: Limits { max_texture_dimension_2d: 8192, ..Limits::default() },
            ..Default::default()
        };
        let pi = Limits { max_inter_stage_shader_variables: 15, max_texture_dimension_2d: 4096, max_bind_groups: 32, ..Limits::default() };
        let got = within(asked(), &pi);
        assert_eq!((got.required_limits.max_inter_stage_shader_variables, got.required_limits.max_texture_dimension_2d), (15, 4096));
        assert_eq!(got.required_limits.max_bind_groups, asked().required_limits.max_bind_groups, "no more than asked for");
        assert!(got.required_limits.check_limits(&pi), "the device can be made");
        assert!(!asked().required_limits.check_limits(&pi), "it could not before");
        assert_eq!(got.label, Some("kept"));
        // A GPU that has it all gives exactly what is asked for.
        assert_eq!(within(asked(), &asked().required_limits).required_limits, asked().required_limits);
    }
}
