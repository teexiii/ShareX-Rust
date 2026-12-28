//! A region overlay on a white 1280x820 screen, driven by the pointer.

#![allow(dead_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use image::RgbaImage;
use nsh_core::element::{ImageSrc, MouseButton, Root};
use nsh_core::geometry::{Points, Size, point};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use sharex_nsh_region::selection::CaptureRegion;
use sharex_nsh_region::{
    RegionBackdrop, RegionOverlayOptions, RegionSelection, mask_region, region_overlay_window_with_options,
};
use sharex_nsh_ui::ShareXTheme;

/// What the last confirm handed over: the drawn pixels, if any. A shaped region without drawings is the white
/// screen cut to its shape, as the app cuts its crop.
pub static CONFIRMED: Mutex<Option<Option<RgbaImage>>> = Mutex::new(None);

/// The window that `start_over_a_window` leaves under the pointer.
pub const WINDOW: sharex_capture::PixelRect = sharex_capture::PixelRect { x: 100, y: 100, width: 400, height: 300 };
static OVER_A_WINDOW: AtomicBool = AtomicBool::new(false);
static MULTI_REGION: AtomicBool = AtomicBool::new(false);

#[component]
fn Harness() -> impl IntoElement {
    let over_a_window = OVER_A_WINDOW.load(Ordering::SeqCst);
    let backdrop = signal(Some(RegionBackdrop {
        image: ImageSrc::rgba(1280, 820, vec![0u8; 1280 * 820 * 4]),
        pixel_width: 1280,
        pixel_height: 820,
        scale: 1.0,
        snap_rects: if over_a_window { vec![WINDOW] } else { Vec::new() },
        monitors: Vec::new(),
        initial_pointer: over_a_window.then_some((300, 250)),
        raw_rgba: std::sync::Arc::new(vec![255; 1280 * 820 * 4]),
    }));
    let options = signal(RegionOverlayOptions {
        quick_capture: false,
        detect_windows: over_a_window,
        multi_region_mode: MULTI_REGION.load(Ordering::SeqCst),
        ..RegionOverlayOptions::default()
    });
    view().size_full().child(region_overlay_window_with_options(
        ShareXTheme::new(true),
        signal(true),
        backdrop,
        options,
        |sel: RegionSelection, drawn, shapes: Vec<CaptureRegion>| {
            let image = drawn.or_else(|| {
                let crop = sel.to_pixel_rect(1.0);
                let mut white = RgbaImage::from_pixel(crop.width, crop.height, image::Rgba([255; 4]));
                if shapes.is_empty() {
                    return None;
                }
                mask_region(&mut white, &shapes);
                Some(white)
            });
            *CONFIRMED.lock().unwrap() = Some(image);
        },
        || {},
    ))
}

pub fn start_over_a_window() -> Headless {
    OVER_A_WINDOW.store(true, Ordering::SeqCst);
    let app = start();
    OVER_A_WINDOW.store(false, Ordering::SeqCst);
    app
}

pub fn start_multi_region() -> Headless {
    MULTI_REGION.store(true, Ordering::SeqCst);
    let app = start();
    MULTI_REGION.store(false, Ordering::SeqCst);
    app
}

/// Presses the middle of `selector` and releases at `to`, in the overlay's points.
pub fn drag_from(app: &mut Headless, selector: &str, to: (f32, f32)) {
    app.drag_and_hold(selector, point(Points(0.0), Points(0.0)), Default::default()).unwrap();
    app.press_button("id:region-overlay", Some(point(Points(to.0), Points(to.1))), MouseButton::Left).unwrap();
    app.drop_held().unwrap();
}

pub fn start() -> Headless {
    // Copy must stay off the real clipboard.
    sharex_nsh_editor::set_headless_for_tests(true);
    let mut caps = nsh_core::access::Capabilities::all();
    let mut windows = nsh_core::access::WindowsGrant::default();
    windows.overlay = true;
    caps.windows = Some(windows);
    let mut config = EngineConfig::new(Root::of::<Harness>().capabilities(caps));
    config.viewport = Size::new(Points(1280.0), Points(820.0));
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:region-copy").unwrap();
    app
}

/// Presses the middle of the overlay, moves to the Cancel button with the mouse down (the overlay
/// hears the move from there) and releases, leaving a shape or a held selection behind.
pub fn drag_on_overlay(app: &mut Headless) {
    app.drag_and_hold("id:region-overlay", point(Points(0.0), Points(0.0)), Default::default())
        .unwrap();
    app.hover("role:button[Cancel]").unwrap();
    release(app, "role:button[Cancel]");
    app.drop_held().unwrap();
}

/// The left button coming up over `selector`: it and the views around it hear `onMouseUp`, which
/// the headless `press` and `drag` steps do not send but Windows does, before the press.
pub fn release(app: &mut Headless, selector: &str) {
    app.press_button(selector, None, MouseButton::Left).unwrap();
}

pub fn select_ellipse_tool(app: &mut Headless) {
    app.press("role:button[Ellipse (E, NumPad2)]").unwrap();
}
