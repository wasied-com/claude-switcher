//! Capture of the real webview of a window, for the parity bench (`--parity`): what the window really draws, at a
//! device scale factor of 2 like the mockup shots, whatever the screen (the Mac mini has a 1x screen, the PCs vary).
//!
//! - macOS: WKWebView `_setOverrideDeviceScaleFactor:` (the WebKit test hook that renders at a given scale) then
//!   `takeSnapshotWithConfiguration:completionHandler:`.
//! - Windows: WebView2 `RasterizationScale = 2` (monitor scale changes ignored) then `CapturePreview` as PNG.
//!
//! Only the parity mode uses this module; the app itself never captures anything.

use std::sync::mpsc;
use std::time::Duration;

use tauri::{Runtime, WebviewWindow};

const WAIT: Duration = Duration::from_secs(10);

/// Size of the parity window, in CSS pixels: wide and high enough for every mockup shot (the Windows notification is
/// the widest, the popover the highest). The shots are cropped from its top left corner.
pub const PARITY_SIZE: (f64, f64) = (420.0, 510.0);

/// Makes the webview render at a device scale factor of 2.
pub fn prepare<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    platform::prepare(window)
}

/// PNG of the webview once its drawing is stable: two captures 200 ms apart give the same image (a capture taken
/// right after a navigation can still show the previous paint).
pub fn capture_stable<R: Runtime>(window: &WebviewWindow<R>) -> Result<Vec<u8>, String> {
    let mut last = capture(window)?;
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(200));
        let next = capture(window)?;
        if next == last {
            return Ok(next);
        }
        last = next;
    }
    Err("the webview drawing never settled".into())
}

/// PNG of the webview as it is drawn now.
pub fn capture<R: Runtime>(window: &WebviewWindow<R>) -> Result<Vec<u8>, String> {
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
    platform::capture(window, tx)?;
    rx.recv_timeout(WAIT)
        .map_err(|_| "the webview capture did not come back".to_owned())?
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel, MainThreadMarker};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError};
    use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};

    pub fn prepare<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        window
            .with_webview(move |pw| {
                // SAFETY: on macOS `inner()` is the WKWebView of this window, alive for the closure.
                let view = unsafe { &*(pw.inner() as *const AnyObject) };
                let hook = sel!(_setOverrideDeviceScaleFactor:);
                let supported: bool = unsafe { msg_send![view, respondsToSelector: hook] };
                if supported {
                    let _: () = unsafe { msg_send![view, _setOverrideDeviceScaleFactor: 2.0f64] };
                }
                let _ = tx.send(supported);
            })
            .map_err(|e| e.to_string())?;
        match rx.recv_timeout(WAIT) {
            Ok(true) => Ok(()),
            Ok(false) => Err("this WebKit has no device scale override".into()),
            Err(_) => Err("the webview did not answer".into()),
        }
    }

    fn png_of(image: &NSImage) -> Option<Vec<u8>> {
        let tiff = image.TIFFRepresentation()?;
        let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
        let props = NSDictionary::new();
        // SAFETY: an empty property dictionary is valid for every file type.
        let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }?;
        Some(png.to_vec())
    }

    pub fn capture<R: Runtime>(
        window: &WebviewWindow<R>,
        tx: mpsc::Sender<Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        window
            .with_webview(move |pw| {
                // SAFETY: on macOS `inner()` is the WKWebView of this window, alive for the closure.
                let view = unsafe { &*(pw.inner() as *const WKWebView) };
                let Some(mtm) = MainThreadMarker::new() else {
                    let _ = tx.send(Err("not on the main thread".into()));
                    return;
                };
                let config = unsafe { WKSnapshotConfiguration::new(mtm) };
                let done = tx.clone();
                let handler = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
                    // SAFETY: WebKit passes a valid image or null.
                    let result = unsafe { image.as_ref() }
                        .and_then(png_of)
                        .ok_or_else(|| "WebKit returned no image".to_owned());
                    let _ = done.send(result);
                });
                unsafe { view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &handler) };
            })
            .map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller3, COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    };
    use windows::core::Interface;
    use windows::Win32::System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    pub fn prepare<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
        // The webview's bounds are in physical pixels: 2 physical pixels per CSS pixel at a rasterization scale of 2.
        window
            .set_size(tauri::PhysicalSize::new(PARITY_SIZE.0 * 2.0, PARITY_SIZE.1 * 2.0))
            .map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        window
            .with_webview(move |pw| {
                let result = unsafe {
                    pw.controller().cast::<ICoreWebView2Controller3>().and_then(|c| {
                        c.SetShouldDetectMonitorScaleChanges(false)?;
                        c.SetRasterizationScale(2.0)
                    })
                };
                let _ = tx.send(result.map_err(|e| e.to_string()));
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(WAIT)
            .map_err(|_| "the webview did not answer".to_owned())?
    }

    fn read_all(stream: &IStream) -> windows::core::Result<Vec<u8>> {
        unsafe {
            stream.Seek(0, STREAM_SEEK_SET, None)?;
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG_NONAME)?;
            let mut buf = vec![0u8; stat.cbSize as usize];
            let mut read = 0u32;
            stream
                .Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read))
                .ok()?;
            buf.truncate(read as usize);
            Ok(buf)
        }
    }

    pub fn capture<R: Runtime>(
        window: &WebviewWindow<R>,
        tx: mpsc::Sender<Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        window
            .with_webview(move |pw| {
                let started = unsafe {
                    (|| -> windows::core::Result<()> {
                        let core = pw.controller().CoreWebView2()?;
                        let stream = SHCreateMemStream(None).ok_or_else(windows::core::Error::from_thread)?;
                        let kept = stream.clone();
                        let done = tx.clone();
                        let handler = CapturePreviewCompletedHandler::create(Box::new(move |status| {
                            let result = status.and_then(|_| read_all(&kept)).map_err(|e| e.to_string());
                            let _ = done.send(result);
                            Ok(())
                        }));
                        core.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
                    })()
                };
                if let Err(e) = started {
                    let _ = tx.send(Err(e.to_string()));
                }
            })
            .map_err(|e| e.to_string())
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub fn prepare<R: Runtime>(_: &WebviewWindow<R>) -> Result<(), String> {
        Err("the parity bench runs on macOS and Windows".into())
    }

    pub fn capture<R: Runtime>(_: &WebviewWindow<R>, _: mpsc::Sender<Result<Vec<u8>, String>>) -> Result<(), String> {
        Err("the parity bench runs on macOS and Windows".into())
    }
}
