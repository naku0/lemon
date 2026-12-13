//! Language-independent IPC for an explicitly started live panel.
use crate::{PlatformError, PluginManifest, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    Features,
    Quality,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub kind: String,
    pub inputs: Vec<Input>,
}

pub(crate) fn validate_manifest(manifest: &PluginManifest) -> Result<()> {
    let bad = |message| PlatformError::Manifest(message);
    if manifest.protocol_version != Some(PROTOCOL_VERSION) {
        return Err(bad(format!(
            "incompatible protocol_version {:?}; expected {PROTOCOL_VERSION}",
            manifest.protocol_version
        )));
    }
    let capability = manifest
        .capability
        .as_ref()
        .ok_or_else(|| bad("schema_version 2 requires a capability".into()))?;
    if capability.kind != "live_panel" {
        return Err(bad(format!(
            "incompatible capability {:?}",
            capability.kind
        )));
    }
    if manifest.api_version != 0 || !valid_inputs(&capability.inputs) {
        return Err(bad(
            "live_panel requires features input and no v1 api_version".into(),
        ));
    }
    Ok(())
}

fn valid_inputs(inputs: &[Input]) -> bool {
    inputs == [Input::Features]
        && inputs.len() <= 2
        && inputs.iter().collect::<HashSet<_>>().len() == inputs.len()
}

#[derive(Debug, Clone)]
pub struct Metric {
    pub channel_id: String,
    pub band: String,
    pub low_hz: f64,
    pub high_hz: f64,
    pub value: f64,
}
#[derive(Debug, Clone)]
pub struct Features {
    pub frame: u64,
    pub time_ns: u64,
    pub metrics: Vec<Metric>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Discontinuity {
    pub source_lost_samples: u64,
    pub bridge_dropped_blocks: u64,
    pub plugin_dropped_frames: u64,
}
#[derive(Debug, Clone)]
pub struct Panel {
    pub frame: u64,
    pub time_ns: u64,
    pub text: String,
    pub received_at: std::time::Instant,
}
fn valid_text(value: &str, max: usize) -> bool {
    value.chars().count() <= max && !value.chars().any(char::is_control)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "live_process.rs"]
mod process;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use process::{LiveRun, Status};
