use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};
use tokio::net::TcpStream;
use tracing::{info, warn};

use super::DiscoveredDevice;

pub const DEFAULT_REMOTE_PORT: u16 = 4747;
pub const DEFAULT_LOCAL_USB_PORT: u16 = 4747;

/// Cleans up `adb forward` on drop so we don't leave ghost port forwards lying around.
pub struct UsbForwardGuard {
    serial: String,
    local_port: u16,
}

impl Drop for UsbForwardGuard {
    fn drop(&mut self) {
        let _ = Command::new("adb")
            .args([
                "-s",
                &self.serial,
                "forward",
                "--remove",
                &format!("tcp:{}", self.local_port),
            ])
            .output();
    }
}

pub fn list_usb_devices() -> Result<Vec<DiscoveredDevice>> {
    let out = Command::new("adb")
        .args(["devices", "-l"])
        .output()
        .context("failed to run `adb devices -l` (is android-tools / adb installed?)")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("`adb devices -l` failed: {stderr}");
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut devices = Vec::new();
    for line in stdout.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        let mut model = None;
        for token in parts {
            if let Some(m) = token.strip_prefix("model:") {
                model = Some(m.replace('_', " "));
            }
        }
        devices.push(DiscoveredDevice::Usb {
            serial: serial.to_string(),
            model,
            state: state.to_string(),
        });
    }
    Ok(devices)
}

pub async fn connect_usb(
    serial: Option<&str>,
    local_port: u16,
    remote_port: u16,
    auto_launch: bool,
) -> Result<(TcpStream, UsbForwardGuard, String)> {
    let target_serial = match serial {
        Some(s) => s.to_string(),
        None => {
            let devs = list_usb_devices()?;
            devs.into_iter()
                .find_map(|d| match d {
                    DiscoveredDevice::Usb { serial, state, .. } if state == "device" => Some(serial),
                    _ => None,
                })
                .ok_or_else(|| anyhow!("no authorized USB Android device found via adb"))?
        }
    };

    let fwd_status = Command::new("adb")
        .args([
            "-s",
            &target_serial,
            "forward",
            &format!("tcp:{local_port}"),
            &format!("tcp:{remote_port}"),
        ])
        .output()
        .context("failed to execute `adb forward`")?;

    if !fwd_status.status.success() {
        let stderr = String::from_utf8_lossy(&fwd_status.stderr);
        bail!("adb forward failed for {target_serial}: {stderr}");
    }

    let guard = UsbForwardGuard {
        serial: target_serial.clone(),
        local_port,
    };

    if auto_launch {
        let _ = Command::new("adb")
            .args([
                "-s",
                &target_serial,
                "shell",
                "am",
                "start",
                "-n",
                "com.awb.webcam/.ui.MainActivity",
            ])
            .output();
    }

    info!(serial = %target_serial, local_port, remote_port, "connecting via adb forward");

    let addr = format!("127.0.0.1:{local_port}");
    let mut last_err = None;
    for attempt in 0..5 {
        match TcpStream::connect(&addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok((stream, guard, target_serial));
            }
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
    }

    warn!(serial = %target_serial, "could not reach AWB app on forwarded port");
    Err(anyhow!(
        "failed to connect to {addr} (is the Android Webcam Bridge app running on the phone?): {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}
