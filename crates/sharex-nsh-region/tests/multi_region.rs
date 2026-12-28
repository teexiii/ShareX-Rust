//! Multi region mode captures every selected region, with nothing between them, as C# ShareX does.

mod common;

use std::sync::Mutex;

use common::{CONFIRMED, drag_from, start_multi_region};
use nsh_core::geometry::{Points, point};
use nsh_testing::Headless;
use image::RgbaImage;

/// `CONFIRMED` is shared by the tests of this file.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn confirmed() -> RgbaImage {
    CONFIRMED.lock().unwrap().take().flatten().expect("no capture of the regions")
}

/// Presses start in the middle of the 1920x1080 overlay, so the first region is moved out of the way with the arrow
/// keys: 100x80 at (660, 340), then 120x100 at (960, 540). Their bounds are 420x300.
fn two_regions() -> Headless {
    let mut app = start_multi_region();
    drag_from(&mut app, "id:region-overlay", (1060.0, 620.0));
    press_times(&mut app, "shift+left", 30);
    press_times(&mut app, "shift+up", 20);
    drag_from(&mut app, "id:region-overlay", (1080.0, 640.0));
    app
}

fn press_times(app: &mut Headless, key: &str, times: usize) {
    for _ in 0..times {
        app.press_key(key).unwrap();
    }
}

fn assert_both(image: &RgbaImage) {
    assert_eq!(image.dimensions(), (420, 300));
    assert_eq!(image.get_pixel(50, 40).0, [255; 4], "the first region");
    assert_eq!(image.get_pixel(360, 250).0, [255; 4], "the second region");
    assert_eq!(image.get_pixel(200, 150).0[3], 0, "between the regions");
    assert_eq!(image.get_pixel(50, 250).0[3], 0, "below the first region");
}

#[test]
fn enter_captures_every_region() {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = two_regions();
    app.press_key("enter").unwrap();
    assert_both(&confirmed());
}

#[test]
fn ok_captures_every_region() {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = two_regions();
    app.press("role:button[OK]").unwrap();
    assert_both(&confirmed());
}

#[test]
fn pressing_an_added_region_edits_it_instead_of_adding_another() {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = start_multi_region();
    drag_from(&mut app, "id:region-overlay", (1060.0, 620.0));
    // A press elsewhere keeps the region and leaves nothing selected.
    app.drag_and_hold("text:Rectangle region", point(Points(0.0), Points(0.0)), Default::default()).unwrap();
    app.drop_held().unwrap();
    // Pressing the region picks it up again, and Shift with an arrow moves it 10 points.
    drag_from(&mut app, "id:region-overlay", (960.0, 540.0));
    press_times(&mut app, "shift+left", 10);
    app.press_key("enter").unwrap();
    // One region, where it was moved to.
    assert_eq!(CONFIRMED.lock().unwrap().take(), Some(None));
}
