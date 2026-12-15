use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use anyhow::{Context, Result};
use awb_protocol::{IdleFit, IdleSceneConfig, TextPosition};
use gtk4::gdk;
use gtk4::glib;
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, RgbaImage};

const MAX_PREVIEW_FRAMES: usize = 120;

pub struct PreviewScene {
    pub frames: Vec<(gdk::MemoryTexture, Duration)>,
}

pub fn load_system_font() -> Option<FontVec> {
    if let Ok(out) = Command::new("fc-match")
        .args(["-f", "%{file}\n", "sans:bold"])
        .output()
    {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                if let Ok(bytes) = std::fs::read(&p) {
                    if let Ok(font) = FontVec::try_from_vec(bytes) {
                        return Some(font);
                    }
                }
            }
        }
    }
    for fallback in [
        "/usr/share/fonts/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(fallback) {
            if let Ok(font) = FontVec::try_from_vec(bytes) {
                return Some(font);
            }
        }
    }
    None
}

pub fn render_preview_scene(
    cfg: &IdleSceneConfig,
    width: u32,
    height: u32,
    font: Option<&FontVec>,
) -> Result<PreviewScene> {
    if !cfg.enabled {
        let rgba = paint_smpte_bars(width, height);
        let tex = rgba_to_texture(rgba, width, height);
        return Ok(PreviewScene {
            frames: vec![(tex, Duration::from_millis(250))],
        });
    }

    let media_frames = load_media_frames(cfg.media_path.as_deref())?;
    let mut frames = Vec::with_capacity(media_frames.len().max(1));

    // Scale text size proportionally from 720p reference to preview height
    let text_scale = (height as f32 / 720.0).max(0.25);

    if media_frames.is_empty() {
        let mut rgba = paint_background(width, height, cfg.bg_color, cfg.bg_gradient_end);
        if !cfg.text.trim().is_empty() {
            if let Some(f) = font {
                draw_text_overlay(&mut rgba, width, height, cfg, text_scale, f);
            }
        }
        frames.push((
            rgba_to_texture(rgba, width, height),
            Duration::from_millis(250),
        ));
    } else {
        for (src, delay) in media_frames {
            let mut rgba = paint_background(width, height, cfg.bg_color, cfg.bg_gradient_end);
            blend_media(&mut rgba, width, height, &src, cfg.fit, cfg.media_scale);
            if !cfg.text.trim().is_empty() {
                if let Some(f) = font {
                    draw_text_overlay(&mut rgba, width, height, cfg, text_scale, f);
                }
            }
            frames.push((rgba_to_texture(rgba, width, height), delay));
        }
    }

    Ok(PreviewScene { frames })
}

fn rgba_to_texture(rgba: Vec<u8>, width: u32, height: u32) -> gdk::MemoryTexture {
    let bytes = glib::Bytes::from_owned(rgba);
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        (width * 4) as usize,
    )
}

fn load_media_frames(media_path: Option<&str>) -> Result<Vec<(RgbaImage, Duration)>> {
    let Some(raw_path) = media_path else {
        return Ok(Vec::new());
    };
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let path = Path::new(trimmed);
    let is_gif = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gif"))
        .unwrap_or(false);

    if is_gif {
        let file = File::open(path)
            .with_context(|| format!("failed to open GIF `{}`", path.display()))?;
        let decoder = GifDecoder::new(BufReader::new(file))
            .with_context(|| format!("failed to decode GIF `{}`", path.display()))?;
        let mut out = Vec::new();
        for frame_res in decoder.into_frames().take(MAX_PREVIEW_FRAMES) {
            let frame = frame_res?;
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = if den == 0 { 100 } else { (num / den).max(33) }.min(2000);
            out.push((frame.into_buffer(), Duration::from_millis(ms as u64)));
        }
        return Ok(out);
    }

    let img = image::open(path)
        .with_context(|| format!("failed to open image `{}`", path.display()))?
        .to_rgba8();
    Ok(vec![(img, Duration::from_millis(250))])
}

fn paint_smpte_bars(width: u32, height: u32) -> Vec<u8> {
    const BARS: [[u8; 3]; 7] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
    ];
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        let bottom = y >= (h * 3) / 4;
        for x in 0..w {
            let idx = (y * w + x) * 4;
            if bottom {
                out[idx] = 20;
                out[idx + 1] = 20;
                out[idx + 2] = 20;
            } else {
                let c = BARS[(x * BARS.len()) / w];
                out[idx] = c[0];
                out[idx + 1] = c[1];
                out[idx + 2] = c[2];
            }
        }
    }
    out
}

fn paint_background(width: u32, height: u32, top: [u8; 3], bottom: Option<[u8; 3]>) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![255u8; w * h * 4];
    let bot = bottom.unwrap_or(top);
    for y in 0..h {
        let t = if h > 1 {
            y as f32 / (h - 1) as f32
        } else {
            0.0
        };
        let r = (top[0] as f32 + (bot[0] as f32 - top[0] as f32) * t).round() as u8;
        let g = (top[1] as f32 + (bot[1] as f32 - top[1] as f32) * t).round() as u8;
        let b = (top[2] as f32 + (bot[2] as f32 - top[2] as f32) * t).round() as u8;
        let row_off = y * w * 4;
        for x in 0..w {
            let px = row_off + x * 4;
            rgba[px] = r;
            rgba[px + 1] = g;
            rgba[px + 2] = b;
        }
    }
    rgba
}

fn blend_media(
    canvas_rgba: &mut [u8],
    cw: u32,
    ch: u32,
    src: &RgbaImage,
    fit: IdleFit,
    media_scale: f32,
) {
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 {
        return;
    }
    let scale_factor = media_scale.clamp(0.15, 1.0);
    let target_w = (cw as f32 * scale_factor).max(2.0);
    let target_h = (ch as f32 * scale_factor).max(2.0);

    let (draw_w, draw_h) = match fit {
        IdleFit::Contain => {
            let ratio = (target_w / sw as f32).min(target_h / sh as f32);
            (
                ((sw as f32 * ratio).round() as u32).max(1),
                ((sh as f32 * ratio).round() as u32).max(1),
            )
        }
        IdleFit::Cover => {
            let ratio = (target_w / sw as f32).max(target_h / sh as f32);
            (
                ((sw as f32 * ratio).round() as u32).max(1),
                ((sh as f32 * ratio).round() as u32).max(1),
            )
        }
        IdleFit::Center => (
            ((sw as f32 * scale_factor).round() as u32).max(1),
            ((sh as f32 * scale_factor).round() as u32).max(1),
        ),
    };

    let resized = if draw_w == sw && draw_h == sh {
        src.clone()
    } else {
        DynamicImage::ImageRgba8(src.clone())
            .resize_exact(draw_w, draw_h, FilterType::Triangle)
            .to_rgba8()
    };

    let off_x = (cw as i32 - draw_w as i32) / 2;
    let off_y = (ch as i32 - draw_h as i32) / 2;

    for sy in 0..draw_h as i32 {
        let dy = off_y + sy;
        if dy < 0 || dy >= ch as i32 {
            continue;
        }
        for sx in 0..draw_w as i32 {
            let dx = off_x + sx;
            if dx < 0 || dx >= cw as i32 {
                continue;
            }
            let p = resized.get_pixel(sx as u32, sy as u32);
            let alpha = p[3] as f32 / 255.0;
            if alpha <= 0.001 {
                continue;
            }
            let idx = ((dy as usize * cw as usize) + dx as usize) * 4;
            let inv = 1.0 - alpha;
            canvas_rgba[idx] = (p[0] as f32 * alpha + canvas_rgba[idx] as f32 * inv) as u8;
            canvas_rgba[idx + 1] = (p[1] as f32 * alpha + canvas_rgba[idx + 1] as f32 * inv) as u8;
            canvas_rgba[idx + 2] = (p[2] as f32 * alpha + canvas_rgba[idx + 2] as f32 * inv) as u8;
        }
    }
}

fn draw_text_overlay(
    canvas_rgba: &mut [u8],
    cw: u32,
    ch: u32,
    cfg: &IdleSceneConfig,
    text_scale: f32,
    font: &FontVec,
) {
    let scale = PxScale::from((cfg.text_size * text_scale).clamp(10.0, 120.0));
    let scaled = font.as_scaled(scale);
    let line_height = (scaled.height() * 1.25).max(scale.y);
    let lines: Vec<&str> = cfg.text.lines().collect();
    if lines.is_empty() {
        return;
    }

    let total_h = line_height * lines.len() as f32;
    let start_y = match cfg.text_position {
        TextPosition::Top => (ch as f32 * 0.08) + scaled.ascent(),
        TextPosition::Center => ((ch as f32 - total_h) * 0.5) + scaled.ascent(),
        TextPosition::Bottom => (ch as f32 * 0.90) - total_h + scaled.ascent(),
    };

    for (line_idx, line) in lines.iter().enumerate() {
        let mut line_w = 0.0f32;
        let mut prev_glyph = None;
        for ch_char in line.chars() {
            let gid = scaled.glyph_id(ch_char);
            if let Some(prev) = prev_glyph {
                line_w += scaled.kern(prev, gid);
            }
            line_w += scaled.h_advance(gid);
            prev_glyph = Some(gid);
        }

        let start_x = (cw as f32 - line_w) * 0.5;
        let baseline_y = start_y + line_idx as f32 * line_height;

        render_line(
            canvas_rgba,
            cw,
            ch,
            &scaled,
            line,
            start_x + 1.5,
            baseline_y + 1.5,
            [0, 0, 0],
            0.75,
        );
        render_line(
            canvas_rgba,
            cw,
            ch,
            &scaled,
            line,
            start_x,
            baseline_y,
            cfg.text_color,
            1.0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_line<F: Font>(
    canvas_rgba: &mut [u8],
    cw: u32,
    ch: u32,
    scaled: &ab_glyph::PxScaleFont<&F>,
    line: &str,
    start_x: f32,
    baseline_y: f32,
    color: [u8; 3],
    opacity: f32,
) {
    let mut cursor_x = start_x;
    let mut prev_glyph = None;
    for ch_char in line.chars() {
        let gid = scaled.glyph_id(ch_char);
        if let Some(prev) = prev_glyph {
            cursor_x += scaled.kern(prev, gid);
        }
        let glyph = gid.with_scale_and_position(scaled.scale(), point(cursor_x, baseline_y));
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px < 0 || py < 0 || px >= cw as i32 || py >= ch as i32 {
                    return;
                }
                let a = (cov * opacity).clamp(0.0, 1.0);
                if a <= 0.001 {
                    return;
                }
                let idx = (py as usize * cw as usize + px as usize) * 4;
                let inv = 1.0 - a;
                canvas_rgba[idx] = (color[0] as f32 * a + canvas_rgba[idx] as f32 * inv) as u8;
                canvas_rgba[idx + 1] =
                    (color[1] as f32 * a + canvas_rgba[idx + 1] as f32 * inv) as u8;
                canvas_rgba[idx + 2] =
                    (color[2] as f32 * a + canvas_rgba[idx + 2] as f32 * inv) as u8;
            });
        }
        cursor_x += scaled.h_advance(gid);
        prev_glyph = Some(gid);
    }
}
