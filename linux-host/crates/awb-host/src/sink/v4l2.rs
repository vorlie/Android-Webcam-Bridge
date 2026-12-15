use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tracing::{info, warn};

use super::VideoSink;
use crate::video::process::{i420_to_yuyv, scale_i420};
use crate::video::I420Frame;

// V4L2 ioctl magic numbers for x86_64 Linux (don't touch unless you enjoy kernel panics)
const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const V4L2_FIELD_NONE: u32 = 1;
const V4L2_COLORSPACE_REC709: u32 = 3;
// 'YUYV' fourcc
const V4L2_PIX_FMT_YUYV: u32 = u32::from_le_bytes(*b"YUYV");
// _IOWR('V', 5, struct v4l2_format) -> 0xC0D05605 on 64-bit Linux (sizeof(v4l2_format) == 208)
const VIDIOC_S_FMT: libc::c_ulong = 0xC0D0_5605;

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
union V4l2FmtUnion {
    pix: V4l2PixFormat,
    raw_data: [u8; 200],
}

#[repr(C)]
struct V4l2Format {
    type_: u32,
    _pad: u32,
    fmt: V4l2FmtUnion,
}

pub struct V4l2Sink {
    path: PathBuf,
    file: File,
    configured_size: Option<(u32, u32)>,
    ebusy_logged_for: Option<(u32, u32)>,
    yuyv_buf: Vec<u8>,
}

impl V4l2Sink {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| {
                format!(
                    "failed to open v4l2loopback device `{}` (run `awb setup-v4l2` for instructions)",
                    path.display()
                )
            })?;
        info!(device = %path.display(), "opened v4l2loopback sink");
        Ok(Self {
            path,
            file,
            configured_size: None,
            ebusy_logged_for: None,
            yuyv_buf: Vec::new(),
        })
    }

    fn try_set_format(&mut self, width: u32, height: u32) -> std::io::Result<()> {
        let mut fmt = V4l2Format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            _pad: 0,
            fmt: V4l2FmtUnion { raw_data: [0; 200] },
        };
        fmt.fmt.pix = V4l2PixFormat {
            width,
            height,
            pixelformat: V4L2_PIX_FMT_YUYV,
            field: V4L2_FIELD_NONE,
            bytesperline: width * 2,
            sizeimage: width * height * 2,
            colorspace: V4L2_COLORSPACE_REC709,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        };

        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), VIDIOC_S_FMT as _, &mut fmt) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error());
        }
        self.configured_size = Some((width, height));
        self.ebusy_logged_for = None;
        info!(device = %self.path.display(), width, height, "configured v4l2loopback YUYV format");
        Ok(())
    }
}

impl VideoSink for V4l2Sink {
    fn name(&self) -> &'static str {
        "v4l2loopback"
    }

    fn push_frame(&mut self, frame: &I420Frame) -> Result<()> {
        let mut scaled_frame: Option<I420Frame> = None;

        if self.configured_size != Some((frame.width, frame.height)) {
            if let Err(err) = self.try_set_format(frame.width, frame.height) {
                let is_ebusy = err.raw_os_error() == Some(libc::EBUSY);
                if is_ebusy {
                    if let Some((locked_w, locked_h)) = self.configured_size {
                        if self.ebusy_logged_for != Some((frame.width, frame.height)) {
                            warn!(
                                device = %self.path.display(),
                                locked_w,
                                locked_h,
                                incoming_w = frame.width,
                                incoming_h = frame.height,
                                "v4l2loopback format is locked by an active consumer; scaling frames to fit"
                            );
                            self.ebusy_logged_for = Some((frame.width, frame.height));
                        }
                        scaled_frame = Some(scale_i420(frame, locked_w, locked_h));
                    } else {
                        bail!(
                            "VIDIOC_S_FMT ({}x{} YUYV) failed on {}: {err}",
                            frame.width,
                            frame.height,
                            self.path.display()
                        );
                    }
                } else {
                    bail!(
                        "VIDIOC_S_FMT ({}x{} YUYV) failed on {}: {err}",
                        frame.width,
                        frame.height,
                        self.path.display()
                    );
                }
            }
        }

        let out_frame = scaled_frame.as_ref().unwrap_or(frame);
        i420_to_yuyv(out_frame, &mut self.yuyv_buf);
        self.file
            .write_all(&self.yuyv_buf)
            .with_context(|| format!("failed writing frame to {}", self.path.display()))?;
        Ok(())
    }
}

pub fn print_setup_instructions() {
    println!(
        "\
To enable the optional v4l2loopback (/dev/videoN) fallback on Arch Linux (linux-zen):

1. Install kernel headers and v4l2loopback-dkms:
   sudo pacman -S linux-zen-headers v4l2loopback-dkms

2. Load the kernel module:
   sudo modprobe v4l2loopback video_nr=10 card_label=\"Android Webcam Bridge\" exclusive_caps=1

3. (Optional) Persist across reboots:
   echo \"v4l2loopback\" | sudo tee /etc/modules-load.d/awb.conf
   echo 'options v4l2loopback video_nr=10 card_label=\"Android Webcam Bridge\" exclusive_caps=1' | sudo tee /etc/modprobe.d/awb.conf

4. Run awb with v4l2 (or both):
   awb daemon --backend v4l2 --v4l2 /dev/video10
   awb daemon --backend both --v4l2 /dev/video10
"
    );
}
