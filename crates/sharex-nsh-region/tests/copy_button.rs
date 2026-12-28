//! Real presses on the region toolbar's Copy button, with the pointer moving while it is down.

mod common;

use common::{drag_on_overlay, release, select_ellipse_tool, start};
use nsh_core::geometry::{Points, point};
use nsh_testing::Headless;
use sharex_l10n::{image_editor as ed, tr};

/// A mouse click on Copy as Windows delivers it: down, a small move, up.
fn click_copy_with_a_small_move(app: &mut Headless) {
    app.drag_and_hold("id:region-copy", point(Points(2.0), Points(0.0)), Default::default())
        .unwrap();
    app.hover("id:region-copy").unwrap();
    release(app, "id:region-copy");
    app.drop_held().unwrap();
}

#[test]
fn copy_button_copies_an_annotation() {
    let mut app = start();
    select_ellipse_tool(&mut app);
    drag_on_overlay(&mut app);
    assert!(!app.shows(tr(ed::MainViewModel_ImageCopiedToClipboard)));
    click_copy_with_a_small_move(&mut app);
    // Read at once: the toast leaves after three seconds.
    assert!(app.shows(tr(ed::MainViewModel_ImageCopiedToClipboard)));
}

#[test]
fn copy_button_copies_a_held_selection_with_a_drawing_tool_active() {
    let mut app = start();
    drag_on_overlay(&mut app);
    select_ellipse_tool(&mut app);
    assert!(!app.shows(tr(ed::MainViewModel_ImageCopiedToClipboard)));
    click_copy_with_a_small_move(&mut app);
    // Read at once: the toast leaves after three seconds.
    assert!(app.shows(tr(ed::MainViewModel_ImageCopiedToClipboard)));
}
