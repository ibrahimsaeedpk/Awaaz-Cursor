use std::sync::mpsc;
use std::time::Duration;

use awaaz_core_types::context::{MAX_IMAGE_BYTES, ScreenshotContext};
use awaaz_core_types::target::{MonitorGeometry, Point};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, RgbImage, Rgba, RgbaImage};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

const MAX_LONG_EDGE: u32 = 1568;
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const JPEG_QUALITY: u8 = 80;

type FrameSender = mpsc::Sender<Result<ScreenshotContext, String>>;
type FrameFlags = (FrameSender, Point, MonitorGeometry, bool);

struct OneFrameCapture {
    flags: FrameFlags,
}

impl GraphicsCaptureApiHandler for OneFrameCapture {
    type Flags = FrameFlags;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { flags: ctx.flags })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame<'_>,
        capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let (sender, cursor, monitor, explain) = &self.flags;
        let result = encode_frame(frame, *cursor, *monitor, *explain);
        let _ = sender.send(result);
        capture_control.stop();
        Ok(())
    }
}

pub(crate) fn capture_monitor(
    monitor: Monitor,
    cursor: Point,
    geometry: MonitorGeometry,
) -> Result<ScreenshotContext, String> {
    capture_monitor_mode(monitor, cursor, geometry, false)
}

pub(crate) fn capture_explain_region(
    monitor: Monitor,
    cursor: Point,
    geometry: MonitorGeometry,
) -> Result<ScreenshotContext, String> {
    capture_monitor_mode(monitor, cursor, geometry, true)
}

fn capture_monitor_mode(
    monitor: Monitor,
    cursor: Point,
    geometry: MonitorGeometry,
    explain: bool,
) -> Result<ScreenshotContext, String> {
    let (sender, receiver) = mpsc::channel();
    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Exclude,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        (sender, cursor, geometry, explain),
    );
    let control = OneFrameCapture::start_free_threaded(settings)
        .map_err(|_| "The screen could not be captured.".to_owned())?;

    let result = receiver.recv_timeout(FRAME_TIMEOUT);
    let _ = control.stop();
    match result {
        Ok(result) => result,
        Err(_) => Err("The screen capture timed out.".to_owned()),
    }
}

fn encode_frame(
    frame: &mut Frame<'_>,
    cursor: Point,
    monitor: MonitorGeometry,
    explain: bool,
) -> Result<ScreenshotContext, String> {
    if frame.color_format() != ColorFormat::Rgba8
        || frame.width() != monitor.width
        || frame.height() != monitor.height
    {
        return Err("The captured screen geometry is invalid.".to_owned());
    }
    let source_width = frame.width() as usize;
    let source_height = frame.height() as usize;
    let expected = source_width
        .checked_mul(source_height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "The captured screen is too large.".to_owned())?;
    if expected > 160 * 1024 * 1024 {
        return Err("The captured screen is too large.".to_owned());
    }

    let mut padding = Vec::new();
    let buffer = frame
        .buffer()
        .map_err(|_| "The captured pixels could not be read.".to_owned())?;
    let pixels = buffer.as_nopadding_buffer(&mut padding);
    if pixels.len() != expected {
        return Err("The captured pixel buffer is invalid.".to_owned());
    }

    let (owned_crop, pixels, source_width, source_height, cursor_monitor) = if explain {
        let crop = explain_crop(cursor, monitor);
        let cropped = crop_rgba(
            pixels,
            source_width as u32,
            source_height as u32,
            crop,
            monitor,
        )?;
        (
            cropped,
            &[][..],
            crop.width as u32,
            crop.height as u32,
            MonitorGeometry {
                left: crop.x,
                top: crop.y,
                width: crop.width as u32,
                height: crop.height as u32,
                scale: 1.0,
            },
        )
    } else {
        (
            Vec::new(),
            pixels,
            source_width as u32,
            source_height as u32,
            monitor,
        )
    };
    let pixels = if explain {
        owned_crop.as_slice()
    } else {
        pixels
    };
    let (width, height) = output_dimensions(source_width, source_height);
    let mut image = resize_rgba(pixels, source_width, source_height, width, height);
    draw_crosshair(&mut image, cursor, cursor_monitor);
    let rgb = RgbImage::from_fn(width, height, |x, y| {
        let pixel = image.get_pixel(x, y).0;
        image::Rgb([pixel[0], pixel[1], pixel[2]])
    });
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(rgb.as_raw(), width, height, ExtendedColorType::Rgb8)
        .map_err(|_| "The screen image could not be encoded.".to_owned())?;
    if jpeg.len() > MAX_IMAGE_BYTES {
        return Err("The screen image exceeds the safe size limit.".to_owned());
    }

    Ok(ScreenshotContext {
        mime: "image/jpeg".to_owned(),
        width,
        height,
        scale_back: source_width as f64 / width as f64,
        base64: BASE64.encode(jpeg),
    })
}

fn explain_crop(cursor: Point, monitor: MonitorGeometry) -> awaaz_core_types::target::Rect {
    let width = (monitor.width.min(600) as i64).min(monitor.height as i64 * 3 / 2) as i32;
    let height = ((width as i64 * 2 + 3) / 3).clamp(1, 400) as i32;
    let local_x = cursor.x.saturating_sub(monitor.left);
    let local_y = cursor.y.saturating_sub(monitor.top);
    let x = (local_x as i64 - width as i64 / 2)
        .clamp(0, (monitor.width as i64 - width as i64).max(0)) as i32;
    let y = (local_y as i64 - height as i64 / 2)
        .clamp(0, (monitor.height as i64 - height as i64).max(0)) as i32;
    awaaz_core_types::target::Rect::new(
        monitor.left.saturating_add(x),
        monitor.top.saturating_add(y),
        width,
        height,
    )
}

fn crop_rgba(
    source: &[u8],
    width: u32,
    height: u32,
    crop: awaaz_core_types::target::Rect,
    monitor: MonitorGeometry,
) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "The captured screen is too large.".to_owned())?;
    if source.len() != expected || crop.width <= 0 || crop.height <= 0 {
        return Err("The captured screen crop is invalid.".to_owned());
    }
    let local_x = crop.x.checked_sub(monitor.left);
    let local_y = crop.y.checked_sub(monitor.top);
    let (Some(local_x), Some(local_y)) = (local_x, local_y) else {
        return Err("The captured screen crop is outside the monitor.".to_owned());
    };
    let right = (local_x as i64)
        .checked_add(crop.width as i64)
        .ok_or_else(|| "The captured screen crop is invalid.".to_owned())?;
    let bottom = (local_y as i64)
        .checked_add(crop.height as i64)
        .ok_or_else(|| "The captured screen crop is invalid.".to_owned())?;
    if local_x < 0
        || local_y < 0
        || right > width as i64
        || bottom > height as i64
        || right > monitor.width as i64
        || bottom > monitor.height as i64
    {
        return Err("The captured screen crop is outside the monitor.".to_owned());
    }
    let capacity = (crop.width as usize)
        .checked_mul(crop.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "The captured screen crop is too large.".to_owned())?;
    let mut output = Vec::with_capacity(capacity);
    for y in 0..crop.height {
        let source_y = (local_y + y) as usize;
        let start = (source_y * width as usize + local_x as usize) * 4;
        let end = start + crop.width as usize * 4;
        output.extend_from_slice(&source[start..end]);
    }
    Ok(output)
}

fn output_dimensions(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    if width.max(height) <= MAX_LONG_EDGE {
        return (width, height);
    }
    if width >= height {
        (
            MAX_LONG_EDGE,
            ((height as u64 * MAX_LONG_EDGE as u64 + width as u64 / 2) / width as u64)
                .clamp(1, MAX_LONG_EDGE as u64) as u32,
        )
    } else {
        (
            ((width as u64 * MAX_LONG_EDGE as u64 + height as u64 / 2) / height as u64)
                .clamp(1, MAX_LONG_EDGE as u64) as u32,
            MAX_LONG_EDGE,
        )
    }
}

fn resize_rgba(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
) -> RgbaImage {
    let mut output = RgbaImage::new(width, height);
    for y in 0..height {
        let source_y = ((y as f32 + 0.5) * source_height as f32 / height as f32 - 0.5)
            .clamp(0.0, source_height.saturating_sub(1) as f32);
        let y0 = source_y.floor() as u32;
        let y1 = y0.saturating_add(1).min(source_height.saturating_sub(1));
        let fy = source_y - y0 as f32;
        for x in 0..width {
            let source_x = ((x as f32 + 0.5) * source_width as f32 / width as f32 - 0.5)
                .clamp(0.0, source_width.saturating_sub(1) as f32);
            let x0 = source_x.floor() as u32;
            let x1 = x0.saturating_add(1).min(source_width.saturating_sub(1));
            let fx = source_x - x0 as f32;
            let top = interpolate(source, source_width, x0, x1, y0, fx);
            let bottom = interpolate(source, source_width, x0, x1, y1, fx);
            let mut pixel = [0u8; 4];
            for channel in 0..4 {
                pixel[channel] = (top[channel] * (1.0 - fy) + bottom[channel] * fy)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            output.put_pixel(x, y, Rgba(pixel));
        }
    }
    output
}

fn interpolate(source: &[u8], stride: u32, x0: u32, x1: u32, y: u32, weight: f32) -> [f32; 4] {
    let left = (y as usize * stride as usize + x0 as usize) * 4;
    let right = (y as usize * stride as usize + x1 as usize) * 4;
    let mut result = [0.0f32; 4];
    for channel in 0..4 {
        result[channel] = source[left + channel] as f32 * (1.0 - weight)
            + source[right + channel] as f32 * weight;
    }
    result
}

fn draw_crosshair(image: &mut RgbaImage, cursor: Point, monitor: MonitorGeometry) {
    let x = ((cursor.x as i64 - monitor.left as i64) * image.width() as i64 / monitor.width as i64)
        as i32;
    let y = ((cursor.y as i64 - monitor.top as i64) * image.height() as i64 / monitor.height as i64)
        as i32;
    let width = image.width() as i32;
    let height = image.height() as i32;
    if x < 0 || y < 0 || x >= width || y >= height {
        return;
    }

    for offset in -10..=10 {
        set_pixel(image, x + offset, y, Rgba([255, 255, 255, 255]));
        set_pixel(image, x, y + offset, Rgba([255, 255, 255, 255]));
        if offset.abs() > 6 {
            set_pixel(image, x + offset, y, Rgba([20, 24, 32, 255]));
            set_pixel(image, x, y + offset, Rgba([20, 24, 32, 255]));
        }
    }
    for dy in -5..=5 {
        for dx in -5..=5 {
            let distance = dx * dx + dy * dy;
            if (20..=36).contains(&distance) {
                set_pixel(image, x + dx, y + dy, Rgba([255, 72, 72, 255]));
            }
        }
    }
    set_pixel(image, x, y, Rgba([20, 24, 32, 255]));
}

fn set_pixel(image: &mut RgbaImage, x: i32, y: i32, pixel: Rgba<u8>) {
    if x >= 0 && y >= 0 && (x as u32) < image.width() && (y as u32) < image.height() {
        image.put_pixel(x as u32, y as u32, pixel);
    }
}

#[cfg(test)]
mod tests {
    use super::{draw_crosshair, output_dimensions, resize_rgba};
    use awaaz_core_types::target::{MonitorGeometry, Point};
    use image::RgbaImage;

    #[test]
    fn preserves_aspect_ratio_within_screenshot_limit() {
        assert_eq!(output_dimensions(1920, 1080), (1568, 882));
        assert_eq!(output_dimensions(1080, 1920), (882, 1568));
        assert_eq!(output_dimensions(640, 480), (640, 480));
        assert_eq!(output_dimensions(u32::MAX, 1).1, 1);
    }

    #[test]
    fn resizes_untrusted_rgba_buffers() {
        let source = [255, 0, 0, 255, 0, 0, 255, 255];
        let image = resize_rgba(&source, 2, 1, 4, 1);
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(image.get_pixel(3, 0).0, [0, 0, 255, 255]);
        assert_eq!(image.get_pixel(1, 0).0[0], 191);
    }

    #[test]
    fn crosshair_uses_physical_monitor_coordinates() {
        let monitor = MonitorGeometry {
            left: -1920,
            top: 0,
            width: 3840,
            height: 2160,
            scale: 1.0,
        };
        let mut image = RgbaImage::new(1920, 1080);
        draw_crosshair(&mut image, Point { x: 0, y: 1080 }, monitor);
        assert_eq!(image.get_pixel(960, 540).0, [20, 24, 32, 255]);
        assert_ne!(image.get_pixel(950, 540).0, [0, 0, 0, 0]);
    }
}
