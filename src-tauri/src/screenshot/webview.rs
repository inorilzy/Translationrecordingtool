//! Non-Windows WebView screenshot selection adapter.
#![cfg(not(windows))]

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose, Engine as _};
use screenshots::image::{DynamicImage, ImageOutputFormat};
use screenshots::Screen;
use serde::Deserialize;
use std::io::Cursor;
use tauri::{Emitter, Listener, Manager, Position, Size};
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};

use super::{
    normalize_area, selection_payload_slot, CaptureArea, CaptureResult, SelectionScreenPreview,
    SelectionStartPayload,
};

const SELECTION_WINDOW_LABEL: &str = "screenshot-selection";
const SELECTION_TIMEOUT: Duration = Duration::from_secs(60);
const SELECTION_READY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", content = "area", rename_all = "camelCase")]
enum SelectionEvent {
    Completed(CaptureArea),
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
struct VirtualDesktopBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

struct SelectionWindow {
    window: tauri::WebviewWindow,
    is_new: bool,
}

#[cfg(target_os = "macos")]
fn ensure_screen_capture_permission() -> Result<(), String> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    // Without Screen Recording permission CGWindowListCreateImage still
    // succeeds, but every pixel is black. Preflight turns that silent failure
    // into an actionable prompt instead of showing an empty selection overlay.
    if unsafe { CGPreflightScreenCaptureAccess() } {
        return Ok(());
    }
    if unsafe { CGRequestScreenCaptureAccess() } {
        return Ok(());
    }

    // tccd refuses to prompt for ad-hoc signed apps ("does not allow
    // prompting"), so the app never shows up in the list by itself. Open the
    // exact settings pane and reveal this bundle in Finder so the user can add
    // it with "+" or by dragging it into the list.
    open_screen_recording_settings();
    Err("未获得屏幕录制权限。已为你打开“系统设置 → 隐私与安全性 → 屏幕与系统音频录制”：请点击列表下方的“+”选择 translation-tool（或把 Finder 中已选中的 translation-tool 拖进列表），打开开关后退出并重新打开本应用".to_string())
}

#[cfg(target_os = "macos")]
fn open_screen_recording_settings() {
    use std::process::Command;

    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .spawn();

    let bundle = std::env::current_exe().ok().and_then(|exe| {
        exe.ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .map(std::path::Path::to_path_buf)
    });
    if let Some(bundle) = bundle {
        let _ = Command::new("open").arg("-R").arg(bundle).spawn();
    }
}

pub fn select_and_capture_with_area(app: tauri::AppHandle) -> Result<CaptureResult, String> {
    #[cfg(target_os = "macos")]
    ensure_screen_capture_permission()?;

    let (bounds, payload, frames) = capture_desktop()?;
    store_selection_payload(payload)?;
    let result = wait_for_selection(&app, bounds);
    // Covers early errors (window creation, positioning, readiness) as well as ESC/timeouts.
    clear_selection_payload();
    if let Some(window) = app.get_webview_window(SELECTION_WINDOW_LABEL) {
        let _ = window.hide();
        let _ = window.emit("screenshot-selection-clear", ());
    }
    let area = result?;
    let cropped = crop_desktop(&frames, area)?;
    let image_base64 = super::encode_png_data_url(&cropped)?;
    Ok(CaptureResult { image_base64, area })
}

fn wait_for_selection(
    app: &tauri::AppHandle,
    bounds: VirtualDesktopBounds,
) -> Result<CaptureArea, String> {
    let selection_window = ensure_selection_window(app, bounds)?;
    let window = selection_window.window;
    let ready_result = if selection_window.is_new {
        wait_for_selection_window_ready(&window)
    } else {
        reload_selection_window(&window)
    };

    if let Err(error) = ready_result {
        return Err(error);
    }

    let (tx, rx) = mpsc::channel::<SelectionEvent>();

    let completed_tx = tx.clone();
    let completed_listener = window.listen("screenshot-selection-completed", move |event| {
        let payload = event.payload();
        match serde_json::from_str::<CaptureArea>(payload) {
            Ok(area) => {
                let _ = completed_tx.send(SelectionEvent::Completed(area));
            }
            Err(_) => {
                let _ = completed_tx.send(SelectionEvent::Cancelled);
            }
        }
    });

    let cancelled_tx = tx.clone();
    let cancelled_listener = window.listen("screenshot-selection-cancelled", move |_event| {
        let _ = cancelled_tx.send(SelectionEvent::Cancelled);
    });

    if let Err(error) = window.show().and_then(|_| window.set_focus()) {
        window.unlisten(completed_listener);
        window.unlisten(cancelled_listener);
        return Err(error.to_string());
    }

    let started_at = Instant::now();
    let result = loop {
        let remaining = SELECTION_TIMEOUT
            .checked_sub(started_at.elapsed())
            .unwrap_or_default();

        if remaining.is_zero() {
            break Err("截图已超时，请重试".to_string());
        }

        match rx.recv_timeout(remaining) {
            Ok(SelectionEvent::Completed(area)) => break normalize_area(area),
            Ok(SelectionEvent::Cancelled) => break Err("已取消截图选择".to_string()),
            Err(mpsc::RecvTimeoutError::Timeout) => break Err("截图已超时，请重试".to_string()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err("截图选择窗口已关闭".to_string())
            }
        }
    };

    window.unlisten(completed_listener);
    window.unlisten(cancelled_listener);

    result
}

fn ensure_selection_window(
    app: &tauri::AppHandle,
    bounds: VirtualDesktopBounds,
) -> Result<SelectionWindow, String> {
    if let Some(window) = app.get_webview_window(SELECTION_WINDOW_LABEL) {
        position_selection_window(&window, bounds)?;
        return Ok(SelectionWindow {
            window,
            is_new: false,
        });
    }

    let window = tauri::WebviewWindowBuilder::new(
        app,
        SELECTION_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("截图 OCR")
    .position(bounds.x as f64, bounds.y as f64)
    .inner_size(bounds.width as f64, bounds.height as f64)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .transparent(false)
    .visible(false)
    .initialization_script("window.location.hash = '#/screenshot-selection';")
    .build()
    .map_err(|e| e.to_string())?;

    position_selection_window(&window, bounds)?;

    Ok(SelectionWindow {
        window,
        is_new: true,
    })
}

fn position_selection_window(
    window: &tauri::WebviewWindow,
    bounds: VirtualDesktopBounds,
) -> Result<(), String> {
    // CoreGraphics reports display bounds in points on macOS, while Tauri's
    // Physical* units are pixels. Using Physical here on a Retina display would
    // cover only the top-left quarter of the screen (2x scale factor).
    #[cfg(target_os = "macos")]
    {
        window
            .set_position(Position::Logical(LogicalPosition {
                x: bounds.x as f64,
                y: bounds.y as f64,
            }))
            .map_err(|e| e.to_string())?;
        window
            .set_size(Size::Logical(LogicalSize {
                width: bounds.width as f64,
                height: bounds.height as f64,
            }))
            .map_err(|e| e.to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        window
            .set_position(Position::Physical(PhysicalPosition {
                x: bounds.x,
                y: bounds.y,
            }))
            .map_err(|e| e.to_string())?;
        window
            .set_size(Size::Physical(PhysicalSize {
                width: bounds.width,
                height: bounds.height,
            }))
            .map_err(|e| e.to_string())
    }
}

fn wait_for_selection_window_ready(window: &tauri::WebviewWindow) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<()>();
    let listener = window.listen("screenshot-selection-ready", move |_event| {
        let _ = tx.send(());
    });

    let result = rx
        .recv_timeout(SELECTION_READY_TIMEOUT)
        .map_err(|_| "截图选择窗口启动超时，请重试".to_string());

    window.unlisten(listener);
    result
}

fn reload_selection_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<()>();
    let listener = window.listen("screenshot-selection-ready", move |_event| {
        let _ = tx.send(());
    });

    let emit_result = window
        .emit("screenshot-selection-reload", ())
        .map_err(|e| e.to_string());

    let result = emit_result.and_then(|_| {
        rx.recv_timeout(SELECTION_READY_TIMEOUT)
            .map_err(|_| "截图选择窗口刷新超时，请重试".to_string())
    });

    window.unlisten(listener);
    result
}

fn store_selection_payload(payload: SelectionStartPayload) -> Result<(), String> {
    *selection_payload_slot()
        .lock()
        .map_err(|_| "截图快照状态已损坏，请重试".to_string())? = Some(payload);
    Ok(())
}

fn clear_selection_payload() {
    if let Ok(mut payload) = selection_payload_slot().lock() {
        *payload = None;
    }
}

fn virtual_desktop_bounds_from_screens(screens: &[Screen]) -> Result<VirtualDesktopBounds, String> {
    let bounds = screens
        .iter()
        .map(|screen| {
            let info = screen.display_info;

            (
                info.x,
                info.y,
                info.x.saturating_add(info.width as i32),
                info.y.saturating_add(info.height as i32),
            )
        })
        .reduce(|acc, item| {
            (
                acc.0.min(item.0),
                acc.1.min(item.1),
                acc.2.max(item.2),
                acc.3.max(item.3),
            )
        })
        .ok_or_else(|| "未检测到可截图的屏幕".to_string())?;

    if bounds.2 <= bounds.0 || bounds.3 <= bounds.1 {
        return Err("屏幕区域无效，无法启动截图选择".to_string());
    }

    Ok(VirtualDesktopBounds {
        x: bounds.0,
        y: bounds.1,
        width: (bounds.2 - bounds.0) as u32,
        height: (bounds.3 - bounds.1) as u32,
    })
}

struct Frame {
    bounds: VirtualDesktopBounds,
    pixels: DynamicImage,
}

fn capture_desktop() -> Result<(VirtualDesktopBounds, SelectionStartPayload, Vec<Frame>), String> {
    let screens = Screen::all().map_err(|e| format!("无法获取屏幕信息: {}", e))?;
    let bounds = virtual_desktop_bounds_from_screens(&screens)?;
    let mut previews = Vec::new();
    let mut frames = Vec::new();
    for screen in screens {
        let info = screen.display_info;
        let pixels = DynamicImage::ImageRgba8(
            screen
                .capture()
                .map_err(|e| format!("截取屏幕预览失败: {}", e))?,
        );
        previews.push(SelectionScreenPreview {
            x: info.x,
            y: info.y,
            width: info.width,
            height: info.height,
            image: encode_jpeg_data_url(&pixels, 78)?,
        });
        frames.push(Frame {
            bounds: VirtualDesktopBounds {
                x: info.x,
                y: info.y,
                width: info.width,
                height: info.height,
            },
            pixels,
        });
    }
    let payload = SelectionStartPayload {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
        screens: previews,
    };
    Ok((bounds, payload, frames))
}

// The WebView selects in desktop coordinates, but the captured frames can have
// different Retina scales. Stitch the selected intersections at the highest DPI
// in the selection. Never sample the live desktop a second time.
fn crop_desktop(frames: &[Frame], area: CaptureArea) -> Result<DynamicImage, String> {
    use screenshots::image::imageops::{replace, FilterType};
    let area = normalize_area(area)?;
    let mut parts = Vec::new();
    let mut scale = 1.0_f64;
    for frame in frames {
        let b = frame.bounds;
        let x = f64::from(b.x);
        let y = f64::from(b.y);
        let left = area.x.max(x);
        let top = area.y.max(y);
        let right = (area.x + area.width).min(x + f64::from(b.width));
        let bottom = (area.y + area.height).min(y + f64::from(b.height));
        if left >= right || top >= bottom {
            continue;
        }
        let sx = f64::from(frame.pixels.width()) / f64::from(b.width);
        let sy = f64::from(frame.pixels.height()) / f64::from(b.height);
        scale = scale.max(sx).max(sy);
        parts.push((frame, left, top, right, bottom, sx, sy));
    }
    if parts.is_empty() {
        return Err("选区不在屏幕内，请重新框选".into());
    }
    let width = (area.width * scale).round() as u32;
    let height = (area.height * scale).round() as u32;
    if u64::from(width) * u64::from(height) > 64_000_000 {
        return Err("截图区域过大，请缩小选区".into());
    }
    let mut result = DynamicImage::new_rgba8(width, height);
    for (frame, left, top, right, bottom, sx, sy) in parts {
        let x = f64::from(frame.bounds.x);
        let y = f64::from(frame.bounds.y);
        let px = ((left - x) * sx).round() as u32;
        let py = ((top - y) * sy).round() as u32;
        let w = ((right - x) * sx).round() as u32 - px;
        let h = ((bottom - y) * sy).round() as u32 - py;
        let dx = ((left - area.x) * scale).round() as u32;
        let dy = ((top - area.y) * scale).round() as u32;
        let dw = ((right - area.x) * scale).round() as u32 - dx;
        let dh = ((bottom - area.y) * scale).round() as u32 - dy;
        if w == 0 || h == 0 || dw == 0 || dh == 0 {
            continue;
        }
        let mut part = frame.pixels.crop_imm(px, py, w, h);
        if (w, h) != (dw, dh) {
            part = part.resize_exact(dw, dh, FilterType::Triangle);
        }
        replace(&mut result, &part, dx.into(), dy.into());
    }
    Ok(result)
}

#[test]
fn crop_uses_frozen_frames_on_both_sides_of_a_mixed_dpi_boundary() {
    use screenshots::image::{GenericImageView, Rgba, RgbaImage};
    let frame = |x, size, red| Frame {
        bounds: VirtualDesktopBounds {
            x,
            y: 0,
            width: 10,
            height: 10,
        },
        pixels: DynamicImage::ImageRgba8(RgbaImage::from_pixel(size, size, Rgba([red, 1, 2, 255]))),
    };
    let area = CaptureArea {
        x: -3.,
        y: 1.,
        width: 7.,
        height: 4.,
    };
    let frames = [frame(-10, 10, 20), frame(0, 20, 100)];
    let crop = crop_desktop(&frames, area).unwrap();
    assert_eq!(crop.dimensions(), (14, 8));
    assert_eq!(crop.get_pixel(5, 0).0[0], 20);
    assert_eq!(crop.get_pixel(6, 0).0[0], 100);
    assert!(crop_desktop(&frames, CaptureArea { x: 40., ..area }).is_err());
    assert!(crop_desktop(
        &frames,
        CaptureArea {
            width: f64::MAX,
            ..area
        }
    )
    .is_err());
}

fn encode_jpeg_data_url(image: &DynamicImage, quality: u8) -> Result<String, String> {
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, ImageOutputFormat::Jpeg(quality))
        .map_err(|e| format!("截图预览编码失败: {}", e))?;

    Ok(format!(
        "data:image/jpeg;base64,{}",
        general_purpose::STANDARD.encode(bytes.into_inner())
    ))
}
