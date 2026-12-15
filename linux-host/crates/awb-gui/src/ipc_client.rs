use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use awb_protocol::{CapabilitiesMsg, ControlCommand, IdleSceneConfig, MirrorMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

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
struct RpcRequest {
    jsonrpc: String,
    id: u64,
    method: String,
    params: Value,
}

#[derive(Debug, Clone, Deserialize)]
struct RpcResponse {
    result: Option<Value>,
    error: Option<RpcError>,
}

#[derive(Debug, Clone, Deserialize)]
struct RpcError {
    code: i32,
    message: String,
}

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveredDevice {
    Usb {
        serial: String,
        model: Option<String>,
        state: String,
    },
    Wifi {
        name: String,
        host: String,
        port: u16,
    },
}

#[derive(Debug, Clone, Deserialize)]
struct DevicesResult {
    devices: Vec<DiscoveredDevice>,
}

pub fn rpc_call(method: &str, params: Value) -> Result<Value> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .with_context(|| format!("daemon not running at {}", path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let req = RpcRequest {
        jsonrpc: "2.0".to_string(),
        id: 1,
        method: method.to_string(),
        params,
    };
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line)?;
    if resp_line.is_empty() {
        return Err(anyhow!("daemon closed IPC connection"));
    }
    let resp: RpcResponse = serde_json::from_str(&resp_line)?;
    if let Some(err) = resp.error {
        return Err(anyhow!("RPC ({}): {}", err.code, err.message));
    }
    Ok(resp.result.unwrap_or(Value::Null))
}

pub fn get_status() -> Result<DaemonStatus> {
    let v = rpc_call("status", json!({}))?;
    Ok(serde_json::from_value(v)?)
}

pub fn list_devices() -> Result<Vec<DiscoveredDevice>> {
    let v = rpc_call("list_devices", json!({}))?;
    let res: DevicesResult = serde_json::from_value(v)?;
    Ok(res.devices)
}

pub fn connect(mode: &str, target: Option<String>, pin: Option<String>) -> Result<()> {
    rpc_call(
        "connect",
        json!({
            "mode": mode,
            "target": target,
            "pin": pin,
            "auto_launch": true,
        }),
    )?;
    Ok(())
}

pub fn disconnect() -> Result<()> {
    rpc_call("disconnect", json!({}))?;
    Ok(())
}

pub fn send_control(command: ControlCommand) -> Result<()> {
    rpc_call("control", json!({ "command": command }))?;
    Ok(())
}

pub fn get_idle_scene() -> Result<IdleSceneConfig> {
    let v = rpc_call("get_idle_scene", json!({}))?;
    Ok(serde_json::from_value(v)?)
}

pub fn set_idle_scene(cfg: &IdleSceneConfig) -> Result<()> {
    rpc_call("set_idle_scene", serde_json::to_value(cfg)?)?;
    Ok(())
}

pub fn shutdown_daemon() -> Result<()> {
    rpc_call("shutdown", json!({}))?;
    Ok(())
}

pub fn spawn_daemon(backend: &str, v4l2_device: &str) -> Result<()> {
    let awb_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("awb")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("awb"));

    Command::new(&awb_bin)
        .args(["daemon", "--backend", backend, "--v4l2", v4l2_device])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to launch `{}`", awb_bin.display()))?;
    Ok(())
}

pub fn load_local_idle_scene() -> IdleSceneConfig {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(dir) = config_dir {
        let path = dir.join("awb").join("idle_scene.json");
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(cfg) = serde_json::from_slice::<IdleSceneConfig>(&bytes) {
                return cfg;
            }
        }
    }
    IdleSceneConfig::default()
}
