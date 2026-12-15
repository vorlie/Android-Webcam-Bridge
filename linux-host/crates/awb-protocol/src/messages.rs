use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloMsg {
    pub protocol_version: u8,
    pub device_name: String,
    pub auth_required: bool,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthMsg {
    pub tag: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CameraFacing {
    Back,
    Front,
    External,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CameraInfo {
    pub id: String,
    pub facing: CameraFacing,
    pub sensor_orientation: u16,
    pub resolutions: Vec<Resolution>,
    pub fps_ranges: Vec<[u32; 2]>,
    pub min_zoom: f32,
    pub max_zoom: f32,
    pub has_flash: bool,
    pub exposure_range: [i32; 2],
    pub supports_manual_focus: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapabilitiesMsg {
    pub cameras: Vec<CameraInfo>,
    pub active_camera_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FocusMode {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MirrorMode {
    #[default]
    None,
    Horizontal,
    Vertical,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlCommand {
    SwitchCamera {
        camera_id: String,
    },
    SetVideo {
        width: u32,
        height: u32,
        fps: u32,
        #[serde(default)]
        bitrate_bps: Option<u32>,
    },
    SetZoom {
        ratio: f32,
    },
    SetTorch {
        enabled: bool,
    },
    SetExposure {
        ev_index: i32,
    },
    SetFocus {
        mode: FocusMode,
        #[serde(default)]
        distance: Option<f32>,
    },
    SetRotation {
        degrees: u16,
    },
    SetMirror {
        mode: MirrorMode,
    },
    SetPaused {
        paused: bool,
    },
    RequestKeyframe {},
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ControlRequest {
    pub id: u64,
    pub command: ControlCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoConfigMsg {
    pub camera_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sensor_orientation: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HeartbeatMsg {
    pub battery_pct: Option<u8>,
    pub temp_c: Option<f32>,
    pub dropped_frames: u64,
}
