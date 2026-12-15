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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum IdleFit {
    #[default]
    Contain,
    Cover,
    Center,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextPosition {
    Top,
    Center,
    #[default]
    Bottom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct IdleSceneConfig {
    pub enabled: bool,
    pub media_path: Option<String>,
    pub fit: IdleFit,
    pub media_scale: f32,
    pub bg_color: [u8; 3],
    pub bg_gradient_end: Option<[u8; 3]>,
    pub text: String,
    pub text_color: [u8; 3],
    pub text_size: f32,
    pub text_position: TextPosition,
    pub show_when_paused: bool,
}

impl Default for IdleSceneConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            media_path: None,
            fit: IdleFit::Contain,
            media_scale: 1.0,
            bg_color: [17, 17, 27],
            bg_gradient_end: Some([30, 30, 46]),
            text: String::new(),
            text_color: [255, 255, 255],
            text_size: 48.0,
            text_position: TextPosition::Bottom,
            show_when_paused: true,
        }
    }
}
