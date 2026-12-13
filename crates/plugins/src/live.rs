//! Language-independent IPC for an explicitly started live panel.
use crate::{PlatformError, PluginManifest, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const PROTOCOL_VERSION: u32 = 1;
pub const WINDOW_PROTOCOL_VERSION: u32 = 2;
pub const MAX_WINDOW_SAMPLES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalStream {
    Raw,
    Filtered,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowRequest {
    pub streams: Vec<SignalStream>,
    pub channel_ids: Vec<String>,
}

impl WindowRequest {
    pub fn valid(&self) -> bool {
        (1..=2).contains(&self.streams.len())
            && (1..=2).contains(&self.channel_ids.len())
            && self.streams.iter().collect::<HashSet<_>>().len() == self.streams.len()
            && self.channel_ids.iter().collect::<HashSet<_>>().len() == self.channel_ids.len()
            && self
                .channel_ids
                .iter()
                .all(|id| !id.is_empty() && valid_text(id, 64))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowInput {
    #[serde(flatten)]
    pub request: WindowRequest,
    pub units: Vec<Option<String>>,
    pub sample_rate_hz: f64,
    pub window_samples: usize,
    pub hop_samples: usize,
    pub dsp_version: u32,
    pub windowing_version: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WindowReason {
    MissingSample,
    TimestampMismatch,
    SegmentBreak,
    FilterWarmup,
    LowQuality,
    InvalidSample,
    InsufficientData,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowIssue {
    pub channel_id: String,
    pub reason: WindowReason,
}

#[derive(Debug, Clone)]
pub enum WindowData {
    Signal {
        segment_ids: Vec<u64>,
        raw: Option<Vec<Vec<f64>>>,
        filtered: Option<Vec<Vec<f64>>>,
    },
    Rejected(Vec<WindowIssue>),
}

#[derive(Debug, Clone)]
pub struct WindowFrame {
    pub frame: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub data: WindowData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    Features,
    Quality,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInput {
    pub format: String,
    #[serde(flatten)]
    pub window: WindowRequest,
    #[serde(default)]
    pub markers_required: bool,
    pub sample_rate_hz: Option<f64>,
    pub model: Option<SessionModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionModel {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_windows: Option<SessionInput>,
}

pub(crate) fn validate_manifest(manifest: &PluginManifest) -> Result<()> {
    let bad = PlatformError::Manifest;
    let capability = manifest
        .capability
        .as_ref()
        .ok_or_else(|| bad("schema_version 2 requires a capability".into()))?;
    if capability.kind == "session_analysis" {
        if manifest.api_version == 0
            && manifest.protocol_version.is_none()
            && capability.inputs.is_empty()
            && capability.window.is_none()
            && capability.session_windows.as_ref().is_some_and(|input| {
                input.format == "session_windows_v1"
                    && input.window.valid()
                    && input
                        .sample_rate_hz
                        .is_none_or(|rate| rate.is_finite() && rate > 0.)
            })
        {
            return Ok(());
        }
        return Err(bad(
            "session_analysis requires valid session_windows_v1 input".into(),
        ));
    }
    if capability.kind != "live_panel" {
        return Err(bad(format!(
            "incompatible capability {:?}",
            capability.kind
        )));
    }
    let valid = match manifest.protocol_version {
        Some(PROTOCOL_VERSION) => {
            capability.inputs == [Input::Features] && capability.window.is_none()
        }
        Some(WINDOW_PROTOCOL_VERSION) => {
            capability.inputs.is_empty()
                && capability.window.as_ref().is_some_and(WindowRequest::valid)
        }
        version => {
            return Err(bad(format!(
                "incompatible protocol_version {version:?}; expected 1 or 2"
            )))
        }
    };
    if manifest.api_version != 0 || !valid || capability.session_windows.is_some() {
        return Err(bad(
            "live_panel has invalid input requirements for the requested IPC version".into(),
        ));
    }
    Ok(())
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
pub(crate) mod process;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use process::{LiveRun, Status};
