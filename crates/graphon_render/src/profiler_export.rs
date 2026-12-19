//! Source-frame facts only. GPU durations come from the originating resolved
//! query pairs, never from the most recently displayed UI timings.
use crate::render_graph::PassKey;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Debug)]
pub struct ResolvedProfilerGpu {
    pub stream_id: u64,
    pub frame_index: u64,
    pub passes: Arc<[(PassKey, Option<f32>)]>,
}

pub(crate) fn new_stream_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// CPU-known dispatch/eligibility facts. Path limits are per eligible receiver,
/// not measured ray counts; neither sky pixels nor early exits are estimated.
#[derive(Clone, Copy, Debug, Default)]
pub struct WebRayContext {
    pub mode: &'static str,
    pub path: &'static str,
    pub backend: &'static str,
    pub fallback: &'static str,
    pub audit: &'static str,
    pub audit_capture: &'static str,
    pub profile_requested: bool,
    pub proxy_breakdown: bool,
    pub timestamp_requested: bool,
    pub timestamp_supported: bool,
    pub timestamp_status: &'static str,
    pub adaptive_requested: bool,
    pub adaptive_active: bool,
    pub reuse_requested: bool,
    pub reuse_active: bool,
    /// Previous transport bank was permitted by the CPU validity gate.
    pub history_valid: bool,
    pub temporal_enabled: bool,
    pub accumulation_enabled: bool,
    pub denoise_enabled: bool,
    pub viewport: [u32; 2],
    pub trace_size: [u32; 2],
    pub paths_min: u32,
    pub paths_max: u32,
    pub max_closest_per_path: u32,
    pub native_instances: u32,
}

pub(crate) fn audit_page_from_env() -> &'static str {
    if std::env::var("GRAPHON_TRANSPORT_DIAGNOSTICS").as_deref() != Ok("1") {
        return "off";
    }
    match std::env::var("GRAPHON_PATH_AUDIT").as_deref() {
        Ok("work") => "work",
        Ok("rays") => "rays",
        Ok("proxy") => "proxy",
        _ => "off",
    }
}
