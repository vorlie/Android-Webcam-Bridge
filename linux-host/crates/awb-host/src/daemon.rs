use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use awb_protocol::{
    compute_auth_tag, read_packet_async, write_packet_async, AuthMsg, CapabilitiesMsg,
    ControlCommand, ControlRequest, ControlResponse, HeartbeatMsg, HelloMsg, IdleSceneConfig,
    MirrorMode, MsgType, Packet, VideoConfigMsg, FLAG_CODEC_CONFIG,
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, warn};

use crate::ipc::{
    socket_path, ConnectParams, ControlParams, DaemonStatus, IdleImageParams, RpcRequest,
    RpcResponse,
};
use crate::sink::pipewire::PipeWireSink;
use crate::sink::v4l2::V4l2Sink;
use crate::sink::{BackendKind, MultiSink, VideoSink};
use crate::transport::usb::{
    connect_usb, list_usb_devices, DEFAULT_LOCAL_USB_PORT, DEFAULT_REMOTE_PORT,
};
use crate::transport::wifi::{connect_wifi, discover_wifi_devices};
use crate::video::decoder::{DecodeOutcome, H264Decoder};
use crate::video::idle::{
    compile_idle_scene, load_saved_scene, save_scene, CompiledIdleScene,
};
use crate::video::process::{transform_i420, TestPatternGenerator};
use crate::video::{I420Frame, Rotation};

#[derive(Debug, Clone)]
pub enum InitialTarget {
    None,
    Auto,
    Usb { serial: Option<String> },
    Wifi { addr: String },
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub backend: BackendKind,
    pub v4l2_device: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub test_pattern: bool,
    pub initial_target: InitialTarget,
    pub pin: Option<String>,
    pub auto_launch: bool,
    pub idle_image: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct SharedState {
    connected: bool,
    test_pattern: bool,
    backend: String,
    transport: Option<String>,
    device_name: Option<String>,
    width: u32,
    height: u32,
    fps: f32,
    bitrate_kbps: u32,
    rotation: Rotation,
    mirror: MirrorMode,
    paused: bool,
    battery_pct: Option<u8>,
    temp_c: Option<f32>,
    dropped_frames: u64,
    capabilities: Option<CapabilitiesMsg>,
    idle_scene_cfg: IdleSceneConfig,
    compiled_idle: Option<Arc<CompiledIdleScene>>,
}

enum DaemonCmd {
    Connect(ConnectParams, oneshot::Sender<Result<()>>),
    Disconnect(oneshot::Sender<Result<()>>),
    Control(ControlCommand, oneshot::Sender<Result<()>>),
    SetIdleScene(IdleSceneConfig, oneshot::Sender<Result<()>>),
    SetIdleImage(Option<PathBuf>, oneshot::Sender<Result<()>>),
    Shutdown,
}

fn load_initial_idle_scene(
    explicit: Option<&std::path::Path>,
    width: u32,
    height: u32,
) -> Result<(IdleSceneConfig, Option<Arc<CompiledIdleScene>>)> {
    let mut cfg = load_saved_scene().unwrap_or_default();

    if let Some(path) = explicit {
        cfg.enabled = true;
        cfg.media_path = Some(path.to_string_lossy().into_owned());
    } else if !cfg.enabled && cfg.media_path.is_none() {
        let config_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        if let Some(dir) = config_dir {
            let awb_dir = dir.join("awb");
            for ext in ["png", "jpg", "jpeg", "webp", "bmp", "gif"] {
                let candidate = awb_dir.join(format!("idle.{ext}"));
                if candidate.is_file() {
                    cfg.enabled = true;
                    cfg.media_path = Some(candidate.to_string_lossy().into_owned());
                    break;
                }
            }
        }
    }

    if cfg.enabled {
        match compile_idle_scene(&cfg, width, height) {
            Ok(compiled) => {
                info!(
                    frames = compiled.frames.len(),
                    width = compiled.width,
                    height = compiled.height,
                    "loaded custom idle scene"
                );
                return Ok((cfg, Some(Arc::new(compiled))));
            }
            Err(e) => {
                if explicit.is_some() {
                    return Err(e);
                }
                warn!(error = %e, "failed to compile saved idle scene, falling back to color bars");
                cfg.enabled = false;
            }
        }
    }

    Ok((cfg, None))
}

pub async fn run_daemon(cfg: DaemonConfig) -> Result<()> {
    let mut sinks: Vec<Box<dyn VideoSink>> = Vec::new();
    match cfg.backend {
        BackendKind::Pipewire => {
            sinks.push(Box::new(PipeWireSink::start(cfg.width, cfg.height, cfg.fps)?));
        }
        BackendKind::V4l2 => {
            sinks.push(Box::new(V4l2Sink::open(&cfg.v4l2_device)?));
        }
        BackendKind::Both => {
            sinks.push(Box::new(PipeWireSink::start(cfg.width, cfg.height, cfg.fps)?));
            sinks.push(Box::new(V4l2Sink::open(&cfg.v4l2_device)?));
        }
    }
    let mut multi_sink = MultiSink::new(sinks);
    let (initial_cfg, initial_compiled) =
        load_initial_idle_scene(cfg.idle_image.as_deref(), cfg.width, cfg.height)?;

    let state = Arc::new(Mutex::new(SharedState {
        connected: false,
        test_pattern: cfg.test_pattern,
        backend: cfg.backend.to_string(),
        transport: None,
        device_name: None,
        width: cfg.width,
        height: cfg.height,
        fps: 0.0,
        bitrate_kbps: 0,
        rotation: Rotation::Deg0,
        mirror: MirrorMode::None,
        paused: false,
        battery_pct: None,
        temp_c: None,
        dropped_frames: 0,
        capabilities: None,
        idle_scene_cfg: initial_cfg,
        compiled_idle: initial_compiled,
    }));

    // Bounded 2-frame channel: drop stale frames instead of building up a 5-second Discord delay
    let (frame_tx, mut frame_rx) = mpsc::channel::<I420Frame>(2);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<DaemonCmd>(32);

    // Spawn IPC server
    let ipc_path = socket_path();
    if ipc_path.exists() {
        let _ = std::fs::remove_file(&ipc_path);
    }
    let listener = UnixListener::bind(&ipc_path)
        .with_context(|| format!("failed to bind IPC socket {}", ipc_path.display()))?;
    info!(socket = %ipc_path.display(), "IPC server listening");

    let ipc_state = Arc::clone(&state);
    let ipc_cmd_tx = cmd_tx.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let st = Arc::clone(&ipc_state);
                    let tx = ipc_cmd_tx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_ipc_client(stream, st, tx).await {
                            debug!(error = %e, "IPC client ended");
                        }
                    });
                }
                Err(e) => {
                    warn!(error = %e, "IPC accept error");
                    break;
                }
            }
        }
    });

    // Spawn sink writer task (renders frames, or idle/test pattern when disconnected).
    let sink_state = Arc::clone(&state);
    let sink_fps = cfg.fps.max(1);
    let test_pattern = cfg.test_pattern;
    let sink_handle = tokio::task::spawn_blocking(move || {
        let mut gen = TestPatternGenerator::new();
        let interval = Duration::from_micros((1_000_000 / sink_fps) as u64);
        let mut last_frame_at = Instant::now() - Duration::from_secs(10);
        let mut idle_idx: usize = 0;
        let mut next_idle_delay = Duration::from_millis(250);

        loop {
            if test_pattern {
                let (w, h, rot, mir) = {
                    let s = sink_state.lock().unwrap();
                    (s.width, s.height, s.rotation, s.mirror)
                };
                let raw = gen.next_frame(w, h, true);
                let out = transform_i420(&raw, rot, mir);
                if let Err(e) = multi_sink.push_frame(&out) {
                    error!(error = %e, "sink push_frame failed");
                }
                std::thread::sleep(interval);
                continue;
            }

            match frame_rx.try_recv() {
                Ok(frame) => {
                    if let Err(e) = multi_sink.push_frame(&frame) {
                        error!(error = %e, "sink push_frame failed");
                    }
                    last_frame_at = Instant::now();
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    if last_frame_at.elapsed() >= next_idle_delay {
                        let (connected, paused, w, h, scene_cfg, compiled) = {
                            let s = sink_state.lock().unwrap();
                            (
                                s.connected,
                                s.paused,
                                s.width,
                                s.height,
                                s.idle_scene_cfg.clone(),
                                s.compiled_idle.clone(),
                            )
                        };
                        let show_idle = !connected || (paused && scene_cfg.show_when_paused);
                        if show_idle {
                            if let Some(scene) = compiled {
                                if scene.width != w || scene.height != h {
                                    if let Ok(recompiled) = compile_idle_scene(&scene_cfg, w, h) {
                                        let arc = Arc::new(recompiled);
                                        sink_state.lock().unwrap().compiled_idle = Some(Arc::clone(&arc));
                                        let f = &arc.frames[0];
                                        let _ = multi_sink.push_frame(&f.i420);
                                        next_idle_delay = f.delay;
                                        idle_idx = 1 % arc.frames.len();
                                    }
                                } else if !scene.frames.is_empty() {
                                    let idx = idle_idx % scene.frames.len();
                                    let f = &scene.frames[idx];
                                    let _ = multi_sink.push_frame(&f.i420);
                                    next_idle_delay = f.delay;
                                    idle_idx = (idx + 1) % scene.frames.len();
                                }
                            } else if !connected {
                                let idle = gen.next_frame(w, h, false);
                                let _ = multi_sink.push_frame(&idle);
                                next_idle_delay = Duration::from_millis(250);
                            }
                            last_frame_at = Instant::now();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
    });

    // Queue initial connect if requested
    if !cfg.test_pattern {
        match cfg.initial_target {
            InitialTarget::Usb { serial } => {
                let (tx, _rx) = oneshot::channel();
                let _ = cmd_tx
                    .send(DaemonCmd::Connect(
                        ConnectParams {
                            mode: "usb".to_string(),
                            target: serial,
                            pin: cfg.pin.clone(),
                            auto_launch: cfg.auto_launch,
                        },
                        tx,
                    ))
                    .await;
            }
            InitialTarget::Wifi { addr } => {
                let (tx, _rx) = oneshot::channel();
                let _ = cmd_tx
                    .send(DaemonCmd::Connect(
                        ConnectParams {
                            mode: "wifi".to_string(),
                            target: Some(addr),
                            pin: cfg.pin.clone(),
                            auto_launch: false,
                        },
                        tx,
                    ))
                    .await;
            }
            InitialTarget::Auto => {
                let pin = cfg.pin.clone();
                let auto_launch = cfg.auto_launch;
                let tx_clone = cmd_tx.clone();
                tokio::spawn(async move {
                    if let Ok(devs) = list_usb_devices() {
                        if devs.iter().any(|d| matches!(d, crate::transport::DiscoveredDevice::Usb { state, .. } if state == "device")) {
                            let (tx, _rx) = oneshot::channel();
                            let _ = tx_clone.send(DaemonCmd::Connect(ConnectParams {
                                mode: "usb".to_string(),
                                target: None,
                                pin,
                                auto_launch,
                            }, tx)).await;
                            return;
                        }
                    }
                    if let Ok(wdevs) = discover_wifi_devices(Duration::from_secs(2)) {
                        if let Some(crate::transport::DiscoveredDevice::Wifi { host, port, .. }) = wdevs.into_iter().next() {
                            let (tx, _rx) = oneshot::channel();
                            let _ = tx_clone.send(DaemonCmd::Connect(ConnectParams {
                                mode: "wifi".to_string(),
                                target: Some(format!("{host}:{port}")),
                                pin,
                                auto_launch: false,
                            }, tx)).await;
                        }
                    }
                });
            }
            InitialTarget::None => {}
        }
    }

    // Active session management loop
    let mut session_cancel: Option<oneshot::Sender<()>> = None;
    let mut active_ctrl_tx: Option<mpsc::Sender<(ControlCommand, oneshot::Sender<Result<()>>)>> =
        None;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("received Ctrl+C, shutting down");
                break;
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    DaemonCmd::SetIdleScene(new_cfg, reply) => {
                        let (w, h) = {
                            let s = state.lock().unwrap();
                            (s.width, s.height)
                        };
                        let res = if new_cfg.enabled {
                            match compile_idle_scene(&new_cfg, w, h) {
                                Ok(compiled) => {
                                    info!(frames = compiled.frames.len(), "updated custom idle scene");
                                    let _ = save_scene(&new_cfg);
                                    let mut s = state.lock().unwrap();
                                    s.idle_scene_cfg = new_cfg;
                                    s.compiled_idle = Some(Arc::new(compiled));
                                    Ok(())
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            info!("disabled custom idle scene (using default color bars)");
                            let _ = save_scene(&new_cfg);
                            let mut s = state.lock().unwrap();
                            s.idle_scene_cfg = new_cfg;
                            s.compiled_idle = None;
                            Ok(())
                        };
                        let _ = reply.send(res);
                    }
                    DaemonCmd::SetIdleImage(path_opt, reply) => {
                        let (w, h, mut new_cfg) = {
                            let s = state.lock().unwrap();
                            (s.width, s.height, s.idle_scene_cfg.clone())
                        };
                        match path_opt {
                            Some(path) => {
                                new_cfg.enabled = true;
                                new_cfg.media_path = Some(path.to_string_lossy().into_owned());
                                match compile_idle_scene(&new_cfg, w, h) {
                                    Ok(compiled) => {
                                        info!(path = %path.display(), frames = compiled.frames.len(), "updated idle image");
                                        let _ = save_scene(&new_cfg);
                                        let mut s = state.lock().unwrap();
                                        s.idle_scene_cfg = new_cfg;
                                        s.compiled_idle = Some(Arc::new(compiled));
                                        let _ = reply.send(Ok(()));
                                    }
                                    Err(e) => {
                                        let _ = reply.send(Err(e));
                                    }
                                }
                            }
                            None => {
                                info!("cleared custom idle scene (using default color bars)");
                                new_cfg.enabled = false;
                                new_cfg.media_path = None;
                                let _ = save_scene(&new_cfg);
                                let mut s = state.lock().unwrap();
                                s.idle_scene_cfg = new_cfg;
                                s.compiled_idle = None;
                                let _ = reply.send(Ok(()));
                            }
                        }
                    }
                    DaemonCmd::Shutdown => {
                        info!("received shutdown RPC");
                        break;
                    }
                    DaemonCmd::Disconnect(reply) => {
                        if let Some(cancel) = session_cancel.take() {
                            let _ = cancel.send(());
                        }
                        active_ctrl_tx = None;
                        {
                            let mut s = state.lock().unwrap();
                            s.connected = false;
                            s.transport = None;
                            s.device_name = None;
                            s.fps = 0.0;
                            s.bitrate_kbps = 0;
                            s.capabilities = None;
                        }
                        let _ = reply.send(Ok(()));
                    }
                    DaemonCmd::Control(ctrl_cmd, reply) => {
                        // Apply host-side transforms immediately
                        match &ctrl_cmd {
                            ControlCommand::SetRotation { degrees } => {
                                if let Some(rot) = Rotation::from_degrees(*degrees) {
                                    state.lock().unwrap().rotation = rot;
                                    let _ = reply.send(Ok(()));
                                } else {
                                    let _ = reply.send(Err(anyhow!("rotation must be 0, 90, 180, or 270")));
                                }
                                continue;
                            }
                            ControlCommand::SetMirror { mode } => {
                                state.lock().unwrap().mirror = *mode;
                                let _ = reply.send(Ok(()));
                                continue;
                            }
                            ControlCommand::SetPaused { paused } => {
                                state.lock().unwrap().paused = *paused;
                            }
                            _ => {}
                        }

                        if let Some(ctrl_tx) = &active_ctrl_tx {
                            if ctrl_tx.send((ctrl_cmd, reply)).await.is_err() {
                                // Channel closed; session ended
                            }
                        } else {
                            let _ = reply.send(Err(anyhow!("no phone connected")));
                        }
                    }
                    DaemonCmd::Connect(params, reply) => {
                        if let Some(cancel) = session_cancel.take() {
                            let _ = cancel.send(());
                        }

                        let (cancel_tx, cancel_rx) = oneshot::channel();
                        let (ctrl_tx, ctrl_rx) = mpsc::channel(16);
                        session_cancel = Some(cancel_tx);
                        active_ctrl_tx = Some(ctrl_tx);

                        let st = Arc::clone(&state);
                        let f_tx = frame_tx.clone();
                        tokio::spawn(async move {
                            let res = run_transport_session(params, st.clone(), f_tx, ctrl_rx, cancel_rx, reply).await;
                            if let Err(e) = res {
                                warn!(error = %e, "transport session ended");
                            }
                            let mut s = st.lock().unwrap();
                            s.connected = false;
                            s.transport = None;
                            s.fps = 0.0;
                            s.bitrate_kbps = 0;
                        });
                    }
                }
            }
        }
    }

    if let Some(cancel) = session_cancel.take() {
        let _ = cancel.send(());
    }
    drop(frame_tx);
    let _ = sink_handle.await;
    let _ = std::fs::remove_file(&ipc_path);
    Ok(())
}

async fn run_transport_session(
    params: ConnectParams,
    state: Arc<Mutex<SharedState>>,
    frame_tx: mpsc::Sender<I420Frame>,
    ctrl_rx: mpsc::Receiver<(ControlCommand, oneshot::Sender<Result<()>>)>,
    cancel_rx: oneshot::Receiver<()>,
    connect_reply: oneshot::Sender<Result<()>>,
) -> Result<()> {
    let (_usb_guard, stream, transport_label) = match params.mode.as_str() {
        "usb" => {
            match connect_usb(
                params.target.as_deref(),
                DEFAULT_LOCAL_USB_PORT,
                DEFAULT_REMOTE_PORT,
                params.auto_launch,
            )
            .await
            {
                Ok((stream, guard, serial)) => (Some(guard), stream, format!("usb:{serial}")),
                Err(e) => {
                    let msg = e.to_string();
                    let _ = connect_reply.send(Err(anyhow!(msg.clone())));
                    return Err(anyhow!(msg));
                }
            }
        }
        "wifi" => {
            let addr = match params.target {
                Some(a) => a,
                None => {
                    let e = anyhow!("wifi mode requires target host:port");
                    let _ = connect_reply.send(Err(anyhow!("{e}")));
                    return Err(e);
                }
            };
            match connect_wifi(&addr).await {
                Ok(stream) => (None, stream, format!("wifi:{addr}")),
                Err(e) => {
                    let msg = e.to_string();
                    let _ = connect_reply.send(Err(anyhow!(msg.clone())));
                    return Err(anyhow!(msg));
                }
            }
        }
        other => {
            let e = anyhow!("unknown transport mode `{other}`");
            let _ = connect_reply.send(Err(anyhow!("{e}")));
            return Err(e);
        }
    };

    let res = drive_connected_stream(
        stream,
        &transport_label,
        params.pin.as_deref(),
        state,
        frame_tx,
        ctrl_rx,
        cancel_rx,
        connect_reply,
    )
    .await;

    res
}

#[allow(clippy::too_many_arguments)]
async fn drive_connected_stream(
    mut stream: TcpStream,
    transport_label: &str,
    pin: Option<&str>,
    state: Arc<Mutex<SharedState>>,
    frame_tx: mpsc::Sender<I420Frame>,
    mut ctrl_rx: mpsc::Receiver<(ControlCommand, oneshot::Sender<Result<()>>)>,
    mut cancel_rx: oneshot::Receiver<()>,
    connect_reply: oneshot::Sender<Result<()>>,
) -> Result<()> {
    // 1. Expect Hello
    let hello_pkt = read_packet_async(&mut stream).await?;
    if hello_pkt.msg_type != MsgType::Hello {
        let e = anyhow!("expected Hello packet, got {:?}", hello_pkt.msg_type);
        let _ = connect_reply.send(Err(anyhow!("{e}")));
        return Err(e);
    }
    let hello: HelloMsg = hello_pkt.parse_json()?;
    info!(
        device = %hello.device_name,
        auth_required = hello.auth_required,
        "received Hello from phone"
    );

    // 2. Authenticate
    let tag = if hello.auth_required {
        let Some(p) = pin else {
            let e = anyhow!("phone requires PIN authentication (pass --pin <PIN>)");
            let _ = connect_reply.send(Err(anyhow!("{e}")));
            return Err(e);
        };
        compute_auth_tag(p, &hello.nonce)
    } else {
        String::new()
    };
    let auth_pkt = Packet::json(MsgType::Auth, 0, &AuthMsg { tag })?;
    write_packet_async(&mut stream, &auth_pkt).await?;

    {
        let mut s = state.lock().unwrap();
        s.connected = true;
        s.transport = Some(transport_label.to_string());
        s.device_name = Some(hello.device_name);
    }
    let _ = connect_reply.send(Ok(()));

    let mut decoder = H264Decoder::new()?;
    // Dedicated reader task so tokio::select! timers can't yeet a half-read TCP packet
    let (mut rd, mut wr) = stream.into_split();
    let (pkt_tx, mut pkt_rx) = mpsc::channel(8);
    let reader_task = tokio::spawn(async move {
        loop {
            let res = read_packet_async(&mut rd).await;
            let is_err = res.is_err();
            if pkt_tx.send(res).await.is_err() || is_err {
                break;
            }
        }
    });

    let req_seq = AtomicU64::new(1);
    let mut pending_ctrls: HashMap<u64, oneshot::Sender<Result<()>>> = HashMap::new();

    let mut stats_window_start = Instant::now();
    let mut stats_frames: u32 = 0;
    let mut stats_bytes: usize = 0;
    let mut last_keyframe_req = Instant::now() - Duration::from_secs(5);
    let mut hb_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(3),
        Duration::from_secs(3),
    );

    let loop_res: Result<()> = loop {
        tokio::select! {
            _ = &mut cancel_rx => {
                info!("session cancelled");
                break Ok(());
            }
            _ = hb_interval.tick() => {
                let hb = Packet::json(MsgType::Heartbeat, 0, &HeartbeatMsg {
                    battery_pct: None,
                    temp_c: None,
                    dropped_frames: 0,
                })?;
                if let Err(e) = write_packet_async(&mut wr, &hb).await {
                    break Err(e.into());
                }
            }
            Some((cmd, reply)) = ctrl_rx.recv() => {
                let id = req_seq.fetch_add(1, Ordering::Relaxed);
                let pkt = Packet::json(MsgType::ControlReq, 0, &ControlRequest { id, command: cmd })?;
                if let Err(e) = write_packet_async(&mut wr, &pkt).await {
                    let _ = reply.send(Err(anyhow!("{e}")));
                    break Err(e.into());
                }
                pending_ctrls.insert(id, reply);
            }
            maybe_pkt = pkt_rx.recv() => {
                let Some(pkt_res) = maybe_pkt else {
                    break Ok(());
                };
                let pkt = match pkt_res {
                    Ok(p) => p,
                    Err(e) => break Err(e.into()),
                };
                match pkt.msg_type {
                    MsgType::Capabilities => {
                        let caps: CapabilitiesMsg = pkt.parse_json()?;
                        info!(cameras = caps.cameras.len(), active = %caps.active_camera_id, "received device capabilities");
                        state.lock().unwrap().capabilities = Some(caps);
                    }
                    MsgType::VideoConfig => {
                        let vc: VideoConfigMsg = pkt.parse_json()?;
                        info!(width = vc.width, height = vc.height, fps = vc.fps, "video stream configured");
                        let mut s = state.lock().unwrap();
                        s.width = vc.width;
                        s.height = vc.height;
                    }
                    MsgType::ControlRes => {
                        let res: ControlResponse = pkt.parse_json()?;
                        if let Some(reply) = pending_ctrls.remove(&res.id) {
                            if res.ok {
                                let _ = reply.send(Ok(()));
                            } else {
                                let _ = reply.send(Err(anyhow!(res.error.unwrap_or_else(|| "control failed".to_string()))));
                            }
                        }
                    }
                    MsgType::Heartbeat => {
                        let hb: HeartbeatMsg = pkt.parse_json()?;
                        let mut s = state.lock().unwrap();
                        s.battery_pct = hb.battery_pct;
                        s.temp_c = hb.temp_c;
                        s.dropped_frames = hb.dropped_frames;
                    }
                    MsgType::VideoFrame => {
                        stats_bytes += pkt.payload.len();
                        let is_config = (pkt.flags & FLAG_CODEC_CONFIG) != 0;
                        match decoder.decode_annex_b(&pkt.payload, is_config) {
                            DecodeOutcome::Frame(frame) => {
                                stats_frames += 1;
                                let (rot, mir) = {
                                    let mut s = state.lock().unwrap();
                                    s.width = frame.width;
                                    s.height = frame.height;
                                    (s.rotation, s.mirror)
                                };
                                let processed = transform_i420(&frame, rot, mir);
                                // Queue is full? Yeet the frame so latency stays crispy
                                if let Err(mpsc::error::TrySendError::Full(_)) = frame_tx.try_send(processed) {
                                    state.lock().unwrap().dropped_frames += 1;
                                }
                            }
                            DecodeOutcome::Buffering => {}
                            DecodeOutcome::NeedsKeyframe(reason) => {
                                debug!(%reason, "decoder requesting keyframe");
                                if last_keyframe_req.elapsed() >= Duration::from_secs(1) {
                                    let id = req_seq.fetch_add(1, Ordering::Relaxed);
                                    let req = Packet::json(MsgType::ControlReq, 0, &ControlRequest {
                                        id,
                                        command: ControlCommand::RequestKeyframe {},
                                    })?;
                                    write_packet_async(&mut wr, &req).await?;
                                    last_keyframe_req = Instant::now();
                                }
                            }
                        }

                        if stats_window_start.elapsed() >= Duration::from_secs(1) {
                            let secs = stats_window_start.elapsed().as_secs_f32().max(0.001);
                            let mut s = state.lock().unwrap();
                            s.fps = (stats_frames as f32) / secs;
                            s.bitrate_kbps = ((stats_bytes as f32 * 8.0) / 1000.0 / secs) as u32;
                            stats_window_start = Instant::now();
                            stats_frames = 0;
                            stats_bytes = 0;
                        }
                    }
                    other => {
                        debug!(?other, "ignoring unexpected packet type");
                    }
                }
            }
        }
    };

    reader_task.abort();
    loop_res
}

async fn handle_ipc_client(
    stream: UnixStream,
    state: Arc<Mutex<SharedState>>,
    cmd_tx: mpsc::Sender<DaemonCmd>,
) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let req: RpcRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let resp = RpcResponse::err(0, -32700, format!("invalid JSON: {e}"));
                let mut out = serde_json::to_string(&resp)?;
                out.push('\n');
                writer.write_all(out.as_bytes()).await?;
                continue;
            }
        };

        let resp = match req.method.as_str() {
            "status" => {
                let s = state.lock().unwrap().clone();
                let st = DaemonStatus {
                    connected: s.connected,
                    test_pattern: s.test_pattern,
                    backend: s.backend,
                    transport: s.transport,
                    device_name: s.device_name,
                    width: s.width,
                    height: s.height,
                    fps: s.fps,
                    bitrate_kbps: s.bitrate_kbps,
                    rotation: s.rotation.degrees(),
                    mirror: s.mirror,
                    paused: s.paused,
                    battery_pct: s.battery_pct,
                    temp_c: s.temp_c,
                    dropped_frames: s.dropped_frames,
                    capabilities: s.capabilities,
                };
                RpcResponse::ok(req.id, serde_json::to_value(st)?)
            }
            "capabilities" => {
                let caps = state.lock().unwrap().capabilities.clone();
                RpcResponse::ok(req.id, serde_json::to_value(caps)?)
            }
            "list_devices" => {
                let mut devices = list_usb_devices().unwrap_or_default();
                if let Ok(mut wifi) = discover_wifi_devices(Duration::from_secs(2)) {
                    devices.append(&mut wifi);
                }
                RpcResponse::ok(req.id, json!({ "devices": devices }))
            }
            "connect" => match serde_json::from_value::<ConnectParams>(req.params) {
                Ok(params) => {
                    let (tx, rx) = oneshot::channel();
                    let _ = cmd_tx.send(DaemonCmd::Connect(params, tx)).await;
                    match rx.await {
                        Ok(Ok(())) => RpcResponse::ok(req.id, json!({ "ok": true })),
                        Ok(Err(e)) => RpcResponse::err(req.id, -32000, e.to_string()),
                        Err(_) => RpcResponse::err(req.id, -32000, "connect task cancelled"),
                    }
                }
                Err(e) => RpcResponse::err(req.id, -32602, format!("invalid params: {e}")),
            },
            "disconnect" => {
                let (tx, rx) = oneshot::channel();
                let _ = cmd_tx.send(DaemonCmd::Disconnect(tx)).await;
                let _ = rx.await;
                RpcResponse::ok(req.id, json!({ "ok": true }))
            }
            "control" => match serde_json::from_value::<ControlParams>(req.params) {
                Ok(params) => {
                    let (tx, rx) = oneshot::channel();
                    let _ = cmd_tx.send(DaemonCmd::Control(params.command, tx)).await;
                    match rx.await {
                        Ok(Ok(())) => RpcResponse::ok(req.id, json!({ "ok": true })),
                        Ok(Err(e)) => RpcResponse::err(req.id, -32000, e.to_string()),
                        Err(_) => RpcResponse::err(req.id, -32000, "control cancelled"),
                    }
                }
                Err(e) => RpcResponse::err(req.id, -32602, format!("invalid params: {e}")),
            },
            "get_idle_scene" => {
                let cfg = state.lock().unwrap().idle_scene_cfg.clone();
                RpcResponse::ok(req.id, serde_json::to_value(cfg)?)
            }
            "set_idle_scene" => match serde_json::from_value::<IdleSceneConfig>(req.params) {
                Ok(cfg) => {
                    let (tx, rx) = oneshot::channel();
                    let _ = cmd_tx.send(DaemonCmd::SetIdleScene(cfg, tx)).await;
                    match rx.await {
                        Ok(Ok(())) => RpcResponse::ok(req.id, json!({ "ok": true })),
                        Ok(Err(e)) => RpcResponse::err(req.id, -32000, e.to_string()),
                        Err(_) => RpcResponse::err(req.id, -32000, "set_idle_scene cancelled"),
                    }
                }
                Err(e) => RpcResponse::err(req.id, -32602, format!("invalid params: {e}")),
            },
            "set_idle_image" => match serde_json::from_value::<IdleImageParams>(req.params) {
                Ok(params) => {
                    let (tx, rx) = oneshot::channel();
                    let _ = cmd_tx
                        .send(DaemonCmd::SetIdleImage(params.path.map(PathBuf::from), tx))
                        .await;
                    match rx.await {
                        Ok(Ok(())) => RpcResponse::ok(req.id, json!({ "ok": true })),
                        Ok(Err(e)) => RpcResponse::err(req.id, -32000, e.to_string()),
                        Err(_) => RpcResponse::err(req.id, -32000, "set_idle_image cancelled"),
                    }
                }
                Err(e) => RpcResponse::err(req.id, -32602, format!("invalid params: {e}")),
            },
            "shutdown" => {
                let _ = cmd_tx.send(DaemonCmd::Shutdown).await;
                RpcResponse::ok(req.id, json!({ "ok": true }))
            }
            other => RpcResponse::err(req.id, -32601, format!("unknown method `{other}`")),
        };

        let mut out = serde_json::to_string(&resp)?;
        out.push('\n');
        writer.write_all(out.as_bytes()).await?;
        writer.flush().await?;
    }
    Ok(())
}

pub fn ensure_valid_port(addr: &str) -> Result<String> {
    if addr.contains(':') {
        Ok(addr.to_string())
    } else {
        Ok(format!("{addr}:{DEFAULT_REMOTE_PORT}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awb_protocol::{
        verify_auth_tag, CameraFacing, CameraInfo, Resolution,
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn mock_phone_handshake_and_control() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let pin = "123456";

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let hello = Packet::json(
                MsgType::Hello,
                1,
                &HelloMsg {
                    protocol_version: 1,
                    device_name: "MockPixel".to_string(),
                    auth_required: true,
                    nonce: "deadbeef01234567".to_string(),
                },
            )
            .unwrap();
            write_packet_async(&mut sock, &hello).await.unwrap();

            let auth_pkt = read_packet_async(&mut sock).await.unwrap();
            assert_eq!(auth_pkt.msg_type, MsgType::Auth);
            let auth: AuthMsg = auth_pkt.parse_json().unwrap();
            assert!(verify_auth_tag(pin, "deadbeef01234567", &auth.tag));

            let caps = Packet::json(
                MsgType::Capabilities,
                2,
                &CapabilitiesMsg {
                    cameras: vec![CameraInfo {
                        id: "0".to_string(),
                        facing: CameraFacing::Back,
                        sensor_orientation: 90,
                        resolutions: vec![Resolution {
                            width: 1280,
                            height: 720,
                        }],
                        fps_ranges: vec![[30, 30]],
                        min_zoom: 1.0,
                        max_zoom: 4.0,
                        has_flash: true,
                        exposure_range: [-6, 6],
                        supports_manual_focus: true,
                    }],
                    active_camera_id: "0".to_string(),
                    width: 1280,
                    height: 720,
                    fps: 30,
                },
            )
            .unwrap();
            write_packet_async(&mut sock, &caps).await.unwrap();

            let vc = Packet::json(
                MsgType::VideoConfig,
                3,
                &VideoConfigMsg {
                    camera_id: "0".to_string(),
                    width: 1280,
                    height: 720,
                    fps: 30,
                    sensor_orientation: 90,
                },
            )
            .unwrap();
            write_packet_async(&mut sock, &vc).await.unwrap();

            // Receive ControlReq and reply ControlRes
            let req_pkt = read_packet_async(&mut sock).await.unwrap();
            assert_eq!(req_pkt.msg_type, MsgType::ControlReq);
            let req: ControlRequest = req_pkt.parse_json().unwrap();
            assert_eq!(req.command, ControlCommand::SetTorch { enabled: true });

            let res = Packet::json(
                MsgType::ControlRes,
                4,
                &ControlResponse {
                    id: req.id,
                    ok: true,
                    error: None,
                },
            )
            .unwrap();
            write_packet_async(&mut sock, &res).await.unwrap();
        });

        let client = TcpStream::connect(addr).await.unwrap();
        let state = Arc::new(Mutex::new(SharedState {
            connected: false,
            test_pattern: false,
            backend: "pipewire".to_string(),
            transport: None,
            device_name: None,
            width: 1280,
            height: 720,
            fps: 0.0,
            bitrate_kbps: 0,
            rotation: Rotation::Deg0,
            mirror: MirrorMode::None,
            paused: false,
            battery_pct: None,
            temp_c: None,
            dropped_frames: 0,
            capabilities: None,
            idle_scene_cfg: IdleSceneConfig::default(),
            compiled_idle: None,
        }));
        let (frame_tx, _frame_rx) = mpsc::channel(2);
        let (ctrl_tx, ctrl_rx) = mpsc::channel(4);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (conn_tx, conn_rx) = oneshot::channel();

        let state_cl = Arc::clone(&state);
        let driver = tokio::spawn(async move {
            let _ = drive_connected_stream(
                client,
                "wifi:127.0.0.1",
                Some(pin),
                state_cl,
                frame_tx,
                ctrl_rx,
                cancel_rx,
                conn_tx,
            )
            .await;
        });

        conn_rx.await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (reply_tx, reply_rx) = oneshot::channel();
        ctrl_tx
            .send((ControlCommand::SetTorch { enabled: true }, reply_tx))
            .await
            .unwrap();
        reply_rx.await.unwrap().unwrap();

        {
            let s = state.lock().unwrap();
            assert!(s.connected);
            assert_eq!(s.device_name.as_deref(), Some("MockPixel"));
            assert!(s.capabilities.is_some());
        }

        let _ = cancel_tx.send(());
        let _ = driver.await;
        server_task.await.unwrap();
    }
}
