pub mod daemon;
pub mod ipc;
pub mod sink;
pub mod transport;
pub mod video;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use awb_protocol::{ControlCommand, FocusMode, MirrorMode};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use tracing_subscriber::EnvFilter;

use crate::daemon::{ensure_valid_port, run_daemon, DaemonConfig, InitialTarget};
use crate::ipc::{rpc_call, ConnectParams, ControlParams, DaemonStatus, IdleImageParams};
use crate::sink::v4l2::print_setup_instructions;
use crate::sink::BackendKind;
use crate::transport::usb::list_usb_devices;
use crate::transport::wifi::discover_wifi_devices;
use crate::transport::DiscoveredDevice;

#[derive(Parser)]
#[command(name = "awb", version, about = "Android Webcam Bridge for Linux")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the virtual camera daemon (PipeWire and/or v4l2loopback)
    Daemon {
        #[arg(long, value_enum, default_value_t = BackendKind::Pipewire)]
        backend: BackendKind,
        #[arg(long, default_value = "/dev/video10")]
        v4l2: PathBuf,
        /// Connect automatically to first available USB or Wi-Fi device
        #[arg(long)]
        auto: bool,
        /// Connect via USB ADB on startup (optionally specify ADB serial)
        #[arg(long)]
        usb: bool,
        #[arg(long)]
        serial: Option<String>,
        /// Connect via Wi-Fi host[:port] on startup
        #[arg(long)]
        wifi: Option<String>,
        /// 6-digit pairing PIN for Wi-Fi authentication
        #[arg(long)]
        pin: Option<String>,
        /// Auto-launch the Android app via adb when connecting over USB
        #[arg(long, default_value_t = true)]
        auto_launch: bool,
        /// Output an animated SMPTE test pattern instead of connecting to a phone
        #[arg(long)]
        test_pattern: bool,
        /// Custom PNG/JPEG/WebP/BMP image to show when disconnected (defaults to ~/.config/awb/idle.* or color bars)
        #[arg(long)]
        idle_image: Option<PathBuf>,
        #[arg(long, default_value_t = 1280)]
        width: u32,
        #[arg(long, default_value_t = 720)]
        height: u32,
        #[arg(long, default_value_t = 30)]
        fps: u32,
    },
    /// Set or clear the idle/disconnected image on a running daemon
    IdleImage {
        /// Path to PNG/JPEG/WebP/BMP image
        path: Option<PathBuf>,
        /// Reset back to default SMPTE color bars
        #[arg(long)]
        clear: bool,
    },
    /// Discover USB (ADB) and Wi-Fi (mDNS) Android devices
    Devices {
        #[arg(long, default_value_t = 2)]
        timeout_secs: u64,
    },
    /// Connect the running daemon to a phone
    Connect {
        #[command(subcommand)]
        target: ConnectTarget,
    },
    /// Disconnect the active phone (keeps virtual camera alive)
    Disconnect,
    /// Show daemon status, stream metrics, and device telemetry
    Status,
    /// Stop the running daemon
    Stop,
    /// Print instructions to install/load v4l2loopback on Arch Linux
    SetupV4l2,
    /// Control the connected Android camera
    Cam {
        #[command(subcommand)]
        action: CamAction,
    },
}

#[derive(Subcommand)]
enum ConnectTarget {
    Usb {
        #[arg(long)]
        serial: Option<String>,
        #[arg(long, default_value_t = true)]
        auto_launch: bool,
    },
    Wifi {
        /// host or host:port (defaults to port 4747)
        addr: String,
        #[arg(long)]
        pin: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum FocusArg {
    Auto,
    Manual,
}

#[derive(Clone, Copy, ValueEnum)]
enum MirrorArg {
    None,
    Horizontal,
    Vertical,
    Both,
}

#[derive(Subcommand)]
enum CamAction {
    /// Switch active camera ID (see `awb cam caps`)
    Switch { camera_id: String },
    /// Set zoom ratio (e.g. 1.0, 2.5)
    Zoom { ratio: f32 },
    /// Toggle rear torch/flashlight
    Torch { state: OnOff },
    /// Set exposure compensation index
    Exposure { ev_index: i32 },
    /// Set focus mode (auto or manual with optional distance 0.0..1.0)
    Focus {
        mode: FocusArg,
        #[arg(long)]
        distance: Option<f32>,
    },
    /// Rotate output on Linux host (0, 90, 180, 270)
    Rotate { degrees: u16 },
    /// Mirror output on Linux host
    Mirror { mode: MirrorArg },
    /// Change camera resolution (and optionally FPS)
    Res {
        width: u32,
        height: u32,
        #[arg(long)]
        fps: Option<u32>,
    },
    /// Pause or resume video streaming
    Pause { state: OnOff },
    /// Request an immediate H.264 IDR keyframe
    Keyframe,
    /// Print camera capabilities reported by the phone
    Caps,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Daemon {
            backend,
            v4l2,
            auto,
            usb,
            serial,
            wifi,
            pin,
            auto_launch,
            test_pattern,
            idle_image,
            width,
            height,
            fps,
        } => {
            let initial_target = if let Some(addr) = wifi {
                InitialTarget::Wifi {
                    addr: ensure_valid_port(&addr)?,
                }
            } else if usb || serial.is_some() {
                InitialTarget::Usb { serial }
            } else if auto {
                InitialTarget::Auto
            } else {
                InitialTarget::None
            };

            run_daemon(DaemonConfig {
                backend,
                v4l2_device: v4l2,
                width,
                height,
                fps,
                test_pattern,
                initial_target,
                pin,
                auto_launch,
                idle_image,
            })
            .await?;
        }
        Commands::IdleImage { path, clear } => {
            let target_path = if clear {
                None
            } else {
                let p = path.ok_or_else(|| {
                    anyhow::anyhow!("provide an image path or pass --clear to reset to color bars")
                })?;
                let abs = std::fs::canonicalize(&p).unwrap_or(p);
                Some(abs.to_string_lossy().into_owned())
            };
            rpc_call(
                "set_idle_image",
                serde_json::to_value(IdleImageParams { path: target_path })?,
            )
            .await?;
            println!("Idle image updated.");
        }
        Commands::Devices { timeout_secs } => {
            let usb = list_usb_devices().unwrap_or_default();
            let wifi = discover_wifi_devices(Duration::from_secs(timeout_secs)).unwrap_or_default();
            if usb.is_empty() && wifi.is_empty() {
                println!("No USB (ADB) or Wi-Fi (_awb._tcp) devices found.");
            } else {
                for dev in usb.into_iter().chain(wifi.into_iter()) {
                    match dev {
                        DiscoveredDevice::Usb {
                            serial,
                            model,
                            state,
                        } => {
                            println!(
                                "USB   serial={serial} state={state} model={}",
                                model.unwrap_or_else(|| "unknown".into())
                            );
                        }
                        DiscoveredDevice::Wifi { name, host, port } => {
                            println!("WIFI  name={name} addr={host}:{port}");
                        }
                    }
                }
            }
        }
        Commands::Connect { target } => {
            let params = match target {
                ConnectTarget::Usb {
                    serial,
                    auto_launch,
                } => ConnectParams {
                    mode: "usb".to_string(),
                    target: serial,
                    pin: None,
                    auto_launch,
                },
                ConnectTarget::Wifi { addr, pin } => ConnectParams {
                    mode: "wifi".to_string(),
                    target: Some(ensure_valid_port(&addr)?),
                    pin,
                    auto_launch: false,
                },
            };
            rpc_call("connect", serde_json::to_value(params)?).await?;
            println!("Connected.");
        }
        Commands::Disconnect => {
            rpc_call("disconnect", json!({})).await?;
            println!("Disconnected.");
        }
        Commands::Status => {
            let val = rpc_call("status", json!({})).await?;
            let st: DaemonStatus = serde_json::from_value(val)?;
            println!(
                "Connected: {} | Backend: {} | Mode: {}",
                st.connected,
                st.backend,
                if st.test_pattern {
                    "test-pattern"
                } else {
                    st.transport.as_deref().unwrap_or("idle")
                }
            );
            if let Some(name) = st.device_name {
                println!("Device:    {name}");
            }
            println!(
                "Video:     {}x{} @ {:.1} fps ({} kbps) | rot={}° mirror={:?} paused={}",
                st.width, st.height, st.fps, st.bitrate_kbps, st.rotation, st.mirror, st.paused
            );
            if st.battery_pct.is_some() || st.temp_c.is_some() {
                println!(
                    "Telemetry: battery={}% temp={:.1}°C dropped={}",
                    st.battery_pct.map(|b| b.to_string()).unwrap_or_else(|| "?".into()),
                    st.temp_c.unwrap_or(0.0),
                    st.dropped_frames
                );
            }
        }
        Commands::Stop => {
            rpc_call("shutdown", json!({})).await?;
            println!("Daemon stopped.");
        }
        Commands::SetupV4l2 => {
            print_setup_instructions();
        }
        Commands::Cam { action } => match action {
            CamAction::Caps => {
                let val = rpc_call("capabilities", json!({})).await?;
                println!("{}", serde_json::to_string_pretty(&val)?);
            }
            other => {
                let command = match other {
                    CamAction::Switch { camera_id } => ControlCommand::SwitchCamera { camera_id },
                    CamAction::Zoom { ratio } => ControlCommand::SetZoom { ratio },
                    CamAction::Torch { state } => ControlCommand::SetTorch {
                        enabled: matches!(state, OnOff::On),
                    },
                    CamAction::Exposure { ev_index } => ControlCommand::SetExposure { ev_index },
                    CamAction::Focus { mode, distance } => ControlCommand::SetFocus {
                        mode: match mode {
                            FocusArg::Auto => FocusMode::Auto,
                            FocusArg::Manual => FocusMode::Manual,
                        },
                        distance,
                    },
                    CamAction::Rotate { degrees } => ControlCommand::SetRotation { degrees },
                    CamAction::Mirror { mode } => ControlCommand::SetMirror {
                        mode: match mode {
                            MirrorArg::None => MirrorMode::None,
                            MirrorArg::Horizontal => MirrorMode::Horizontal,
                            MirrorArg::Vertical => MirrorMode::Vertical,
                            MirrorArg::Both => MirrorMode::Both,
                        },
                    },
                    CamAction::Res { width, height, fps } => ControlCommand::SetVideo {
                        width,
                        height,
                        fps: fps.unwrap_or(30),
                        bitrate_bps: None,
                    },
                    CamAction::Pause { state } => ControlCommand::SetPaused {
                        paused: matches!(state, OnOff::On),
                    },
                    CamAction::Keyframe => ControlCommand::RequestKeyframe {},
                    CamAction::Caps => unreachable!(),
                };
                rpc_call("control", serde_json::to_value(ControlParams { command })?).await?;
                println!("OK");
            }
        },
    }

    Ok(())
}
