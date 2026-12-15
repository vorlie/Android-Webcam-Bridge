pub mod auth;
pub mod frame;
pub mod messages;

pub use auth::{compute_auth_tag, verify_auth_tag};
pub use frame::{
    read_packet_async, write_packet_async, FrameHeader, MsgType, Packet, ProtocolError,
    FLAG_CODEC_CONFIG, FLAG_KEYFRAME, HEADER_LEN, MAX_PAYLOAD_LEN, PROTOCOL_MAGIC,
    PROTOCOL_VERSION,
};
pub use messages::{
    AuthMsg, CameraFacing, CameraInfo, CapabilitiesMsg, ControlCommand, ControlRequest,
    ControlResponse, FocusMode, HeartbeatMsg, HelloMsg, IdleFit, IdleSceneConfig, MirrorMode,
    Resolution, TextPosition, VideoConfigMsg,
};
