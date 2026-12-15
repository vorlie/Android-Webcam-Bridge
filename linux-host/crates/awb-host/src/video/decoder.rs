use anyhow::{anyhow, Result};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use super::I420Frame;

pub enum DecodeOutcome {
    Frame(I420Frame),
    Buffering,
    NeedsKeyframe(String),
}

/// In-process OpenH264 decoder: turns Annex-B NALUs into raw I420 frames without touching FFmpeg's ABI roulette.
pub struct H264Decoder {
    inner: Decoder,
    has_sps_pps: bool,
}

impl H264Decoder {
    pub fn new() -> Result<Self> {
        let inner = Decoder::new().map_err(|e| anyhow!("failed to init OpenH264 decoder: {e}"))?;
        Ok(Self {
            inner,
            has_sps_pps: false,
        })
    }

    pub fn decode_annex_b(&mut self, data: &[u8], is_config: bool) -> DecodeOutcome {
        if is_config {
            self.has_sps_pps = true;
        }
        match self.inner.decode(data) {
            Ok(Some(yuv)) => {
                let (w, h) = yuv.dimensions();
                let (sy, su, sv) = yuv.strides();
                let y_src = yuv.y();
                let u_src = yuv.u();
                let v_src = yuv.v();

                let mut frame = I420Frame::new(w as u32, h as u32);
                copy_plane(y_src, sy, w, h, &mut frame.y);
                copy_plane(u_src, su, w / 2, h / 2, &mut frame.u);
                copy_plane(v_src, sv, w / 2, h / 2, &mut frame.v);
                DecodeOutcome::Frame(frame)
            }
            Ok(None) => DecodeOutcome::Buffering,
            Err(e) => DecodeOutcome::NeedsKeyframe(format!("openh264 decode error: {e}")),
        }
    }
}

fn copy_plane(src: &[u8], stride: usize, width: usize, height: usize, dst: &mut [u8]) {
    if stride == width {
        let len = width * height;
        dst[..len].copy_from_slice(&src[..len]);
        return;
    }
    for row in 0..height {
        let src_off = row * stride;
        let dst_off = row * width;
        dst[dst_off..dst_off + width].copy_from_slice(&src[src_off..src_off + width]);
    }
}
