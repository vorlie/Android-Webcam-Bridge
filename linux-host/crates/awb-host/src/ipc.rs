use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use awb_protocol::{CapabilitiesMsg, ControlCommand, MirrorMode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::transport::DiscoveredDevice;

pub fn socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("awb.sock");
        }
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/awb-{uid}.sock"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

impl RpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectParams {
    pub mode: String, // "usb" | "wifi"
    pub target: Option<String>,
    pub pin: Option<String>,
    #[serde(default)]
    pub auto_launch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub connected: bool,
    pub test_pattern: bool,
    pub backend: String,
    pub transport: Option<String>,
    pub device_name: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub rotation: u16,
    pub mirror: MirrorMode,
    pub paused: bool,
    pub battery_pct: Option<u8>,
    pub temp_c: Option<f32>,
    pub dropped_frames: u64,
    pub capabilities: Option<CapabilitiesMsg>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicesResult {
    pub devices: Vec<DiscoveredDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlParams {
    pub command: ControlCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdleImageParams {
    pub path: Option<String>,
}

pub async fn rpc_call(method: &str, params: Value) -> Result<Value> {
    let path = socket_path();
    let stream = UnixStream::connect(&path).await.with_context(|| {
        format!(
            "could not connect to awb daemon at {} (is `awb daemon` running?)",
            path.display()
        )
    })?;

    let (reader, mut writer) = stream.into_split();
    let req = RpcRequest {
        jsonrpc: "2.0".to_string(),
        id: 1,
        method: method.to_string(),
        params,
    };
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;

    let mut buf_reader = BufReader::new(reader);
    let mut resp_line = String::new();
    buf_reader.read_line(&mut resp_line).await?;
    if resp_line.is_empty() {
        return Err(anyhow!("daemon closed IPC connection without response"));
    }
    let resp: RpcResponse = serde_json::from_str(&resp_line)?;
    if let Some(err) = resp.error {
        return Err(anyhow!("RPC error ({}): {}", err.code, err.message));
    }
    Ok(resp.result.unwrap_or(Value::Null))
}
