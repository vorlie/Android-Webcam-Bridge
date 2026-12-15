use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{anyhow, Result};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::Pod;
use pw::spa::sys::{
    SPA_DATA_MemFd, SPA_DATA_MemPtr, SPA_FORMAT_VIDEO_format, SPA_FORMAT_VIDEO_framerate,
    SPA_FORMAT_VIDEO_size, SPA_FORMAT_mediaSubtype, SPA_FORMAT_mediaType, SPA_MEDIA_SUBTYPE_raw,
    SPA_MEDIA_TYPE_video, SPA_PARAM_BUFFERS_align, SPA_PARAM_BUFFERS_blocks,
    SPA_PARAM_BUFFERS_buffers, SPA_PARAM_BUFFERS_dataType, SPA_PARAM_BUFFERS_size,
    SPA_PARAM_BUFFERS_stride, SPA_PARAM_Buffers, SPA_PARAM_EnumFormat, SPA_PARAM_Format,
    SPA_TYPE_OBJECT_Format, SPA_TYPE_OBJECT_ParamBuffers, SPA_VIDEO_FORMAT_NV12,
};
use pw::spa::utils::{Direction, Fraction, Rectangle};
use tracing::{debug, error, info, warn};

use super::VideoSink;
use crate::video::process::i420_to_nv12;
use crate::video::I420Frame;

struct SharedState {
    latest: Mutex<Option<I420Frame>>,
    active_size: Mutex<(u32, u32)>,
}

pub struct PipeWireSink {
    shared: Arc<SharedState>,
    fps: u32,
    notify_tx: pw::channel::Sender<PipeWireCmd>,
    thread: Option<JoinHandle<()>>,
}

enum PipeWireCmd {
    UpdateFormat(u32, u32),
    Stop,
}

impl PipeWireSink {
    pub fn start(initial_width: u32, initial_height: u32, fps: u32) -> Result<Self> {
        pw::init();

        let shared = Arc::new(SharedState {
            latest: Mutex::new(None),
            active_size: Mutex::new((initial_width, initial_height)),
        });
        let (notify_tx, notify_rx) = pw::channel::channel::<PipeWireCmd>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();

        let shared_thread = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("awb-pipewire".to_string())
            .spawn(move || {
                if let Err(e) =
                    run_pipewire_loop(shared_thread, initial_width, initial_height, fps, notify_rx, ready_tx)
                {
                    error!(error = %e, "PipeWire loop exited with error");
                }
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("PipeWire thread exited before initializing"))??;

        info!(
            width = initial_width,
            height = initial_height,
            fps,
            "PipeWire virtual camera node registered (Android Webcam Bridge)"
        );

        Ok(Self {
            shared,
            fps,
            notify_tx,
            thread: Some(thread),
        })
    }
}

impl VideoSink for PipeWireSink {
    fn name(&self) -> &'static str {
        "pipewire"
    }

    fn push_frame(&mut self, frame: &I420Frame) -> Result<()> {
        let size_changed = {
            let mut active = self.shared.active_size.lock().unwrap();
            if *active != (frame.width, frame.height) {
                *active = (frame.width, frame.height);
                true
            } else {
                false
            }
        };
        {
            let mut slot = self.shared.latest.lock().unwrap();
            *slot = Some(frame.clone());
        }
        if size_changed {
            let _ = self
                .notify_tx
                .send(PipeWireCmd::UpdateFormat(frame.width, frame.height));
        }
        Ok(())
    }
}

impl Drop for PipeWireSink {
    fn drop(&mut self) {
        let _ = self.notify_tx.send(PipeWireCmd::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = self.fps;
    }
}

struct StreamUserData {
    shared: Arc<SharedState>,
    nv12_buf: Vec<u8>,
    streaming: bool,
    width: u32,
    height: u32,
    fps: u32,
}

fn build_video_format_pod(width: u32, height: u32, fps: u32) -> Result<Vec<u8>> {
    let obj = spa::pod::Object {
        type_: SPA_TYPE_OBJECT_Format,
        id: SPA_PARAM_EnumFormat,
        properties: vec![
            spa::pod::Property {
                key: SPA_FORMAT_mediaType,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Id(spa::utils::Id(SPA_MEDIA_TYPE_video)),
            },
            spa::pod::Property {
                key: SPA_FORMAT_mediaSubtype,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Id(spa::utils::Id(SPA_MEDIA_SUBTYPE_raw)),
            },
            spa::pod::Property {
                key: SPA_FORMAT_VIDEO_format,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Id(spa::utils::Id(SPA_VIDEO_FORMAT_NV12)),
            },
            spa::pod::Property {
                key: SPA_FORMAT_VIDEO_size,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Rectangle(Rectangle { width, height }),
            },
            spa::pod::Property {
                key: SPA_FORMAT_VIDEO_framerate,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Fraction(Fraction {
                    num: fps.max(1),
                    denom: 1,
                }),
            },
        ],
    };

    let mut out = Vec::new();
    PodSerializer::serialize(std::io::Cursor::new(&mut out), &spa::pod::Value::Object(obj))
        .map_err(|e| anyhow!("failed to serialize PipeWire format pod: {e:?}"))?;
    Ok(out)
}

fn build_buffers_param_pod(width: u32, height: u32) -> Result<Vec<u8>> {
    let size = (width * height * 3 / 2) as i32;
    let obj = spa::pod::Object {
        type_: SPA_TYPE_OBJECT_ParamBuffers,
        id: SPA_PARAM_Buffers,
        properties: vec![
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_buffers,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                    spa::utils::ChoiceFlags::empty(),
                    spa::utils::ChoiceEnum::Range {
                        default: 4,
                        min: 2,
                        max: 8,
                    },
                ))),
            },
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_blocks,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Int(1),
            },
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_size,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Int(size),
            },
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_stride,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Int(width as i32),
            },
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_align,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Int(16),
            },
            spa::pod::Property {
                key: SPA_PARAM_BUFFERS_dataType,
                flags: spa::pod::PropertyFlags::empty(),
                value: spa::pod::Value::Int(
                    ((1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_MemFd)) as i32,
                ),
            },
        ],
    };

    let mut out = Vec::new();
    PodSerializer::serialize(std::io::Cursor::new(&mut out), &spa::pod::Value::Object(obj))
        .map_err(|e| anyhow!("failed to serialize PipeWire buffers pod: {e:?}"))?;
    Ok(out)
}

fn run_pipewire_loop(
    shared: Arc<SharedState>,
    width: u32,
    height: u32,
    fps: u32,
    notify_rx: pw::channel::Receiver<PipeWireCmd>,
    ready_tx: std::sync::mpsc::Sender<Result<()>>,
) -> Result<()> {
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "android-webcam-bridge",
        properties! {
            "media.type" => "Video",
            "media.category" => "Source",
            "media.role" => "Camera",
            "media.class" => "Video/Source",
            "node.name" => "android-webcam-bridge",
            "node.description" => "Android Webcam Bridge",
            "node.nick" => "Android Webcam",
        },
    )?;

    let user_data = StreamUserData {
        shared: Arc::clone(&shared),
        nv12_buf: Vec::new(),
        streaming: false,
        width,
        height,
        fps,
    };

    let stream_rc = std::rc::Rc::new(std::cell::RefCell::new(stream));
    let user_data_rc = std::rc::Rc::new(std::cell::RefCell::new(user_data));

    let ud_state = std::rc::Rc::clone(&user_data_rc);
    let ud_param = std::rc::Rc::clone(&user_data_rc);
    let _listener = stream_rc
        .borrow()
        .add_local_listener_with_user_data(())
        .state_changed(move |_stream, _ud, old, new| {
            debug!(?old, ?new, "PipeWire stream state changed");
            let mut data = ud_state.borrow_mut();
            data.streaming = matches!(new, pw::stream::StreamState::Streaming);
        })
        .param_changed(move |stream, _ud, id, param| {
            if id == SPA_PARAM_Format && param.is_some() {
                let data = ud_param.borrow();
                if let Ok(mut buf_bytes) = build_buffers_param_pod(data.width, data.height) {
                    if let Some(pod) = Pod::from_bytes(&mut buf_bytes) {
                        if let Err(e) = stream.update_params(&mut [pod]) {
                            warn!(error = ?e, "failed to update PipeWire buffer params");
                        }
                    }
                }
            }
        })
        .register()?;

    let mut pod_bytes = build_video_format_pod(width, height, fps)?;
    let pod = Pod::from_bytes(&mut pod_bytes)
        .ok_or_else(|| anyhow!("failed to parse serialized PipeWire format pod"))?;

    stream_rc.borrow().connect(
        Direction::Output,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::DRIVER,
        &mut [pod],
    )?;

    let stream_timer = std::rc::Rc::clone(&stream_rc);
    let ud_timer = std::rc::Rc::clone(&user_data_rc);
    let interval = Duration::from_micros((1_000_000 / fps.max(1)) as u64);
    let timer = mainloop.loop_().add_timer(move |_| {
        let mut data = ud_timer.borrow_mut();
        if !data.streaming {
            return;
        }
        let frame_opt = {
            let slot = data.shared.latest.lock().unwrap();
            slot.clone()
        };
        let Some(frame) = frame_opt else {
            return;
        };
        if frame.width != data.width || frame.height != data.height {
            // Chill for a sec while UpdateFormat renegotiates the PipeWire stream size
            return;
        }

        let stream = stream_timer.borrow();
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let datas = buffer.datas_mut();
        if datas.is_empty() {
            return;
        }
        i420_to_nv12(&frame, &mut data.nv12_buf);
        let need_len = data.nv12_buf.len();
        if let Some(slice) = datas[0].data() {
            if slice.len() >= need_len {
                slice[..need_len].copy_from_slice(&data.nv12_buf);
                let chunk = datas[0].chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = frame.width as i32;
                *chunk.size_mut() = need_len as u32;
            } else {
                warn!(
                    avail = slice.len(),
                    needed = need_len,
                    "PipeWire buffer smaller than frame"
                );
            }
        }
    });
    timer.update_timer(Some(interval), Some(interval));

    let mainloop_weak = mainloop.downgrade();
    let stream_cmd = std::rc::Rc::clone(&stream_rc);
    let ud_cmd = std::rc::Rc::clone(&user_data_rc);
    let _attached = notify_rx.attach(mainloop.loop_(), move |cmd| match cmd {
        PipeWireCmd::UpdateFormat(w, h) => {
            let mut data = ud_cmd.borrow_mut();
            data.width = w;
            data.height = h;
            if let Ok(mut bytes) = build_video_format_pod(w, h, data.fps) {
                if let Some(pod) = Pod::from_bytes(&mut bytes) {
                    if let Err(e) = stream_cmd.borrow().update_params(&mut [pod]) {
                        warn!(error = ?e, "failed to update PipeWire stream params");
                    } else {
                        info!(width = w, height = h, "updated PipeWire stream resolution");
                    }
                }
            }
        }
        PipeWireCmd::Stop => {
            if let Some(ml) = mainloop_weak.upgrade() {
                ml.quit();
            }
        }
    });

    let _ = ready_tx.send(Ok(()));
    mainloop.run();
    Ok(())
}
