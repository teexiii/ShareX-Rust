//! The row of options for the active drawing tool.

mod common;

use common::{release, select_ellipse_tool, start};
use nsh_core::geometry::{Points, point};

#[test]
fn options_row_follows_the_active_tool() {
    let mut app = start();
    assert!(!app.screen().shows("id:region-tool-options"));

    select_ellipse_tool(&mut app);
    app.wait_for("id:region-tool-options").unwrap();
    app.wait_for("text:Solid").unwrap(); // the ellipse has a border style

    app.press("role:button[Text (T, NumPad6)]").unwrap();
    app.wait_for("id:region-tool-options").unwrap();
    assert!(!app.screen().shows("text:Solid"), "the row did not change with the tool");

    app.press("role:button[Rectangle region]").unwrap();
    assert!(!app.screen().shows("id:region-tool-options"));
}

#[test]
fn a_press_between_the_options_draws_nothing() {
    let mut app = start();
    app.press("role:button[Step (N, NumPad7)]").unwrap();
    app.wait_for("id:region-tool-options").unwrap();

    let row = "id:region-tool-options";
    app.drag_and_hold(row, point(Points(0.0), Points(0.0)), Default::default()).unwrap();
    release(&mut app, row);
    app.drop_held().unwrap();

    // With nothing selected, Copy is offered only once something is drawn.
    assert_eq!(app.screen().enabled("id:region-copy"), Ok(false));
}
