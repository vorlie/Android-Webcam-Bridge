use std::path::Path;

use anyhow::{bail, Context, Result};

use super::{I420Frame, MirrorMode, Rotation};

/// Flips and rotates an I420 frame so you don't show up sideways in Discord.
/// Both width and height must be even.
pub fn transform_i420(frame: &I420Frame, rotation: Rotation, mirror: MirrorMode) -> I420Frame {
    if rotation == Rotation::Deg0 && mirror == MirrorMode::None {
        return frame.clone();
    }

    let w = frame.width as usize;
    let h = frame.height as usize;
    let (out_w, out_h) = match rotation {
        Rotation::Deg0 | Rotation::Deg180 => (w, h),
        Rotation::Deg90 | Rotation::Deg270 => (h, w),
    };

    let mut out = I420Frame::new(out_w as u32, out_h as u32);
    transform_plane(
        &frame.y,
        w,
        h,
        &mut out.y,
        out_w,
        out_h,
        rotation,
        mirror,
    );
    transform_plane(
        &frame.u,
        w / 2,
        h / 2,
        &mut out.u,
        out_w / 2,
        out_h / 2,
        rotation,
        mirror,
    );
    transform_plane(
        &frame.v,
        w / 2,
        h / 2,
        &mut out.v,
        out_w / 2,
        out_h / 2,
        rotation,
        mirror,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn transform_plane(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    rotation: Rotation,
    mirror: MirrorMode,
) {
    let flip_h = matches!(mirror, MirrorMode::Horizontal | MirrorMode::Both);
    let flip_v = matches!(mirror, MirrorMode::Vertical | MirrorMode::Both);

    for dy in 0..dh {
        let my = if flip_v { dh - 1 - dy } else { dy };
        let row_off = dy * dw;
        for dx in 0..dw {
            let mx = if flip_h { dw - 1 - dx } else { dx };
            let (sx, sy) = match rotation {
                Rotation::Deg0 => (mx, my),
                Rotation::Deg90 => (my, sh - 1 - mx),
                Rotation::Deg180 => (sw - 1 - mx, sh - 1 - my),
                Rotation::Deg270 => (sw - 1 - my, mx),
            };
            dst[row_off + dx] = src[sy * sw + sx];
        }
    }
}

/// Scales an I420 frame to fit inside `(dst_w, dst_h)` without squishing anyone's face
/// (adds clean black letterbox/pillarbox bars when aspect ratios don't match).
pub fn scale_i420(frame: &I420Frame, dst_w: u32, dst_h: u32) -> I420Frame {
    if frame.width == dst_w && frame.height == dst_h {
        return frame.clone();
    }
    let dw = (dst_w & !1).max(2) as usize;
    let dh = (dst_h & !1).max(2) as usize;
    let sw = frame.width as usize;
    let sh = frame.height as usize;

    // Fit (sw, sh) inside (dw, dh) preserving aspect ratio, keeping even dimensions.
    let (fit_w, fit_h) = if sw * dh >= dw * sh {
        // Source is wider than destination -> fit width
        let fw = dw;
        let fh = (((dw * sh) / sw) & !1).max(2).min(dh);
        (fw, fh)
    } else {
        // Source is taller than destination -> fit height
        let fh = dh;
        let fw = (((dh * sw) / sh) & !1).max(2).min(dw);
        (fw, fh)
    };

    let off_x = ((dw - fit_w) / 2) & !1;
    let off_y = ((dh - fit_h) / 2) & !1;

    let mut out = I420Frame::new(dw as u32, dh as u32);
    scale_plane_into(&frame.y, sw, sh, &mut out.y, dw, off_x, off_y, fit_w, fit_h);
    scale_plane_into(
        &frame.u,
        sw / 2,
        sh / 2,
        &mut out.u,
        dw / 2,
        off_x / 2,
        off_y / 2,
        fit_w / 2,
        fit_h / 2,
    );
    scale_plane_into(
        &frame.v,
        sw / 2,
        sh / 2,
        &mut out.v,
        dw / 2,
        off_x / 2,
        off_y / 2,
        fit_w / 2,
        fit_h / 2,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn scale_plane_into(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    dst_stride: usize,
    off_x: usize,
    off_y: usize,
    fit_w: usize,
    fit_h: usize,
) {
    for dy in 0..fit_h {
        let sy = (dy * sh) / fit_h;
        let src_row = sy * sw;
        let dst_row = (off_y + dy) * dst_stride + off_x;
        for dx in 0..fit_w {
            let sx = (dx * sw) / fit_w;
            dst[dst_row + dx] = src[src_row + sx];
        }
    }
}

/// Loads a PNG/JPEG/WebP/BMP image from disk and converts it to a BT.601 studio-range I420 frame.
pub fn load_image_as_i420(path: &Path) -> Result<I420Frame> {
    let img = image::open(path)
        .with_context(|| format!("failed to open idle image `{}`", path.display()))?
        .to_rgb8();
    let (w, h) = img.dimensions();
    if w < 2 || h < 2 {
        bail!("idle image `{}` must be at least 2x2 pixels", path.display());
    }
    Ok(rgb8_to_i420(img.as_raw(), w, h))
}

/// Converts packed RGB8 pixels (`width * height * 3`) into an even-dimensioned I420 frame.
pub fn rgb8_to_i420(rgb: &[u8], width: u32, height: u32) -> I420Frame {
    let w = (width & !1).max(2) as usize;
    let h = (height & !1).max(2) as usize;
    let stride = width as usize;
    let mut frame = I420Frame::new(w as u32, h as u32);

    for y in 0..h {
        let row_off = y * w;
        for x in 0..w {
            let idx = (y * stride + x) * 3;
            let r = rgb[idx] as i32;
            let g = rgb[idx + 1] as i32;
            let b = rgb[idx + 2] as i32;
            let luma = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            frame.y[row_off + x] = luma.clamp(0, 255) as u8;
        }
    }

    let cw = w / 2;
    let ch = h / 2;
    for cy in 0..ch {
        let row_off = cy * cw;
        for cx in 0..cw {
            let mut r_sum = 0i32;
            let mut g_sum = 0i32;
            let mut b_sum = 0i32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let idx = ((cy * 2 + dy) * stride + (cx * 2 + dx)) * 3;
                    r_sum += rgb[idx] as i32;
                    g_sum += rgb[idx + 1] as i32;
                    b_sum += rgb[idx + 2] as i32;
                }
            }
            let r = r_sum / 4;
            let g = g_sum / 4;
            let b = b_sum / 4;
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            frame.u[row_off + cx] = u.clamp(0, 255) as u8;
            frame.v[row_off + cx] = v.clamp(0, 255) as u8;
        }
    }

    frame
}

/// Converts I420 to NV12 (PipeWire's favorite flavor of YUV).
pub fn i420_to_nv12(frame: &I420Frame, dst: &mut Vec<u8>) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let y_len = w * h;
    let uv_len = (w / 2) * (h / 2);
    dst.resize(y_len + uv_len * 2, 0);

    dst[..y_len].copy_from_slice(&frame.y[..y_len]);
    let uv_dst = &mut dst[y_len..];
    for i in 0..uv_len {
        uv_dst[i * 2] = frame.u[i];
        uv_dst[i * 2 + 1] = frame.v[i];
    }
}

/// Converts I420 to packed YUYV (because v4l2loopback + Discord love old-school YUYV).
pub fn i420_to_yuyv(frame: &I420Frame, dst: &mut Vec<u8>) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    dst.resize(w * h * 2, 0);

    let cw = w / 2;
    for y in 0..h {
        let y_row = y * w;
        let uv_row = (y / 2) * cw;
        let dst_row = y * w * 2;
        for cx in 0..cw {
            let x = cx * 2;
            let off = dst_row + cx * 4;
            dst[off] = frame.y[y_row + x];
            dst[off + 1] = frame.u[uv_row + cx];
            dst[off + 2] = frame.y[y_row + x + 1];
            dst[off + 3] = frame.v[uv_row + cx];
        }
    }
}

/// Cooks up classic SMPTE color bars with a moving scan bar (great for `--test-pattern` and BRB idle slates).
pub struct TestPatternGenerator {
    frame_idx: u64,
}

impl TestPatternGenerator {
    pub fn new() -> Self {
        Self { frame_idx: 0 }
    }

    pub fn next_frame(&mut self, width: u32, height: u32, animated: bool) -> I420Frame {
        let w = (width & !1).max(2) as usize;
        let h = (height & !1).max(2) as usize;
        let mut frame = I420Frame::new(w as u32, h as u32);

        // 7-bar YUV values (BT.601 studio range): White, Yellow, Cyan, Green, Magenta, Red, Blue
        const BARS: [(u8, u8, u8); 7] = [
            (235, 128, 128),
            (210, 16, 146),
            (170, 166, 16),
            (145, 54, 34),
            (106, 202, 222),
            (81, 90, 240),
            (41, 240, 110),
        ];

        let scan_x = if animated {
            ((self.frame_idx * 8) as usize) % w
        } else {
            usize::MAX
        };

        for y in 0..h {
            let row_off = y * w;
            let in_bottom = y >= (h * 3) / 4;
            for x in 0..w {
                if animated && x >= scan_x && x < scan_x + 12 {
                    frame.y[row_off + x] = 240;
                } else if in_bottom {
                    frame.y[row_off + x] = 24;
                } else {
                    let bar = (x * BARS.len()) / w;
                    frame.y[row_off + x] = BARS[bar].0;
                }
            }
        }

        let cw = w / 2;
        let ch = h / 2;
        for cy in 0..ch {
            let row_off = cy * cw;
            let in_bottom = cy >= (ch * 3) / 4;
            for cx in 0..cw {
                let x = cx * 2;
                if animated && x >= scan_x && x < scan_x + 12 {
                    frame.u[row_off + cx] = 128;
                    frame.v[row_off + cx] = 128;
                } else if in_bottom {
                    frame.u[row_off + cx] = 128;
                    frame.v[row_off + cx] = 128;
                } else {
                    let bar = (x * BARS.len()) / w;
                    frame.u[row_off + cx] = BARS[bar].1;
                    frame.v[row_off + cx] = BARS[bar].2;
                }
            }
        }

        if animated {
            self.frame_idx = self.frame_idx.wrapping_add(1);
        }
        frame
    }
}

impl Default for TestPatternGenerator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_and_mirror_dimensions() {
        let mut f = I420Frame::new(4, 2);
        f.y = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let r90 = transform_i420(&f, Rotation::Deg90, MirrorMode::None);
        assert_eq!((r90.width, r90.height), (2, 4));
        assert_eq!(r90.y, vec![5, 1, 6, 2, 7, 3, 8, 4]);

        let mh = transform_i420(&f, Rotation::Deg0, MirrorMode::Horizontal);
        assert_eq!(mh.y, vec![4, 3, 2, 1, 8, 7, 6, 5]);
    }

    #[test]
    fn nv12_and_yuyv_sizes() {
        let mut gen = TestPatternGenerator::new();
        let f = gen.next_frame(16, 8, true);
        let mut nv12 = Vec::new();
        i420_to_nv12(&f, &mut nv12);
        assert_eq!(nv12.len(), 16 * 8 * 3 / 2);

        let mut yuyv = Vec::new();
        i420_to_yuyv(&f, &mut yuyv);
        assert_eq!(yuyv.len(), 16 * 8 * 2);
    }

    #[test]
    fn scale_i420_resizes_planes() {
        let mut gen = TestPatternGenerator::new();
        let f = gen.next_frame(32, 16, false);
        let scaled = scale_i420(&f, 16, 8);
        assert_eq!((scaled.width, scaled.height), (16, 8));
        assert_eq!(scaled.y.len(), 16 * 8);
        assert_eq!(scaled.u.len(), 8 * 4);
        assert_eq!(scaled.v.len(), 8 * 4);

        // Portrait (16x32) into landscape (32x16) should pillarbox to 8x16 centered at x=12
        let mut portrait = I420Frame::new(16, 32);
        portrait.y.fill(200);
        let pillar = scale_i420(&portrait, 32, 16);
        assert_eq!((pillar.width, pillar.height), (32, 16));
        assert_eq!(pillar.y[0], 16); // left black bar
        assert_eq!(pillar.y[12], 200); // centered image
        assert_eq!(pillar.y[31], 16); // right black bar
    }

    #[test]
    fn rgb_to_i420_conversion() {
        // 2x2 solid white -> Y=235, U=128, V=128
        let white = [255u8; 2 * 2 * 3];
        let f_white = rgb8_to_i420(&white, 2, 2);
        assert_eq!((f_white.width, f_white.height), (2, 2));
        assert_eq!(f_white.y, vec![235; 4]);
        assert_eq!(f_white.u, vec![128]);
        assert_eq!(f_white.v, vec![128]);

        // 3x3 odd dimensions truncate cleanly to 2x2 black -> Y=16, U=128, V=128
        let black = [0u8; 3 * 3 * 3];
        let f_black = rgb8_to_i420(&black, 3, 3);
        assert_eq!((f_black.width, f_black.height), (2, 2));
        assert_eq!(f_black.y, vec![16; 4]);
        assert_eq!(f_black.u, vec![128]);
        assert_eq!(f_black.v, vec![128]);
    }
}
