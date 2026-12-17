use gpui::RenderImage;
use image::{Frame, RgbaImage};
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(target_os = "macos")]
use objc2_app_kit::{NSImage, NSWorkspace};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

// 64x64px = 2x Retina crisp for 24-34pt icons while using 56% less RAM & GPU atlas memory than 96px.
const ICON_PX: u32 = 64;

/// Thread-safe cache of rasterized macOS app icons ready for zero-overhead GPU rendering in GPUI.
#[derive(Default)]
pub struct IconCache {
    by_path: RwLock<HashMap<String, Option<Arc<RenderImage>>>>,
    start_icon: RwLock<Option<Arc<RenderImage>>>,
}

impl IconCache {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Fast O(1) read used inside GPUI `render()`. Never blocks on disk I/O.
    pub fn get(&self, path: &str) -> Option<Arc<RenderImage>> {
        self.by_path.read().get(path).cloned().flatten()
    }

    /// Returns true if `path` has already been attempted (cached hit or miss).
    pub fn contains(&self, path: &str) -> bool {
        self.by_path.read().contains_key(path)
    }

    /// Synchronously load & cache an icon if not present yet. Call from background threads!
    pub fn load_if_missing(&self, path: &str) -> bool {
        if path.is_empty() || self.contains(path) {
            return false;
        }
        let img = extract_app_icon_render_image(path, ICON_PX);
        self.by_path.write().insert(path.to_string(), img);
        true
    }

    /// Preload a batch of app paths. Returns how many new icons were loaded.
    pub fn preload_batch(&self, paths: &[String]) -> usize {
        let mut loaded = 0;
        for p in paths {
            if self.load_if_missing(p) {
                loaded += 1;
            }
        }
        loaded
    }

    /// Get the cached Start Menu icon (macOS Apps.app / Launchpad.app or procedural 3x3 icon).
    pub fn get_start_icon(&self) -> Option<Arc<RenderImage>> {
        if let Some(icon) = self.start_icon.read().clone() {
            return Some(icon);
        }
        let icon = crate::macos::apps::find_start_icon_app_path()
            .and_then(|p| extract_app_icon_render_image(&p, ICON_PX))
            .or_else(|| Some(build_fallback_start_icon(ICON_PX)));
        *self.start_icon.write() = icon.clone();
        icon
    }
}

/// Convert premultiplied RGBA8 pixel buffer (from CGBitmapContext) into straight BGRA8 RenderImage.
fn premultiplied_rgba_to_render_image(mut rgba: Vec<u8>, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a == 255 {
            px.swap(0, 2);
        } else {
            let af = a as u32;
            let r = ((px[0] as u32 * 255 + af / 2) / af).min(255) as u8;
            let g = ((px[1] as u32 * 255 + af / 2) / af).min(255) as u8;
            let b = ((px[2] as u32 * 255 + af / 2) / af).min(255) as u8;
            px[0] = b;
            px[1] = g;
            px[2] = r;
        }
    }

    let img = RgbaImage::from_raw(width, height, rgba)?;
    let frame = Frame::new(img);
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1))))
}

#[cfg(target_os = "macos")]
fn extract_app_icon_render_image(app_path: &str, size_px: u32) -> Option<Arc<RenderImage>> {
    objc2::rc::autoreleasepool(|_| extract_app_icon_render_image_inner(app_path, size_px))
}

#[cfg(target_os = "macos")]
fn extract_app_icon_render_image_inner(app_path: &str, size_px: u32) -> Option<Arc<RenderImage>> {
    use core::ffi::c_void;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGInterpolationQuality};

    let workspace = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(app_path);
    let ns_image: objc2::rc::Retained<NSImage> = workspace.iconForFile(&ns_path);

    let mut proposed = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(size_px as f64, size_px as f64),
    );
    let cg_image = unsafe {
        ns_image.CGImageForProposedRect_context_hints(&mut proposed, None, None)
    }?;

    let w = size_px as usize;
    let h = size_px as usize;
    let bytes_per_row = w * 4;
    let mut buf = vec![0u8; bytes_per_row * h];

    let color_space = CGColorSpace::new_device_rgb()?;
    // kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (0 << 12) => R, G, B, A bytes in memory
    let bitmap_info: u32 = 1;

    let ctx = unsafe {
        CGBitmapContextCreate(
            buf.as_mut_ptr() as *mut c_void,
            w,
            h,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }?;

    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    let draw_rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(size_px as f64, size_px as f64),
    );
    CGContext::draw_image(Some(&ctx), draw_rect, Some(&cg_image));

    premultiplied_rgba_to_render_image(buf, size_px, size_px)
}

#[cfg(not(target_os = "macos"))]
fn extract_app_icon_render_image(_app_path: &str, _size_px: u32) -> Option<Arc<RenderImage>> {
    None
}

/// Crisp fallback 3x3 colorful macOS Apps-style Start icon if Apps.app / Launchpad.app isn't present.
fn build_fallback_start_icon(size_px: u32) -> Arc<RenderImage> {
    let w = size_px;
    let h = size_px;
    let mut bgra = vec![0u8; (w * h * 4) as usize];

    let wf = w as f32;
    let pad = wf * 0.08;
    let rad = wf * 0.22;

    // 3x3 dot colors (R, G, B)
    let dot_colors: [(u8, u8, u8); 9] = [
        (255, 95, 86),   // coral red
        (255, 189, 46),  // warm yellow
        (52, 199, 89),   // green
        (0, 122, 255),   // blue
        (175, 82, 222),  // purple
        (255, 45, 85),   // pink
        (90, 200, 250),  // cyan
        (255, 149, 0),   // orange
        (88, 86, 214),   // indigo
    ];

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Signed distance to rounded squircle card
            let cx = (fx - wf * 0.5).abs();
            let cy = (fy - wf * 0.5).abs();
            let half = wf * 0.5 - pad;
            let dx = (cx - (half - rad)).max(0.0);
            let dy = (cy - (half - rad)).max(0.0);
            let dist = (dx * dx + dy * dy).sqrt() - rad;

            if dist <= 1.0 {
                let card_alpha = (1.0 - dist).clamp(0.0, 1.0);
                let mut r = 242u8;
                let mut g = 242u8;
                let mut b = 247u8;

                // 3x3 colorful rounded tiles inside
                let inner = wf - pad * 2.0 - wf * 0.22;
                let origin = pad + wf * 0.11;
                let cell = inner / 3.0;
                if fx >= origin && fx < origin + inner && fy >= origin && fy < origin + inner {
                    let gx = ((fx - origin) / cell).floor() as usize;
                    let gy = ((fy - origin) / cell).floor() as usize;
                    if gx < 3 && gy < 3 {
                        let lx = (fx - origin) - gx as f32 * cell - cell * 0.5;
                        let ly = (fy - origin) - gy as f32 * cell - cell * 0.5;
                        let tile_half = cell * 0.34;
                        let tile_rad = cell * 0.14;
                        let tdx = (lx.abs() - (tile_half - tile_rad)).max(0.0);
                        let tdy = (ly.abs() - (tile_half - tile_rad)).max(0.0);
                        let tdist = (tdx * tdx + tdy * tdy).sqrt() - tile_rad;
                        if tdist <= 0.8 {
                            let blend = (0.8 - tdist).clamp(0.0, 1.0);
                            let (cr, cg, cb) = dot_colors[gy * 3 + gx];
                            r = ((r as f32) * (1.0 - blend) + (cr as f32) * blend) as u8;
                            g = ((g as f32) * (1.0 - blend) + (cg as f32) * blend) as u8;
                            b = ((b as f32) * (1.0 - blend) + (cb as f32) * blend) as u8;
                        }
                    }
                }

                let idx = ((y * w + x) * 4) as usize;
                bgra[idx] = b;
                bgra[idx + 1] = g;
                bgra[idx + 2] = r;
                bgra[idx + 3] = (card_alpha * 255.0) as u8;
            }
        }
    }

    let img = RgbaImage::from_raw(w, h, bgra).expect("valid fallback icon dimensions");
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(img), 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_premultiplied_rgba_to_straight_bgra() {
        // Pixel 0: opaque red (255, 0, 0, 255) -> BGRA (0, 0, 255, 255)
        // Pixel 1: 50% premultiplied green (0, 64, 0, 128) -> BGRA (0, 128, 0, 128)
        let rgba = vec![255, 0, 0, 255, 0, 64, 0, 128];
        let img = premultiplied_rgba_to_render_image(rgba, 2, 1).expect("image created");
        let bytes = img.as_bytes(0).expect("frame bytes");
        assert_eq!(&bytes[0..4], &[0, 0, 255, 255]);
        assert_eq!(bytes[4], 0);
        assert!((bytes[5] as i32 - 128).abs() <= 1);
        assert_eq!(bytes[6], 0);
        assert_eq!(bytes[7], 128);
    }

    #[test]
    fn builds_fallback_start_icon() {
        let icon = build_fallback_start_icon(64);
        assert_eq!(icon.as_bytes(0).unwrap().len(), 64 * 64 * 4);
    }
}
