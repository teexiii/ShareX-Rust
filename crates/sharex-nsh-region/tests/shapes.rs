//! Ellipse and freehand regions are captured in their shape, transparent outside it.

mod common;

use common::{CONFIRMED, WINDOW, drag_on_overlay, release, start, start_over_a_window};
use image::RgbaImage;
use nsh_core::geometry::{Points, point};
use nsh_testing::Headless;
use std::sync::{Mutex, PoisonError};

/// The tests share `CONFIRMED`.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Cycles the region tool: rectangle, ellipse, freehand.
fn cycle_shape(app: &mut Headless, times: usize) {
    for _ in 0..times {
        app.press_key("tab").unwrap();
    }
}

fn confirm(app: &mut Headless) -> RgbaImage {
    app.press_key("enter").unwrap();
    CONFIRMED.lock().unwrap().take().expect("the region was confirmed").expect("an image cut to the shape")
}

/// The share of the pixels that are fully opaque.
fn opaque(image: &RgbaImage) -> f64 {
    image.pixels().filter(|p| p.0[3] == 255).count() as f64 / f64::from(image.width() * image.height())
}

fn corners_are_transparent(image: &RgbaImage) -> bool {
    let (w, h) = (image.width() - 1, image.height() - 1);
    [(0, 0), (w, 0), (0, h), (w, h)].iter().filter(|&&(x, y)| image.get_pixel(x, y).0[3] == 0).count() >= 3
}

#[test]
fn an_ellipse_region_is_transparent_outside_the_ellipse() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start();
    cycle_shape(&mut app, 1);
    drag_on_overlay(&mut app);
    // Choosing another tool afterwards leaves the selection as it was drawn.
    cycle_shape(&mut app, 2);
    let image = confirm(&mut app);
    assert_eq!(image.get_pixel(image.width() / 2, image.height() / 2).0, [255; 4]);
    assert!([(0, 0), (image.width() - 1, image.height() - 1)].iter().all(|&(x, y)| image.get_pixel(x, y).0[3] == 0));
    let share = opaque(&image);
    assert!((0.74..0.80).contains(&share), "an ellipse covers pi/4 of its box, not {share}");
}

#[test]
fn a_freehand_loop_is_captured_in_its_shape() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start();
    cycle_shape(&mut app, 2);
    // A triangle that ends where it started: the middle, the HUD at the bottom, the toolbar at the top.
    app.drag_and_hold("id:region-overlay", point(Points(0.0), Points(0.0)), Default::default())
        .unwrap();
    app.hover("role:button[Cancel]").unwrap();
    app.hover("role:button[Ellipse (E, NumPad2)]").unwrap();
    release(&mut app, "id:region-overlay");
    app.drop_held().unwrap();
    let image = confirm(&mut app);
    assert!(corners_are_transparent(&image));
    let share = opaque(&image);
    assert!((0.2..0.51).contains(&share), "a triangle covers at most half of its box, not {share}");
}

#[test]
fn enter_on_a_hovered_window_captures_the_ellipse_it_shows() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut app = start_over_a_window();
    cycle_shape(&mut app, 1);
    let image = confirm(&mut app);
    assert_eq!(image.dimensions(), (WINDOW.width, WINDOW.height));
    assert!(corners_are_transparent(&image));
    assert!((0.74..0.80).contains(&opaque(&image)));
}
