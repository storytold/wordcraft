//! Native graphics diagnostics for field reports, using the same device and surface callbacks as eframe.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui_wgpu::{RenderState, SurfaceConfig, SurfaceErrorAction, WgpuConfiguration};
use eframe::wgpu;

const MAX_FIELD_CHARS: usize = 256;

/// Bound driver-provided strings; the log formats them with `Debug` to escape line breaks.
fn bounded(text: &str) -> String {
    let mut chars = text.chars();
    let mut value: String = chars.by_ref().take(MAX_FIELD_CHARS).collect();
    if chars.next().is_some() {
        value.push('…');
    }
    value
}

fn adapter_report(info: &wgpu::AdapterInfo, format: wgpu::TextureFormat, surface: SurfaceConfig) -> String {
    format!(
        "graphics: adapter={:?} backend={:?} device_type={:?} driver={:?} driver_info={:?} target_format={format:?} \
         requested_present_mode={:?} requested_max_frame_latency={:?}",
        bounded(&info.name),
        info.backend,
        info.device_type,
        bounded(&info.driver),
        bounded(&info.driver_info),
        surface.present_mode,
        surface.desired_maximum_frame_latency,
    )
}

/// The selected adapter and render target are available as soon as the app creator runs. The
/// present mode and latency are the requested surface configuration; the compositor can negotiate them.
pub(super) fn watch_device(state: &RenderState, info: &wgpu::AdapterInfo, surface: SurfaceConfig) {
    log::info!("{}", adapter_report(info, state.target_format, surface));
    // This wrapper also sets eframe's device-lost flag, so later paints and surface cleanup remain
    // safe. Installing a callback directly on the native wgpu device would replace that guard.
    state.set_device_lost_callback(|reason, message| match reason {
        wgpu::DeviceLostReason::Unknown => log::error!("graphics: device lost: reason={reason:?} message={:?}", bounded(&message)),
        wgpu::DeviceLostReason::Destroyed => log::info!("graphics: device destroyed: reason={reason:?} message={:?}", bounded(&message)),
    });
}

/// Report the first recovery request and then powers of two. A repeated error on a high-refresh
/// display can otherwise overwhelm the rotating logs with recovery messages in seconds.
fn sample_count(counter: &AtomicU64) -> Option<u64> {
    let count = counter.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    count.is_power_of_two().then_some(count)
}

/// Observe the configured recovery action without overriding eframe's decision.
pub(super) fn watch_surface(config: &mut WgpuConfiguration) {
    let existing = Arc::clone(&config.on_surface_status);
    let reconfigured = AtomicU64::default();
    let recreated = AtomicU64::default();
    config.on_surface_status = Arc::new(move |status| {
        let action = existing(status);
        let (counter, label) = match &action {
            SurfaceErrorAction::Reconfigure => (&reconfigured, "reconfigure"),
            SurfaceErrorAction::RecreateSurface => (&recreated, "recreate"),
            SurfaceErrorAction::SkipFrame => return action,
        };
        if let Some(count) = sample_count(counter) {
            log::info!("graphics: surface recovery requested: status={status:?} action={label} count={count}");
        }
        action
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_report_includes_the_selected_device_and_requested_surface_settings() {
        let info = wgpu::AdapterInfo {
            name: "Example GPU\nSecond line".into(),
            vendor: 0,
            device: 0,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: "Example driver".into(),
            driver_info: format!("1.2.3 {}", "測".repeat(MAX_FIELD_CHARS * 2)),
            backend: wgpu::Backend::Dx12,
            subgroup_min_size: 4,
            subgroup_max_size: 32,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        let surface = SurfaceConfig { present_mode: wgpu::PresentMode::AutoVsync, desired_maximum_frame_latency: Some(2) };
        let report = adapter_report(&info, wgpu::TextureFormat::Bgra8Unorm, surface);
        for field in [
            "adapter=\"Example GPU\\nSecond line\"",
            "backend=Dx12",
            "device_type=IntegratedGpu",
            "driver=\"Example driver\"",
            "driver_info=\"1.2.3 ",
            "target_format=Bgra8Unorm",
            "requested_present_mode=AutoVsync",
            "requested_max_frame_latency=Some(2)",
        ] {
            assert!(report.contains(field), "missing {field}: {report}");
        }
        assert_eq!(report.lines().count(), 1);
        assert_eq!(bounded(&info.driver_info).chars().count(), MAX_FIELD_CHARS + 1);
        assert!(report.contains("…\""));
    }

    #[test]
    fn surface_diagnostics_preserve_recovery_and_skip_decisions() {
        use wgpu::CurrentSurfaceTexture;
        let mut config = WgpuConfiguration::default();
        watch_surface(&mut config);
        assert!(matches!((config.on_surface_status)(&CurrentSurfaceTexture::Outdated), SurfaceErrorAction::Reconfigure));
        assert!(matches!((config.on_surface_status)(&CurrentSurfaceTexture::Lost), SurfaceErrorAction::RecreateSurface));
        assert!(matches!((config.on_surface_status)(&CurrentSurfaceTexture::Occluded), SurfaceErrorAction::SkipFrame));
        assert!(matches!((config.on_surface_status)(&CurrentSurfaceTexture::Timeout), SurfaceErrorAction::SkipFrame));

        // A caller-supplied policy may choose a different action; it remains authoritative.
        config.on_surface_status = Arc::new(|_| SurfaceErrorAction::SkipFrame);
        watch_surface(&mut config);
        assert!(matches!((config.on_surface_status)(&CurrentSurfaceTexture::Lost), SurfaceErrorAction::SkipFrame));
    }

    #[test]
    fn repeated_recovery_requests_are_rate_limited() {
        let counter = AtomicU64::default();
        let sampled: Vec<_> = (0..100).filter_map(|_| sample_count(&counter)).collect();
        assert_eq!(sampled, vec![1, 2, 4, 8, 16, 32, 64]);
        assert_eq!(counter.load(Ordering::Relaxed), 100);
    }
}
