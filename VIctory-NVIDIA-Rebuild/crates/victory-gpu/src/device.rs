//! D3D12 device creation and adapter selection.
//!
//! The real Direct3D 12 backend is behind the `d3d12` feature (Windows +
//! GPU required). Without it, a stub is returned so the crate compiles and
//! tests run anywhere.

use anyhow::Result;

/// Selected adapter description.
#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub dedicated_vram_mb: u64,
    pub shared_vram_mb: u64,
    pub is_nvidia: bool,
}

/// Create the D3D12 device and return adapter info plus the device handle.
#[cfg(feature = "d3d12")]
pub fn create_device(adapter_hint: Option<&str>) -> Result<(AdapterInfo, /* device */ u64)> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;

    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory1() }
        .context("failed to create DXGI factory")?;

    let mut chosen: Option<(IDXGIAdapter1, AdapterInfo)> = None;
    let mut index = 0u32;
    unsafe {
        loop {
            let adapter = match factory.EnumAdapterByGpuPreference(
                index,
                DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            ) {
                Ok(a) => a,
                Err(_) => break,
            };
            index += 1;
            let desc = unsafe { adapter.GetDesc1() }.unwrap_or_default();
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE != 0 {
                continue;
            }
            let name = desc.Description.to_string();
            let is_nvidia = name.to_lowercase().contains("nvidia")
                || name.to_lowercase().contains("geforce")
                || name.to_lowercase().contains("rtx")
                || name.to_lowercase().contains("gtx");
            let info = AdapterInfo {
                name,
                dedicated_vram_mb: desc.DedicatedVideoMemory / (1024 * 1024),
                shared_vram_mb: desc.SharedSystemMemory / (1024 * 1024),
                is_nvidia,
            };
            let matches_hint = adapter_hint.map_or(true, |hint| {
                info.name.to_lowercase().contains(&hint.to_lowercase())
            });
            if matches_hint && (chosen.is_none() || chosen.as_ref().unwrap().1.is_nvidia || is_nvidia) {
                if chosen.is_none() || !chosen.as_ref().unwrap().1.is_nvidia || is_nvidia {
                    chosen = Some((adapter, info));
                }
            }
        }
    }

    let (adapter, info) = chosen.context("no hardware D3D12 adapter found")?;

    let _device: ID3D12Device = unsafe {
        D3D12CreateDevice(Some(&adapter), D3D_FEATURE_LEVEL_12_0)
    }.context("failed to create D3D12 device")?;

    Ok((info, 1))
}

/// Stub without the `d3d12` feature.
#[cfg(not(feature = "d3d12"))]
pub fn create_device(_adapter_hint: Option<&str>) -> Result<(AdapterInfo, u64)> {
    Ok((
        AdapterInfo {
            name: "stub (d3d12 feature off)".into(),
            dedicated_vram_mb: 8192,
            shared_vram_mb: 0,
            is_nvidia: false,
        },
        0,
    ))
}

/// Query the adapter's video-memory budget (DXGI 1.5+). Falls back to a
/// conservative 6 GiB if unavailable.
#[cfg(feature = "d3d12")]
pub fn query_video_budget(adapter: &IDXGIAdapter3) -> u64 {
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::Interface;
    unsafe {
        let mut budget = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        if adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SESSION_GROUP_LOCAL, &mut budget)
            .is_ok()
        {
            return budget.Budget;
        }
    }
    6 * 1024 * 1024 * 1024 // conservative fallback
}

#[cfg(not(feature = "d3d12"))]
pub fn query_video_budget(_adapter: &()) -> u64 {
    6 * 1024 * 1024 * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_info_defaults() {
        let info = AdapterInfo {
            name: "test".into(),
            dedicated_vram_mb: 0,
            shared_vram_mb: 0,
            is_nvidia: false,
        };
        assert!(!info.is_nvidia);
    }
}
