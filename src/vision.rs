//! Windows screen/window capture and JPEG payload preparation for vision LLMs.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::{RgbImage, RgbaImage, imageops::FilterType};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    SM_CXSCREEN, SM_CYSCREEN,
};

const MAX_WIDTH: u32 = 1_280;
const JPEG_QUALITY: u8 = 80;

#[derive(Clone, Copy, Debug)]
pub enum CaptureTarget {
    ActiveWindow,
    Screen,
}

pub struct ScreenCapture {
    pub base64_jpeg: String,
    pub width: u32,
    pub height: u32,
    pub window_title: String,
    pub capture_ms: u64,
}

/// Capture, downscale and JPEG-encode on a blocking thread.
pub async fn capture(target: CaptureTarget) -> Result<ScreenCapture> {
    tokio::task::spawn_blocking(move || capture_blocking(target))
        .await
        .map_err(|err| anyhow!("vision capture task: {err}"))?
}

/// Capture the screen or active window at full resolution and save it as PNG.
/// Returns `(width, height, window_title)`.
pub async fn save_png(
    target: CaptureTarget,
    path: std::path::PathBuf,
) -> Result<(u32, u32, String)> {
    tokio::task::spawn_blocking(move || {
        let (image, window_title) = match target {
            CaptureTarget::ActiveWindow => capture_active_window().or_else(|err| {
                eprintln!("vision: active window capture failed ({err}); using primary screen");
                capture_primary_screen()
            })?,
            CaptureTarget::Screen => capture_primary_screen()?,
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!(
                    "не удалось создать папку для скриншота: {}",
                    parent.display()
                )
            })?;
        }
        let (width, height) = image.dimensions();
        image
            .save_with_format(&path, image::ImageFormat::Png)
            .with_context(|| format!("не удалось сохранить скриншот: {}", path.display()))?;
        Ok((width, height, window_title))
    })
    .await
    .map_err(|err| anyhow!("screenshot task: {err}"))?
}

fn capture_blocking(target: CaptureTarget) -> Result<ScreenCapture> {
    let started = std::time::Instant::now();
    let (image, window_title) = match target {
        CaptureTarget::ActiveWindow => capture_active_window().or_else(|err| {
            eprintln!("vision: active window capture failed ({err}); using primary screen");
            capture_primary_screen()
        })?,
        CaptureTarget::Screen => capture_primary_screen()?,
    };
    let image = downscale(image);
    let (width, height) = image.dimensions();
    let jpeg = encode_jpeg(&image, JPEG_QUALITY)?;
    let base64_jpeg = base64::engine::general_purpose::STANDARD.encode(jpeg);
    let capture_ms = started.elapsed().as_millis() as u64;
    Ok(ScreenCapture {
        base64_jpeg,
        width,
        height,
        window_title,
        capture_ms,
    })
}

fn capture_active_window() -> Result<(RgbaImage, String)> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        bail!("нет активного окна");
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect)? };
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        bail!("пустой размер активного окна");
    }

    let len = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    let mut title = vec![0u16; len + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..copied]);

    let image = capture_rect(rect.left, rect.top, width, height)?;
    Ok((image, title))
}

fn capture_primary_screen() -> Result<(RgbaImage, String)> {
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if width <= 0 || height <= 0 {
        bail!("не удалось определить размер экрана");
    }
    let image = capture_rect(0, 0, width, height)?;
    Ok((image, String::new()))
}

/// GDI screen capture into RGBA. All GDI handles are released on every path.
fn capture_rect(left: i32, top: i32, width: i32, height: i32) -> Result<RgbaImage> {
    let screen = unsafe { GetDC(None) };
    if screen.0.is_null() {
        bail!("GetDC failed");
    }
    let memory = unsafe { CreateCompatibleDC(Some(screen)) };
    if memory.0.is_null() {
        unsafe { ReleaseDC(None, screen) };
        bail!("CreateCompatibleDC failed");
    }
    let bitmap = unsafe { CreateCompatibleBitmap(screen, width, height) };
    if bitmap.0.is_null() {
        unsafe {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
        }
        bail!("CreateCompatibleBitmap failed");
    }

    let old: HGDIOBJ = unsafe { SelectObject(memory, bitmap.into()) };
    let blt = unsafe {
        BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            left,
            top,
            SRCCOPY,
        )
    }
    .map_err(|err| anyhow!("BitBlt: {err}"));

    let result = blt.and_then(|()| {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative height requests top-down rows.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        let scanned = unsafe {
            GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(bgra.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        if scanned == 0 {
            bail!("GetDIBits failed");
        }
        let mut rgba = Vec::with_capacity(bgra.len());
        for pixel in bgra.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        RgbaImage::from_raw(width as u32, height as u32, rgba)
            .context("не удалось собрать RGBA-изображение")
    });

    unsafe {
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
    result
}

fn downscale(image: RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    if width <= MAX_WIDTH {
        return image;
    }
    let new_height = ((height as f64 * MAX_WIDTH as f64 / width as f64).round() as u32).max(1);
    image::imageops::resize(&image, MAX_WIDTH, new_height, FilterType::Triangle)
}

fn encode_jpeg(image: &RgbaImage, quality: u8) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for pixel in image.pixels() {
        let [r, g, b, _] = pixel.0;
        rgb.extend_from_slice(&[r, g, b]);
    }
    let rgb = RgbImage::from_raw(width, height, rgb).context("RGB buffer size mismatch")?;
    let mut buffer = Vec::new();
    JpegEncoder::new_with_quality(&mut buffer, quality)
        .encode_image(&rgb)
        .context("JPEG encode failed")?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, Rgba};

    fn sample(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 120, 255])
        })
    }

    #[test]
    fn downscales_wide_images_preserving_aspect() {
        let image = downscale(sample(2_000, 500));
        assert_eq!(image.dimensions(), (1_280, 320));

        let small = downscale(sample(800, 600));
        assert_eq!(small.dimensions(), (800, 600));
    }

    #[test]
    fn encodes_valid_jpeg() {
        let image = downscale(sample(2_000, 500));
        let jpeg = encode_jpeg(&image, 80).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.ends_with(&[0xff, 0xd9]));

        let decoded = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(decoded.dimensions(), (1_280, 320));
    }

    /// Manual check against the real desktop; skipped in CI.
    #[test]
    #[ignore = "manual: captures the live desktop"]
    fn manual_capture_smoke() {
        let screen = capture_blocking(CaptureTarget::Screen).unwrap();
        assert!(screen.width > 0 && screen.height > 0);
        assert!(!screen.base64_jpeg.is_empty());

        let window = capture_blocking(CaptureTarget::ActiveWindow).unwrap();
        assert!(window.width > 0 && window.height > 0);
    }
}
