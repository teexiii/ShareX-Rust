//! What a confirmed region hands to the app when something was drawn in the overlay.

mod common;

use common::{CONFIRMED, drag_on_overlay, select_ellipse_tool, start};
use std::sync::{Mutex, PoisonError};

use image::{Rgba, RgbaImage};
use sharex_l10n::{main as m, tr};

/// The tests share `CONFIRMED`.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn confirmed() -> Option<RgbaImage> {
    CONFIRMED.lock().unwrap().take().expect("the region was confirmed")
}

fn has_drawing(image: &RgbaImage) -> bool {
    image.pixels().any(|p| *p != Rgba([255; 4]))
}

#[test]
fn full_screen_capture_keeps_the_drawing() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start();
    select_ellipse_tool(&mut app);
    drag_on_overlay(&mut app);
    app.press(&format!("role:button[{}]", tr(m::MainMenuBuilder_Fullscreen))).unwrap();
    let image = confirmed().expect("the drawn pixels");
    assert_eq!(image.dimensions(), (1280, 820));
    assert!(has_drawing(&image));
}

#[test]
fn a_held_selection_is_confirmed_with_its_drawing() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start();
    drag_on_overlay(&mut app);
    select_ellipse_tool(&mut app);
    drag_on_overlay(&mut app);
    app.press_key("enter").unwrap();
    let image = confirmed().expect("the drawn pixels");
    // The selection, not the whole screen.
    assert!(image.width() < 1280 && image.height() < 820);
    assert!(has_drawing(&image));
}

#[test]
fn a_region_without_drawings_is_left_to_the_app_to_crop() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start();
    drag_on_overlay(&mut app);
    app.press_key("enter").unwrap();
    assert!(confirmed().is_none());
}
