//! Native Shell (NSH) fullscreen region capture & select-region overlay.
//!
//! Opens a fullscreen `WindowLevel::AboveDock` surface (`zwlr_layer_shell_v1` on Wayland)
//! on every monitor, reuses `selection`/`fps` geometry/ruler/FPS logic and `sharex-nsh-editor`'s
//! annotation engine & customizable toolbar (`RegionCaptureWindow_*`, `ClassicRulerOverlayControl_*`).

use image::RgbaImage;
use nsh_core::{
    Cursor, PointerEvents,
    canvas::{Composite, FillRule},
    color::{Hsla, hsla},
    desktop::{Display, WindowAttributes, WindowFrameStyle, WindowLevel, WindowMode},
    element::{
        ContextMenuEvent, ImageSrc, KeyEvent, MouseButton, MouseEvent, Painter, PinchEvent,
        PressEvent, WheelEvent,
        desktop::{displays, window as app_window},
        dynamic, set_timeout, when,
    },
    geometry::{Bounds, Points, Radians, ScaledPixels, bounds, point, px, size},
    prelude::*,
};
use sharex_annotate::{
    Changes, Editor as AnnotEditor, EditorTool, Modifiers as AnnotMods, Point as AnnotPoint,
    PressResult,
};
use sharex_annotate::options::{EditorOptions, ToolbarItemOptions};
use sharex_capture::PixelRect;
use nsh_base::button;
use sharex_icons::{app as ia, image_editor as ie};
use sharex_l10n::{image_editor as ed, main as m, screen_capture as sc, tr, ui as u};
use sharex_nsh_editor::overlays::{ToastNotification, toast_overlay};
use sharex_nsh_editor::{FlattenSnapshot, flatten_snapshot, run_blocking};
use sharex_nsh_editor::annotation_layers::{AnnotationLayers, EffectTextures, LayerTarget};
use sharex_nsh_editor::toolbar::{Popup, ToolbarMetrics, main_toolbar, options_toolbar};
use sharex_nsh_editor::toolbar_items::{HostItem, ItemKind, ToolbarLayout};
use sharex_nsh_ui::{ActionVariant, ShareXTheme, action_button, icon};
use sharex_render::Renderer;
use std::cell::RefCell;
use std::time::{Duration, Instant};

pub mod fps;
mod mask;
pub mod selection;

use fps::FpsCounter;
pub use mask::mask_region;
use selection::{
    CaptureRegion, PointD, RectD, RegionShape, ResizeNode, normalize_magnifier_pixel_count,
    resize_magnifier, ruler_key_rect, ruler_text, ruler_ticks, selection_rect, zoom_magnifier,
};

pub const RECTANGLE_REGION_ITEM_ID: &str = "RegionRectangle";
pub const ELLIPSE_REGION_ITEM_ID: &str = "RegionEllipse";
pub const FREEHAND_REGION_ITEM_ID: &str = "RegionFreehand";

/// `RegionCaptureToolbar.CreateRegionItems` matching `sharex-region`.
pub fn region_host_items() -> [HostItem; 3] {
    [
        HostItem {
            id: RECTANGLE_REGION_ITEM_ID,
            name: sc::RegionCaptureWindow_RectangleRegion,
            icon: ie::REGION,
            hotkey: "Tab",
            secondary_hotkey: "NumPad0",
            visible_by_default: true,
            begin_group_by_default: false,
        },
        HostItem {
            id: ELLIPSE_REGION_ITEM_ID,
            name: sc::RegionCaptureWindow_EllipseRegion,
            icon: ie::REGION_ELLIPSE,
            hotkey: "",
            secondary_hotkey: "",
            visible_by_default: false,
            begin_group_by_default: false,
        },
        HostItem {
            id: FREEHAND_REGION_ITEM_ID,
            name: sc::RegionCaptureWindow_FreehandRegion,
            icon: ie::REGION_FREEHAND,
            hotkey: "",
            secondary_hotkey: "",
            visible_by_default: false,
            begin_group_by_default: false,
        },
    ]
}

/// Filters `ToolbarLayout` for Region Capture (`region_host_items` + annotation tools without Crop/CutOut).
pub fn region_toolbar_layout(
    options: &[ToolbarItemOptions],
    enable_annotations: bool,
) -> ToolbarLayout {
    ToolbarLayout::from_options(options, &region_host_items())
        .retain(|i| {
            i.is_host_item()
                || (enable_annotations
                    && i.kind
                        .tool()
                        .is_some_and(|t| !matches!(t, EditorTool::Crop | EditorTool::CutOut)))
        })
        .with_emoji_easter_egg()
}

/// Active interaction mode inside the region capture overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionMode {
    Select,
    AnnotateRect,
    AnnotateHighlight,
    AnnotateRedact,
}

/// Normalized selection rectangle in logical points across the virtual screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionSelection {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RegionSelection {
    pub fn from_drag(start: (f32, f32), current: (f32, f32)) -> Self {
        let x = start.0.min(current.0);
        let y = start.1.min(current.1);
        let width = (current.0 - start.0).abs();
        let height = (current.1 - start.1).abs();
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn large_enough(self) -> bool {
        self.width >= 4.0 && self.height >= 4.0
    }

    fn is_click_jitter(self) -> bool {
        self.width <= 6.0 && self.height <= 6.0
    }

    fn released(start: (f32, f32), end: (f32, f32), snap: Option<Self>) -> Option<Self> {
        let drag = Self::from_drag(start, end);
        if drag.large_enough() {
            Some(drag)
        } else if drag.is_click_jitter() {
            // A click can jitter slightly on either axis. Never expand a long, thin drag to a window.
            snap.filter(|s| s.large_enough())
        } else {
            None
        }
    }

    pub fn to_pixel_rect(self, scale: f32) -> PixelRect {
        PixelRect {
            x: (self.x * scale).round() as i32,
            y: (self.y * scale).round() as i32,
            width: (self.width * scale).round().max(1.0) as u32,
            height: (self.height * scale).round().max(1.0) as u32,
        }
    }

    pub fn from_pixel_rect(rect: PixelRect, scale: f32) -> Self {
        let inv = if scale > 0.0 { 1.0 / scale } else { 1.0 };
        Self {
            x: rect.x as f32 * inv,
            y: rect.y as f32 * inv,
            width: rect.width as f32 * inv,
            height: rect.height as f32 * inv,
        }
    }

    pub fn from_rect_d(r: RectD) -> Self {
        Self {
            x: r.x as f32,
            y: r.y as f32,
            width: r.width as f32,
            height: r.height as f32,
        }
    }

    pub fn to_rect_d(self) -> RectD {
        RectD::new(self.x as f64, self.y as f64, self.width as f64, self.height as f64)
    }

    pub fn to_bounds(self) -> Bounds<Points> {
        bounds(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        )
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width,
            height: self.height,
        }
    }
}

/// Runtime options controlling Region Capture vs SelectRegion mode.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionOverlayOptions {
    pub select_only: bool,
    pub transparent_region: bool,
    pub enable_annotations: bool,
    pub quick_capture: bool,
    pub detect_windows: bool,
    pub multi_region_mode: bool,
    pub show_magnifier: bool,
    pub show_info: bool,
    pub show_fps: bool,
    pub show_screen_crosshair: bool,
    pub show_center_crosshair: bool,
    pub magnifier_size: u32,
    pub magnifier_pixel_count: u32,
    pub editor_options: EditorOptions,
}

impl Default for RegionOverlayOptions {
    fn default() -> Self {
        Self {
            select_only: false,
            transparent_region: false,
            enable_annotations: true,
            quick_capture: true,
            detect_windows: true,
            multi_region_mode: false,
            show_magnifier: true,
            show_info: true,
            show_fps: false,
            show_screen_crosshair: false,
            show_center_crosshair: true,
            magnifier_size: 150,
            magnifier_pixel_count: 15,
            editor_options: EditorOptions::default(),
        }
    }
}

/// Captured screen backdrop handed to the region overlay, including top-level window snap rects,
/// per-monitor slices in virtual-image pixels, and raw RGBA pixels for live hex sampling and loupe.
#[derive(Clone, PartialEq)]
pub struct RegionBackdrop {
    pub image: ImageSrc,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub scale: f32,
    pub snap_rects: Vec<PixelRect>,
    pub monitors: Vec<PixelRect>,
    pub initial_pointer: Option<(i32, i32)>,
    pub raw_rgba: std::sync::Arc<Vec<u8>>,
}

impl RegionBackdrop {
    pub fn sample_hex(&self, px_x: u32, px_y: u32) -> Option<String> {
        if px_x >= self.pixel_width || px_y >= self.pixel_height {
            return None;
        }
        let idx = ((px_y * self.pixel_width + px_x) * 4) as usize;
        if idx + 2 >= self.raw_rgba.len() {
            return None;
        }
        Some(format!(
            "#{:02X}{:02X}{:02X}",
            self.raw_rgba[idx],
            self.raw_rgba[idx + 1],
            self.raw_rgba[idx + 2]
        ))
    }

    pub fn snap_at(&self, px_x: i32, px_y: i32) -> Option<PixelRect> {
        self.snap_rects
            .iter()
            .find(|r| {
                px_x >= r.x
                    && px_y >= r.y
                    && px_x < r.x + r.width as i32
                    && px_y < r.y + r.height as i32
            })
            .copied()
    }

    pub fn to_rgba_image(&self) -> Option<RgbaImage> {
        RgbaImage::from_raw(self.pixel_width, self.pixel_height, (*self.raw_rgba).clone())
    }
}

struct AnnotState {
    editor: AnnotEditor,
    editor_options: EditorOptions,
    renderer: Renderer,
    layers: AnnotationLayers,
    effect_textures: EffectTextures,
    active_host: Option<&'static str>,
    backdrop_loaded: bool,
}

impl Default for AnnotState {
    fn default() -> Self {
        let blank = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]));
        let editor_options = EditorOptions::default();
        let editor = AnnotEditor::new(blank, editor_options.clone());
        Self {
            editor,
            editor_options,
            renderer: Renderer::default(),
            layers: AnnotationLayers::default(),
            effect_textures: EffectTextures::default(),
            active_host: Some(RECTANGLE_REGION_ITEM_ID),
            backdrop_loaded: false,
        }
    }
}

impl AnnotState {
    /// Resets annotation state for a fresh overlay open without cloning the full desktop
    /// backdrop until an annotation tool is actually selected.
    fn reset_for_open(&mut self, opts: EditorOptions) {
        let blank = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]));
        self.editor = AnnotEditor::new(blank, opts.clone());
        self.editor_options = opts;
        self.layers.clear_all();
        self.effect_textures.clear();
        self.active_host = Some(RECTANGLE_REGION_ITEM_ID);
        self.backdrop_loaded = false;
    }

    /// Hydrates the full desktop backdrop into `AnnotEditor` once when an annotation tool is used.
    fn ensure_backdrop_loaded(&mut self, backdrop: Option<&RegionBackdrop>) {
        if self.backdrop_loaded {
            return;
        }
        let tool = self.editor.tool;
        let base = backdrop
            .and_then(RegionBackdrop::to_rgba_image)
            .unwrap_or_else(|| RgbaImage::from_pixel(1280, 800, image::Rgba([0, 0, 0, 0])));
        self.editor = AnnotEditor::new(base, self.editor_options.clone());
        self.editor.set_tool(tool);
        self.layers.clear_all();
        self.effect_textures.clear();
        self.backdrop_loaded = true;
    }

    fn has_annotations(&self) -> bool {
        self.backdrop_loaded && !self.editor.document.annotations.is_empty()
    }

    /// Drops any hydrated full-screen backdrop, cached annotation layers, and effect textures
    /// immediately when the region overlay closes.
    fn clear_for_close(&mut self) {
        let opts = self.editor_options.clone();
        self.reset_for_open(opts);
    }
}

/// Only the region capture that keeps a frozen backdrop to annotate has something to copy.
fn offers_copy(options: &RegionOverlayOptions) -> bool {
    options.enable_annotations && !options.select_only
}

/// The pixels Copy puts on the clipboard, detached from the overlay so they can be rendered off the UI thread.
struct CopySource {
    backdrop: (u32, u32, std::sync::Arc<Vec<u8>>),
    annotations: Option<FlattenSnapshot>,
    crop: Option<PixelRect>,
    /// What to keep of the crop, in its pixels; empty keeps all of it.
    shapes: Vec<CaptureRegion>,
}

impl CopySource {
    fn new(st: &AnnotState, backdrop: &RegionBackdrop, crop: Option<PixelRect>, shapes: Vec<CaptureRegion>) -> Self {
        Self {
            backdrop: (
                backdrop.pixel_width,
                backdrop.pixel_height,
                std::sync::Arc::clone(&backdrop.raw_rgba),
            ),
            annotations: st.has_annotations().then(|| FlattenSnapshot {
                document: st.editor.document.clone(),
                options: st.editor.options.clone(),
                background_open: false,
                background_ratio: None,
            }),
            crop,
            shapes,
        }
    }

    fn render(self) -> RgbaImage {
        let image = match self.annotations {
            Some(snapshot) => flatten_snapshot(snapshot),
            None => {
                let (w, h, rgba) = self.backdrop;
                RgbaImage::from_raw(w, h, (*rgba).clone()).unwrap_or_default()
            }
        };
        let Some(r) = self.crop else {
            return image;
        };
        let x = r.x.max(0) as u32;
        let y = r.y.max(0) as u32;
        let mut cropped = image::imageops::crop_imm(&image, x, y, r.width, r.height).to_image();
        mask_region(&mut cropped, &self.shapes);
        cropped
    }
}

/// The selected region with its annotations, or the whole capture when something was drawn and nothing is selected
/// (quick capture confirms a dragged region at once, so there is usually no selection to hold). `None`: nothing to copy.
fn copy_source(
    st: &AnnotState,
    backdrop: Option<&RegionBackdrop>,
    selection: Option<RegionSelection>,
    outline: Option<&CaptureRegion>,
    added: &[CaptureRegion],
    scale: f32,
) -> Option<CopySource> {
    let backdrop = backdrop?;
    let active = selection.filter(|s| s.large_enough()).map(|s| active_region(outline, s));
    let (crop, shapes) = match selected_area(added, active, scale) {
        Some((area, shapes)) => (Some(area.to_pixel_rect(scale)), shapes),
        None => (None, Vec::new()),
    };
    if crop.is_none() && !st.has_annotations() {
        return None;
    }
    Some(CopySource::new(st, backdrop, crop, shapes))
}

/// The selection as a region: its ellipse or freehand outline, or else the rectangle itself.
fn active_region(outline: Option<&CaptureRegion>, sel: RegionSelection) -> CaptureRegion {
    outline.map_or_else(|| CaptureRegion::rectangle(sel.to_rect_d()), |o| o.fitted(sel.to_rect_d()))
}

/// What a capture of the added regions and the active one covers (`Complete`): their bounds, and the shapes to keep
/// in the pixels of that crop. A single rectangle needs none. `None`: there is no region at all.
fn selected_area(
    added: &[CaptureRegion],
    active: Option<CaptureRegion>,
    scale: f32,
) -> Option<(RegionSelection, Vec<CaptureRegion>)> {
    let mut regions = added.to_vec();
    regions.extend(active);
    let bounds = regions.iter().map(|r| r.bounds).reduce(|all, one| all.union(&one))?;
    let area = RegionSelection::from_rect_d(bounds);
    if let [only] = regions.as_slice()
        && only.shape == RegionShape::Rectangle
    {
        return Some((area, Vec::new()));
    }
    let crop = area.to_pixel_rect(scale);
    let scale = f64::from(scale);
    let in_crop = |r: &CaptureRegion| {
        let b = r.bounds;
        r.fitted(RectD::new(
            b.x * scale - f64::from(crop.x),
            b.y * scale - f64::from(crop.y),
            b.width * scale,
            b.height * scale,
        ))
    };
    Some((area, regions.iter().map(in_crop).collect()))
}

fn copy_button(theme: ShareXTheme, enabled: bool, on_press: impl Fn() + Copy + 'static) -> impl IntoElement {
    let tip = tr(ed::EditorView_CopyimagetoclipboardCtrlC);
    view()
        .p_1()
        .rounded(px(4.0))
        .bg(move || theme.bg_toolbar())
        .border_1()
        .border_color(move || theme.border())
        .cursor(Cursor::Default)
        .child(
            button()
                .test_id("region-copy")
                .on_press(move || {
                    if enabled {
                        on_press();
                    }
                })
                .disabled(!enabled)
                .accessibility_label(tip)
                .size(px(32.0))
                .rounded(px(4.0))
                .items_center()
                .justify_center()
                .tooltip(sharex_nsh_ui::styled_tooltip(theme, tip.to_owned()))
                .child(
                    view()
                        .text_color(move || if enabled { theme.text() } else { theme.text_secondary() })
                        .opacity(if enabled { 1.0 } else { 0.4 })
                        .child(icon(ia::CLIPBOARD, 18.0)),
                ),
        )
}

/// The shape of a window under the pointer: the ellipse tool's, else a rectangle, as there is no path to follow.
fn hover_outline(tool: RegionShape) -> Option<CaptureRegion> {
    (tool == RegionShape::Ellipse).then(|| CaptureRegion::new(tool, RectD::default()))
}

/// Dims `surface` except where any of `clear` is: the dim is painted once and the shapes are cut out of it, so
/// shapes that overlap stay clear, as they are captured.
fn shade_outside(painter: Painter, surface: RectD, clear: &[CaptureRegion], dim: Hsla) -> Painter {
    let mut painter = painter
        .fill_color(dim)
        .fill_rect(surface.x as f32, surface.y as f32, surface.width as f32, surface.height as f32)
        .composite(Composite::DestinationOut)
        .fill_color(hsla(0.0, 0.0, 0.0, 1.0));
    for region in clear {
        painter = if region.shape == RegionShape::Rectangle {
            painter.begin_path().rect(RegionSelection::from_rect_d(region.bounds).to_bounds()).fill_with(FillRule::NonZero)
        } else {
            shape_path(painter.begin_path(), region).fill_with(FillRule::EvenOdd)
        };
    }
    painter.composite(Composite::SourceOver)
}

fn stroke_outline(painter: Painter, region: &CaptureRegion) -> Painter {
    if region.shape == RegionShape::Rectangle {
        painter.stroke_rect(RegionSelection::from_rect_d(region.bounds).to_bounds())
    } else {
        shape_path(painter.begin_path(), region).stroke()
    }
}

/// Adds the outline of an ellipse or freehand region to the painter's path.
fn shape_path(painter: Painter, region: &CaptureRegion) -> Painter {
    let at = |(x, y): PointD| point(px(x as f32), px(y as f32));
    if region.shape == RegionShape::Ellipse {
        let b = region.bounds;
        let (cx, cy) = b.center();
        return painter
            .move_to(b.right() as f32, cy as f32)
            .ellipse(
                at((cx, cy)),
                size(px(b.width as f32 / 2.0), px(b.height as f32 / 2.0)),
                Radians(0.0),
                Radians(0.0),
                Radians(std::f32::consts::TAU),
                false,
            )
            .close_path();
    }
    let mut painter = painter;
    for (i, &(x, y)) in region.points.iter().enumerate() {
        painter = if i == 0 { painter.move_to(x as f32, y as f32) } else { painter.line_to(x as f32, y as f32) };
    }
    painter.close_path()
}

fn drag_resize_handle(
    mouse_pos: (f32, f32),
    r: RectD,
    hit_radius: f64,
) -> Option<ResizeNode> {
    let p: PointD = (mouse_pos.0 as f64, mouse_pos.1 as f64);
    ResizeNode::ALL.into_iter().find(|n| {
        let np = n.position(&r);
        (p.0 - np.0).abs() <= hit_radius && (p.1 - np.1).abs() <= hit_radius
    })
}

/// Normalizes NSH DOM key names (`"Escape"`, `"ArrowLeft"`, ...) and lowercase test names.
pub fn normalize_region_key(key: &str) -> &str {
    match key {
        "Escape" | "escape" => "escape",
        "Enter" | "enter" | "NumpadEnter" => "enter",
        "Tab" | "tab" => "tab",
        "ArrowLeft" | "left" => "left",
        "ArrowRight" | "right" => "right",
        "ArrowUp" | "up" => "up",
        "ArrowDown" | "down" => "down",
        "Delete" | "delete" | "Backspace" | "backspace" => "delete",
        other => other,
    }
}

/// Pure outcome of pressing a key on the region capture overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RegionKeyOutcome {
    None,
    ClosePopup,
    EditorEscape,
    Cancel,
    Confirm(RegionSelection),
    CycleShape,
    UpdateSelection(RegionSelection),
    ClearSelection,
    DeleteSelectedAnnotation,
    Copy,
}

/// Evaluates key handling for the region capture overlay so Escape/Enter/Tab/Arrows/Delete
/// can be verified deterministically without needing a live compositor.
pub fn evaluate_region_key(
    key: &str,
    shift: bool,
    ctrl_or_cmd: bool,
    alt: bool,
    popup_open: bool,
    has_active_annotation_tool: bool,
    has_selected_annotation: bool,
    selection: Option<RegionSelection>,
    virtual_size: (f32, f32),
) -> RegionKeyOutcome {
    let step = if shift { 10.0 } else { 1.0 };
    match normalize_region_key(key) {
        "escape" => {
            if popup_open {
                RegionKeyOutcome::ClosePopup
            } else if has_active_annotation_tool {
                RegionKeyOutcome::EditorEscape
            } else {
                RegionKeyOutcome::Cancel
            }
        }
        "enter" => match selection.filter(|s| s.large_enough()) {
            Some(sel) => RegionKeyOutcome::Confirm(sel),
            None => RegionKeyOutcome::None,
        },
        "tab" => RegionKeyOutcome::CycleShape,
        "c" | "C" if ctrl_or_cmd && !shift && !alt => RegionKeyOutcome::Copy,
        "left" | "right" | "up" | "down" => {
            let delta = match normalize_region_key(key) {
                "left" => (-step, 0.0),
                "right" => (step, 0.0),
                "up" => (0.0, -step),
                _ => (0.0, step),
            };
            match selection {
                Some(sel) => {
                    let next = ruler_key_rect(
                        sel.to_rect_d(),
                        delta,
                        ctrl_or_cmd,
                        alt,
                        (virtual_size.0 as f64, virtual_size.1 as f64),
                    );
                    RegionKeyOutcome::UpdateSelection(RegionSelection::from_rect_d(next))
                }
                None => RegionKeyOutcome::None,
            }
        }
        "delete" => {
            if has_selected_annotation {
                RegionKeyOutcome::DeleteSelectedAnnotation
            } else if selection.is_some() {
                RegionKeyOutcome::ClearSelection
            } else {
                RegionKeyOutcome::None
            }
        }
        _ => RegionKeyOutcome::None,
    }
}

/// Pure outcome of right-clicking on the region capture overlay (`RemoveShapeCancelCapture`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionRightClickOutcome {
    ClosePopup,
    AbortDrag,
    RemoveShape,
    CancelCapture,
}

/// Evaluates right-click behavior matching GPUI's `RegionAction::RemoveShapeCancelCapture`:
/// closes an open toolbar popup, aborts an active drag, deletes a hit annotation or region,
/// or cancels the capture overlay when nothing is targeted.
pub fn evaluate_right_click(
    popup_open: bool,
    dragging: bool,
    has_hit_annotation: bool,
    has_hit_region: bool,
) -> RegionRightClickOutcome {
    if popup_open {
        RegionRightClickOutcome::ClosePopup
    } else if dragging {
        RegionRightClickOutcome::AbortDrag
    } else if has_hit_annotation || has_hit_region {
        RegionRightClickOutcome::RemoveShape
    } else {
        RegionRightClickOutcome::CancelCapture
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MonitorSurface {
    display: Option<Display>,
    /// Monitor area in virtual-image pixels (`0..bg.pixel_width`, `0..bg.pixel_height`).
    src_rect: PixelRect,
    /// Monitor origin in virtual-screen logical points.
    logical_origin: (f32, f32),
    /// Monitor size in logical points.
    logical_size: (f32, f32),
    /// Monitor extent in virtual-screen logical points (`src_rect` / backdrop scale).
    /// Differs from `logical_size` when this display's scale differs from the backdrop's.
    virtual_size: (f32, f32),
    show_hud: bool,
}

/// Virtual points per local point on one monitor surface, per axis.
fn surface_ratio(virtual_size: (f32, f32), viewport: (f32, f32)) -> (f32, f32) {
    (
        virtual_size.0 / viewport.0.max(1.0),
        virtual_size.1 / viewport.1.max(1.0),
    )
}

/// Maps a point in a surface's local logical space to virtual-screen points.
fn surface_local_to_virtual(
    origin: (f32, f32),
    virtual_size: (f32, f32),
    viewport: (f32, f32),
    pt: (f32, f32),
) -> (f32, f32) {
    let k = surface_ratio(virtual_size, viewport);
    (origin.0 + pt.0 * k.0, origin.1 + pt.1 * k.1)
}

/// Maps a virtual-screen point into a surface's local logical space.
fn surface_virtual_to_local(
    origin: (f32, f32),
    virtual_size: (f32, f32),
    viewport: (f32, f32),
    pt: (f32, f32),
) -> (f32, f32) {
    let k = surface_ratio(virtual_size, viewport);
    ((pt.0 - origin.0) / k.0, (pt.1 - origin.1) / k.1)
}

/// Dimensions of the little high-contrast crosshair reticle centered on the screen-wide crosshair
/// intersection: 21x21 px total with four 8 px arms and a 5 px open center around the 1x1 target pixel.
const RETICLE_SIZE: f32 = 21.0;
const RETICLE_HALF: f32 = 10.0;
const RETICLE_ARM_LEN: f32 = 8.0;
const RETICLE_ARM_FAR: f32 = RETICLE_SIZE - RETICLE_ARM_LEN;

/// Top-left logical origin for the 21x21 intersection reticle centered on `(lcx, lcy)`.
/// Intentionally unclamped so the reticle stays centered on the intersection right up to viewport edges.
fn crosshair_reticle_origin(lcx: f32, lcy: f32) -> (f32, f32) {
    (lcx - RETICLE_HALF, lcy - RETICLE_HALF)
}

/// Returns whether a local logical point lies inside `[0..=vw, 0..=vh]`.
fn point_in_viewport(lcx: f32, lcy: f32, vw: f32, vh: f32) -> bool {
    lcx >= 0.0 && lcy >= 0.0 && lcx <= vw && lcy <= vh
}

/// Top-left corner for the floating magnifier loupe so it avoids clipping past viewport edges.
fn magnifier_origin(lcx: f32, lcy: f32, vw: f32, vh: f32, loupe: f32) -> (f32, f32) {
    let lx = if lcx + loupe + 24.0 < vw {
        lcx + 20.0
    } else {
        (lcx - loupe - 20.0).max(8.0)
    };
    let ly = if lcy + loupe + 24.0 < vh {
        lcy + 20.0
    } else {
        (lcy - loupe - 20.0).max(8.0)
    };
    (lx, ly)
}

/// Maps a virtual-screen rectangle into a surface's local logical space.
fn surface_virtual_rect_to_local(
    origin: (f32, f32),
    virtual_size: (f32, f32),
    viewport: (f32, f32),
    r: RectD,
) -> RectD {
    let k = surface_ratio(virtual_size, viewport);
    RectD::new(
        (r.x - origin.0 as f64) / k.0 as f64,
        (r.y - origin.1 as f64) / k.1 as f64,
        r.width / k.0 as f64,
        r.height / k.1 as f64,
    )
}

fn pixel_rect(x: i32, y: i32, width: u32, height: u32) -> PixelRect {
    PixelRect { x, y, width, height }
}

/// For each display, the index of the backdrop monitor that covers the same
/// part of the desktop. Both lists are put in left to right, top to bottom
/// order by their own position, then paired by rank, so the answer does not
/// depend on which order the capture backend listed its monitors in. `None`
/// when the counts differ and a position match is not possible.
fn match_monitors_to_displays(displays: &[Display], monitors: &[PixelRect]) -> Option<Vec<usize>> {
    if displays.len() != monitors.len() {
        return None;
    }
    let mut by_display: Vec<usize> = (0..displays.len()).collect();
    by_display.sort_by(|&a, &b| {
        let (pa, pb) = (displays[a].bounds.origin, displays[b].bounds.origin);
        pa.x.0.total_cmp(&pb.x.0).then(pa.y.0.total_cmp(&pb.y.0)).then(a.cmp(&b))
    });
    let mut by_monitor: Vec<usize> = (0..monitors.len()).collect();
    by_monitor.sort_by(|&a, &b| {
        (monitors[a].x, monitors[a].y, a).cmp(&(monitors[b].x, monitors[b].y, b))
    });
    let mut matched = vec![0; displays.len()];
    for (d, m) in by_display.into_iter().zip(by_monitor) {
        matched[d] = m;
    }
    Some(matched)
}

fn build_monitor_surfaces(
    displays: &[Display],
    backdrop: Option<&RegionBackdrop>,
) -> Vec<MonitorSurface> {
    let default_scale = backdrop.map_or(1.0, |b| b.scale.max(0.1));
    let full_px = backdrop.map_or_else(
        || pixel_rect(0, 0, 1280, 800),
        |b| pixel_rect(0, 0, b.pixel_width.max(1), b.pixel_height.max(1)),
    );

    if displays.is_empty() {
        return vec![MonitorSurface {
            display: None,
            src_rect: full_px,
            logical_origin: (0.0, 0.0),
            logical_size: (
                full_px.width as f32 / default_scale,
                full_px.height as f32 / default_scale,
            ),
            virtual_size: (
                full_px.width as f32 / default_scale,
                full_px.height as f32 / default_scale,
            ),
            show_hud: true,
        }];
    }

    let primary_idx = displays.iter().position(|d| d.primary).unwrap_or(0);
    let min_x = displays.iter().map(|d| d.bounds.origin.x.0).fold(f32::INFINITY, f32::min);
    let min_y = displays.iter().map(|d| d.bounds.origin.y.0).fold(f32::INFINITY, f32::min);
    let bg_mons = backdrop.map(|b| b.monitors.as_slice()).unwrap_or(&[]);
    let matched = match_monitors_to_displays(displays, bg_mons);

    displays
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let lw = d.bounds.size.width.0.max(1.0);
            let lh = d.bounds.size.height.0.max(1.0);
            let ox = (d.bounds.origin.x.0 - min_x).max(0.0);
            let oy = (d.bounds.origin.y.0 - min_y).max(0.0);
            let src_rect = if let Some(m) = matched.as_ref() {
                bg_mons[m[idx]]
            } else if bg_mons.len() == 1 {
                bg_mons[0]
            } else {
                let scale = d.scale_factor.max(0.1);
                pixel_rect(
                    (ox * scale).round() as i32,
                    (oy * scale).round() as i32,
                    (lw * scale).round().max(1.0) as u32,
                    (lh * scale).round().max(1.0) as u32,
                )
            };
            MonitorSurface {
                display: Some(d.clone()),
                src_rect,
                logical_origin: (
                    src_rect.x as f32 / default_scale,
                    src_rect.y as f32 / default_scale,
                ),
                logical_size: (lw, lh),
                virtual_size: (
                    src_rect.width as f32 / default_scale,
                    src_rect.height as f32 / default_scale,
                ),
                show_hud: idx == primary_idx,
            }
        })
        .collect()
}

/// Fullscreen region overlay supporting customizable toolbar, shape modes, 8-handle resize,
/// multi-region capture, magnifier wheel resize/zoom, ruler telemetry, arrow nudge, right-click
/// cancel, Escape dismissal, and multi-monitor coverage.
///
/// `on_confirm` also receives the selection's pixels when something was drawn over them, and the regions to keep of
/// its crop, in that crop's pixels (empty: all of it). With several regions the selection is their bounds.
#[allow(clippy::too_many_arguments)]
pub fn region_overlay_window_with_options(
    theme: ShareXTheme,
    open: Signal<bool>,
    backdrop: Signal<Option<RegionBackdrop>>,
    options: Signal<RegionOverlayOptions>,
    on_confirm: impl Fn(RegionSelection, Option<RgbaImage>, Vec<CaptureRegion>) + Copy + 'static,
    on_cancel: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let drag_start = signal(Option::<(f32, f32)>::None);
    let cursor = signal((120.0f32, 120.0f32));
    let selection = signal(Option::<RegionSelection>::None);
    let active_resize = signal(Option::<ResizeNode>::None);
    let move_drag = signal(Option::<((f32, f32), RegionSelection)>::None);
    let hovered_snap = signal(Option::<RegionSelection>::None);
    let virtual_size = signal((1280.0f32, 800.0f32));
    let scale_sig = signal(1.0f32);
    let shape_sig = signal(RegionShape::Rectangle);
    let regions_sig = signal(Vec::<CaptureRegion>::new());
    let freehand_pts = signal(Vec::<PointD>::new());
    let mag_size = signal(150u32);
    let mag_pixels = signal(15u32);
    let show_magnifier = signal(true);
    let show_fps = signal(false);
    let fps_counter = stored(RefCell::new(FpsCounter::default()));
    let fps_readout = signal(Option::<u32>::None);
    let toolbar_offset = signal((0.0f32, 0.0f32));
    let annot_store = stored(RefCell::new(Some(AnnotState::default())));
    let editor_ver = signal(0u64);
    let layout_ver = signal(0u64);
    let popup = signal(Option::<Popup>::None);
    let layout_sig = signal(region_toolbar_layout(&[], true));
    let annot_ver = signal(0u64);
    let init_flag = signal(false);
    let toast = signal(Option::<ToastNotification>::None);
    let copy_in_flight = signal(false);

    // The ellipse or freehand shape the selection was made with; `None` for a rectangle. It is fitted to the
    // selection when used, so moving and resizing need not touch it.
    let outline = signal(None::<CaptureRegion>);

    // Copy leaves the overlay open and runs no after-capture tasks.
    let copy_region = move || {
        if copy_in_flight.get_untracked() || !options.with_untracked(offers_copy) {
            return;
        }
        let scale = scale_sig.get_untracked();
        let source = backdrop.with_untracked(|b| {
            annot_store.with(|c| {
                c.borrow()
                    .as_ref()
                    .and_then(|st| {
                        let outline = outline.get_untracked();
                        regions_sig.with_untracked(|added| {
                            copy_source(st, b.as_ref(), selection.get_untracked(), outline.as_ref(), added, scale)
                        })
                    })
            })
        });
        let Some(source) = source else {
            return;
        };
        let copied = move || {
            toast.set(Some(ToastNotification {
                icon: Some(ia::CLIPBOARD),
                text: tr(ed::MainViewModel_ImageCopiedToClipboard).to_owned(),
                copy_path: None,
            }));
            let _ = set_timeout(Duration::from_secs(3), move || toast.set(None));
        };
        if sharex_nsh_editor::is_headless() {
            copied();
            return;
        }
        copy_in_flight.set(true);
        spawn(async move {
            let result = run_blocking(move || sharex_core::clipboard::copy_image(&source.render())).await;
            copy_in_flight.set(false);
            if result.is_ok() {
                copied();
            }
        });
    };

    let sync_open = move || {
        let is_open = open.get();
        if is_open && !init_flag.get_untracked() {
            init_flag.set(true);
            let opts = options.get_untracked();
            show_magnifier.set(opts.show_magnifier);
            show_fps.set(opts.show_fps);
            mag_size.set(opts.magnifier_size);
            let bg_scale = backdrop.with_untracked(|b| b.as_ref().map_or(1.0, |bg| bg.scale.max(0.1)));
            scale_sig.set(bg_scale);
            mag_pixels.set(normalize_magnifier_pixel_count(
                opts.magnifier_pixel_count as i32,
                opts.magnifier_size,
                bg_scale,
            ));
            if let Some((vw, vh)) = backdrop.with_untracked(|b| {
                b.as_ref().map(|bg| {
                    (
                        (bg.pixel_width as f32 / bg_scale).max(1.0),
                        (bg.pixel_height as f32 / bg_scale).max(1.0),
                    )
                })
            }) {
                virtual_size.set((vw, vh));
            }
            annot_store.with(|cell| {
                let mut guard = cell.borrow_mut();
                if let Some(st) = guard.as_mut() {
                    st.reset_for_open(opts.editor_options.clone());
                }
            });
            layout_sig.set(region_toolbar_layout(
                &opts.editor_options.toolbar_items,
                !opts.select_only && opts.enable_annotations,
            ));
            layout_ver.update(|v| *v += 1);
            drag_start.set(None);
            selection.set(None);
            active_resize.set(None);
            move_drag.set(None);
            let initial_hover = backdrop.with_untracked(|b| {
                let bg = b.as_ref()?;
                let (px, py) = bg.initial_pointer?;
                let inv = if bg_scale > 0.0 { 1.0 / bg_scale } else { 1.0 };
                cursor.set((px as f32 * inv, py as f32 * inv));
                if !opts.detect_windows {
                    return None;
                }
                let rect = bg.snap_at(px, py)?;
                Some(RegionSelection::from_pixel_rect(rect, bg_scale))
            });
            hovered_snap.set(initial_hover);
            popup.set(None);
            regions_sig.set(Vec::new());
            freehand_pts.set(Vec::new());
            outline.set(None);
            toast.set(None);
            annot_ver.update(|v| *v += 1);
        } else if !is_open && init_flag.get_untracked() {
            init_flag.set(false);
            annot_store.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.clear_for_close();
                }
            });
        }
    };

    let apply_changes = move |ch: Changes| {
        if ch.any() {
            annot_store.with(|cell| {
                let mut guard = cell.borrow_mut();
                if let Some(st_mut) = guard.as_mut() {
                    let _ = apply_annot_changes(st_mut, ch);
                }
            });
            annot_ver.update(|v| *v += 1);
        }
        editor_ver.update(|v| *v += 1);
    };

    let reset_and_cancel = move || {
        if !init_flag.get_untracked() && !open.get_untracked() {
            return;
        }
        init_flag.set(false);
        drag_start.set(None);
        selection.set(None);
        active_resize.set(None);
        move_drag.set(None);
        hovered_snap.set(None);
        popup.set(None);
        regions_sig.set(Vec::new());
        freehand_pts.set(Vec::new());
        annot_store.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.clear_for_close();
            }
        });
        on_cancel();
    };

    let select_region = move |region: CaptureRegion| {
        selection.set(Some(RegionSelection::from_rect_d(region.bounds)));
        outline.set((region.shape != RegionShape::Rectangle).then_some(region));
    };
    // In multi region mode the selection is kept as an added region before another one starts.
    let add_selection = move || {
        if let Some(sel) = selection.get_untracked() {
            let region = outline.with_untracked(|o| active_region(o.as_ref(), sel));
            regions_sig.update(|rs| rs.push(region));
        }
    };
    let reselect_last = move || {
        if selection.get_untracked().is_none() {
            let mut last = None;
            regions_sig.update(|rs| last = rs.pop());
            if let Some(region) = last {
                select_region(region);
            }
        }
    };

    let confirm_sel = move |sel: RegionSelection| {
        // Rendered before the drawings are dropped below. The app crops its own screenshot when there are none.
        let scale = scale_sig.get_untracked();
        // A selection for something else, such as a screen recording, stays a rectangle.
        let outline_now = outline.get_untracked().filter(|_| !options.get_untracked().select_only);
        let added = regions_sig.get_untracked();
        let Some((sel, shapes)) = selected_area(&added, Some(active_region(outline_now.as_ref(), sel)), scale) else {
            return;
        };
        let drawn = backdrop
            .with_untracked(|b| {
                let b = b.as_ref()?;
                annot_store.with(|c| {
                    c.borrow()
                        .as_ref()
                        .filter(|st| st.has_annotations())
                        .map(|st| CopySource::new(st, b, Some(sel.to_pixel_rect(scale)), shapes.clone()))
                })
            })
            .map(CopySource::render);
        init_flag.set(false);
        drag_start.set(None);
        selection.set(None);
        active_resize.set(None);
        move_drag.set(None);
        hovered_snap.set(None);
        popup.set(None);
        regions_sig.set(Vec::new());
        annot_store.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.clear_for_close();
            }
        });
        on_confirm(sel, drawn, shapes);
    };

    when(
        move || {
            sync_open();
            open.get()
        },
        move || {
            let disp_list = displays();
            let surfaces = backdrop.with_untracked(|bg| build_monitor_surfaces(&disp_list, bg.as_ref()));
            let opts_snapshot = options.get_untracked();
            let total_w = surfaces
                .iter()
                .map(|s| s.logical_origin.0 + s.virtual_size.0)
                .fold(1.0f32, f32::max);
            let total_h = surfaces
                .iter()
                .map(|s| s.logical_origin.1 + s.virtual_size.1)
                .fold(1.0f32, f32::max);
            virtual_size.set((total_w, total_h));

            let mut container = view();
            for (idx, surf) in surfaces.into_iter().enumerate() {
                let win_id = if surf.display.is_some() {
                    format!("sharex-nsh-region-{idx}")
                } else {
                    "sharex-nsh-region".to_owned()
                };
                let mon_origin = surf.logical_origin;
                let mon_src = surf.src_rect;
                let mon_size = surf.logical_size;
                let mon_span = surf.virtual_size;
                let show_hud = surf.show_hud;
                let mut attrs = WindowAttributes::default();
                attrs.level = Some(WindowLevel::AboveDock);
                attrs.frame = Some(WindowFrameStyle::None);
                attrs.transparent = Some(opts_snapshot.transparent_region);
                attrs.movable = Some(false);
                attrs.close_on_escape = Some(true);

                let mut win = app_window()
                    .id(win_id)
                    .default_mode(WindowMode::FullScreen)
                    .default_size(size(px(mon_size.0), px(mon_size.1)))
                    .attributes(attrs)
                    .title(tr(sc::RegionCaptureWindow_RectangleRegion))
                    .open(true)
                    .on_open_change(move |change| {
                        if !change.open {
                            reset_and_cancel();
                        }
                    });
                if let Some(d) = &surf.display {
                    win = win.display(d.id);
                }

                let win = win.content(move || {
                    let _ = editor_ver.get();
                    let opts = options.get();
                    let local_viewport = signal(mon_size);
                    let overlay_ref = nsh_core::element::element_ref();
                    let focused_once = std::cell::Cell::new(false);
                    #[cfg(target_os = "windows")]
                    let overlay_window = nsh_core::element::desktop::current_window();
                    let overlay_ref_layout = overlay_ref.clone();
                    let overlay_ref_press = overlay_ref.clone();
                    let to_mods = |m: nsh_core::keymap::Modifiers| AnnotMods {
                        shift: m.shift,
                        control: m.ctrl || m.cmd,
                        alt: m.alt,
                    };
                    let is_drawing_region = move || {
                        annot_store.with(|c| {
                            c.borrow().as_ref().is_some_and(|st| st.active_host.is_some())
                        })
                    };
                    let to_virtual = move |pt: (f32, f32)| -> (f32, f32) {
                        surface_local_to_virtual(
                            mon_origin,
                            mon_span,
                            local_viewport.get_untracked(),
                            pt,
                        )
                    };

                    let snap_at = move |pt: (f32, f32)| {
                        backdrop.with_untracked(|b| {
                            let bg = b.as_ref()?;
                            let scale = bg.scale.max(0.1);
                            let px_x = (pt.0 * scale).round() as i32;
                            let px_y = (pt.1 * scale).round() as i32;
                            let rect = bg.snap_at(px_x, px_y)?;
                            Some(RegionSelection::from_pixel_rect(rect, scale))
                        })
                    };

                    let toolbar_block = when(
                        move || show_hud && !opts.select_only,
                        move || {
                            let off = toolbar_offset.get();
                            view()
                                .absolute()
                                .top(px(14.0 + off.1))
                                .left(px(16.0 + off.0))
                                .cursor(Cursor::Default)
                                .gap_1()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .self_start()
                                        // A press between the controls is not one on the canvas.
                                        .on_press_down(|_: &PressEvent| {})
                                        .child(
                                            view()
                                                .px_2()
                                                .py_2()
                                                .rounded(px(4.0))
                                                .bg(move || theme.bg_toolbar())
                                                .border_1()
                                                .border_color(move || theme.border())
                                                .tooltip(text(tr(sc::RegionCaptureWindow_MoveToolbar)))
                                                .on_press_down(move |e: &PressEvent| {
                                                    if e.clicks >= 2 {
                                                        toolbar_offset.set((0.0, 0.0));
                                                    }
                                                })
                                                .child(
                                                    text("⋮⋮")
                                                        .text_size(px(12.0))
                                                        .text_color(move || theme.text_secondary()),
                                                ),
                                        )
                                        .child(main_toolbar::<AnnotState>(
                                            theme,
                                            ToolbarMetrics {
                                                compact: true,
                                                scale: 1.0,
                                            },
                                            layout_sig,
                                            layout_ver,
                                            popup,
                                            false,
                                            false,
                                            move || {
                                                let _ = editor_ver.get();
                                                annot_store.with(|c| {
                                                    c.borrow()
                                                        .as_ref()
                                                        .map(|st| (st.editor.tool, false, false, false))
                                                })
                                            },
                                            Vec::new,
                                            move |id| {
                                                annot_store.with(|c| {
                                                    c.borrow()
                                                        .as_ref()
                                                        .is_some_and(|st| st.active_host == Some(id))
                                                })
                                            },
                                            Vec::new,
                                            move |kind| {
                                                match kind {
                                                    ItemKind::Host(id) => {
                                                        let shape = match id {
                                                            ELLIPSE_REGION_ITEM_ID => RegionShape::Ellipse,
                                                            FREEHAND_REGION_ITEM_ID => RegionShape::Freehand,
                                                            _ => RegionShape::Rectangle,
                                                        };
                                                        shape_sig.set(shape);
                                                        annot_store.with(|c| {
                                                            if let Some(st) = c.borrow_mut().as_mut() {
                                                                st.active_host = Some(id);
                                                            }
                                                        });
                                                    }
                                                    ItemKind::Builtin(bt) => {
                                                        if let Some(tool) = bt.tool() {
                                                            annot_store.with(|c| {
                                                                if let Some(st) = c.borrow_mut().as_mut() {
                                                                    st.active_host = None;
                                                                    backdrop.with_untracked(|b| {
                                                                        st.ensure_backdrop_loaded(b.as_ref());
                                                                    });
                                                                    st.editor.set_tool(tool);
                                                                }
                                                            });
                                                        }
                                                    }
                                                }
                                                editor_ver.update(|v| *v += 1);
                                            },
                                            move || {},
                                            move |_| {},
                                            move || toolbar_offset.set((0.0, 0.0)),
                                            std::marker::PhantomData,
                                        ))
                                        .child(dynamic(move || {
                                            if !options.with(offers_copy) {
                                                return Vec::new();
                                            }
                                            let _ = (annot_ver.get(), editor_ver.get());
                                            let has_annotations = annot_store.with(|c| {
                                                c.borrow().as_ref().is_some_and(AnnotState::has_annotations)
                                            });
                                            let enabled = has_annotations
                                                || selection.with(|s| s.is_some_and(|s| s.large_enough()))
                                                || !regions_sig.with(Vec::is_empty);
                                            vec![copy_button(theme, enabled, copy_region).into_element()]
                                        })),
                                )
                                .child(when(
                                    move || {
                                        // The active tool is not a signal; its changes bump `editor_ver`.
                                        let _ = editor_ver.get();
                                        !is_drawing_region()
                                    },
                                    move || {
                                        view().test_id("region-tool-options").self_start().on_press_down(|_: &PressEvent| {}).child(dynamic(move || {
                                            let _ = editor_ver.get();
                                            vec![
                                                options_toolbar(
                                                    theme,
                                                    ToolbarMetrics {
                                                        compact: true,
                                                        scale: 1.0,
                                                    },
                                                    annot_store,
                                                    editor_ver,
                                                    popup,
                                                    |s: &AnnotState| &s.editor,
                                                    |s: &mut AnnotState| &mut s.editor,
                                                    apply_changes,
                                                )
                                                .into_element(),
                                            ]
                                        }))
                                    },
                                ))
                        },
                    );

                    let hud_bar = when(
                        move || show_hud,
                        move || {
                            view()
                                .absolute()
                                .bottom(px(16.0))
                                .left(px(16.0))
                                .cursor(Cursor::Default)
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(px(6.0))
                                .bg(hsla(0.0, 0.0, 0.08, 0.9))
                                .child(
                                    text(move || {
                                        let (cx, cy) = cursor.get();
                                        let scale = scale_sig.get();
                                        let hex = backdrop.with(|b| {
                                            let bg = b.as_ref()?;
                                            let px_x = (cx * scale).round().max(0.0) as u32;
                                            let px_y = (cy * scale).round().max(0.0) as u32;
                                            bg.sample_hex(px_x, px_y)
                                        });
                                        let fps_suffix = if show_fps.get() {
                                            fps_readout
                                                .get()
                                                .map(|f| format!(" · {f} FPS"))
                                                .unwrap_or_default()
                                        } else {
                                            String::new()
                                        };
                                        match (selection.get(), hovered_snap.get(), hex) {
                                            (Some(sel), _, _) => {
                                                let pr = sel.to_pixel_rect(scale);
                                                let info = ruler_text(pr).replace('\n', " · ");
                                                format!("{info}{fps_suffix}")
                                            }
                                            (None, Some(snap), Some(h)) => format!(
                                                "Snap ({} × {}) · {h}{fps_suffix}",
                                                snap.width.round() as u32,
                                                snap.height.round() as u32
                                            ),
                                            (_, _, Some(h)) => format!(
                                                "({}, {}) · {h}{fps_suffix}",
                                                cx.round() as i32,
                                                cy.round() as i32
                                            ),
                                            _ => format!("({:.0}, {:.0}){fps_suffix}", cx, cy),
                                        }
                                    })
                                    .text_size(px(12.0))
                                    .text_color(hsla(0.0, 0.0, 0.96, 1.0)),
                                )
                                .child(action_button(
                                    theme,
                                    move || match shape_sig.get() {
                                        RegionShape::Rectangle => tr(sc::RegionCaptureWindow_RectangleRegion),
                                        RegionShape::Ellipse => tr(sc::RegionCaptureWindow_EllipseRegion),
                                        RegionShape::Freehand => tr(sc::RegionCaptureWindow_FreehandRegion),
                                    },
                                    ActionVariant::Secondary,
                                    move || {
                                        let next = match shape_sig.get_untracked() {
                                            RegionShape::Rectangle => RegionShape::Ellipse,
                                            RegionShape::Ellipse => RegionShape::Freehand,
                                            RegionShape::Freehand => RegionShape::Rectangle,
                                        };
                                        shape_sig.set(next);
                                        let id = match next {
                                            RegionShape::Rectangle => RECTANGLE_REGION_ITEM_ID,
                                            RegionShape::Ellipse => ELLIPSE_REGION_ITEM_ID,
                                            RegionShape::Freehand => FREEHAND_REGION_ITEM_ID,
                                        };
                                        annot_store.with(|c| {
                                            if let Some(st) = c.borrow_mut().as_mut() {
                                                st.active_host = Some(id);
                                            }
                                        });
                                        editor_ver.update(|v| *v += 1);
                                    },
                                ))
                                .child(action_button(
                                    theme,
                                    move || {
                                        let state = if show_magnifier.get() {
                                            tr(m::ScreenRecorderBar_On)
                                        } else {
                                            tr(m::ScreenRecorderBar_Off)
                                        };
                                        format!("{}: {state}", tr(m::TaskSettingsWindow_ShowMagnifier))
                                    },
                                    ActionVariant::Secondary,
                                    move || show_magnifier.update(|v| *v = !*v),
                                ))
                                .child(when(
                                    move || {
                                        opts.multi_region_mode
                                            && (selection.with(Option::is_some) || !regions_sig.with(Vec::is_empty))
                                    },
                                    move || {
                                        action_button(
                                            theme,
                                            tr(u::MessageBox_OK),
                                            ActionVariant::Primary,
                                            move || {
                                                reselect_last();
                                                if let Some(sel) = selection.get_untracked() {
                                                    confirm_sel(sel);
                                                }
                                            },
                                        )
                                    },
                                ))
                                .child(action_button(
                                    theme,
                                    tr(m::MainMenuBuilder_Fullscreen),
                                    ActionVariant::Primary,
                                    move || {
                                        let (vw, vh) = virtual_size.get_untracked();
                                        outline.set(None);
                                        regions_sig.set(Vec::new());
                                        confirm_sel(RegionSelection {
                                            x: 0.0,
                                            y: 0.0,
                                            width: vw,
                                            height: vh,
                                        });
                                    },
                                ))
                                .child(action_button(
                                    theme,
                                    tr(sc::ScreenRecordWindow_Cancel),
                                    ActionVariant::Secondary,
                                    move || reset_and_cancel(),
                                ))
                        },
                    );

                    let show_crosshair = opts.show_screen_crosshair || opts.show_center_crosshair;

                    let backdrop_layer = canvas(move || {
                        let (vw, vh) = local_viewport.get();
                        let full = bounds(point(px(0.0), px(0.0)), size(px(vw), px(vh)));

                        backdrop.with(|b| {
                            let mut painter = Painter::new();
                            let Some(bg) = b.as_ref() else {
                                let fallback_bg = if opts.transparent_region {
                                    hsla(0.0, 0.0, 0.0, 0.0)
                                } else {
                                    hsla(0.0, 0.0, 0.08, 1.0)
                                };
                                return painter.fill_color(fallback_bg).fill_rect(0.0, 0.0, vw, vh);
                            };
                            let mon_src_bounds = bounds(
                                point(
                                    ScaledPixels(mon_src.x as f32),
                                    ScaledPixels(mon_src.y as f32),
                                ),
                                size(
                                    ScaledPixels(mon_src.width as f32),
                                    ScaledPixels(mon_src.height as f32),
                                ),
                            );
                            painter = painter.draw_image_part_src(
                                &bg.image,
                                Some(mon_src_bounds),
                                full,
                            );
                            let _ = annot_ver.get();
                            let annot_frame = annot_store.with(|cell| {
                                cell.borrow().as_ref().map(|st| st.layers.frame())
                            });
                            if let Some(frame) = annot_frame
                                && frame.has_annotations()
                            {
                                let mon_scale = (mon_src.width as f32 / vw.max(1.0)).max(0.001);
                                let mon_target = LayerTarget {
                                    width: bg.pixel_width,
                                    height: bg.pixel_height,
                                    view: sharex_render::View::identity(),
                                    origin: (
                                        -(mon_src.x as f32) / mon_scale,
                                        -(mon_src.y as f32) / mon_scale,
                                    ),
                                    scale: mon_scale,
                                };
                                painter = frame.paint_annotations_over(
                                    painter,
                                    &mon_target,
                                    &bg.image,
                                );
                            }
                            painter
                        })
                    })
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h_full()
                    .pointer_events(PointerEvents::None);

                    let selection_layer = canvas(move || {
                        let mut painter = Painter::new();
                        let (vw, vh) = local_viewport.get();
                        let to_local = move |r: RectD| {
                            surface_virtual_rect_to_local(mon_origin, mon_span, (vw, vh), r)
                        };
                        let accent = theme.accent();

                        let local_rect = RectD::new(
                            mon_origin.0 as f64,
                            mon_origin.1 as f64,
                            mon_span.0 as f64,
                            mon_span.1 as f64,
                        );
                        let active_sel = selection.get().or_else(|| hovered_snap.get());
                        // The selection as it is drawn, in the window's points.
                        let active = active_sel.map(|sel| {
                            let local = RegionSelection::from_rect_d(to_local(sel.to_rect_d()));
                            // A window under the pointer is outlined with the ellipse tool's shape.
                            let shape = if selection.get().is_some() {
                                outline.get()
                            } else {
                                hover_outline(shape_sig.get())
                            }
                            .filter(|_| !opts.select_only)
                            .map(|o| o.fitted(local.to_rect_d()));
                            (local, shape)
                        });
                        let added: Vec<CaptureRegion> = regions_sig
                            .with(|rs| rs.iter().map(|r| r.fitted(to_local(r.bounds))).collect());

                        let dim_alpha = if opts.transparent_region { 0.25 } else { 0.45 };
                        let mut clear = added.clone();
                        clear.extend(active.as_ref().map(|(local, shape)| {
                            shape.clone().unwrap_or_else(|| CaptureRegion::new(RegionShape::Rectangle, local.to_rect_d()))
                        }));
                        painter = shade_outside(painter, to_local(local_rect), &clear, hsla(0.0, 0.0, 0.0, dim_alpha));

                        for region in &added {
                            painter = painter.stroke_color(accent).line_width(1.0);
                            painter = stroke_outline(painter, region);
                        }

                        if let Some((local_sel, shape)) = active {
                            painter = painter.stroke_color(accent).line_width(2.0);
                            painter = match &shape {
                                Some(shape) => stroke_outline(painter, shape),
                                None => painter.stroke_rect(local_sel.to_bounds()),
                            };
                            let ticks = ruler_ticks(local_sel.to_rect_d());
                            painter = painter.fill_color(accent);
                            for tk in ticks {
                                painter = painter.fill_rect(
                                    tk.x as f32,
                                    tk.y as f32,
                                    tk.width as f32,
                                    tk.height as f32,
                                );
                            }
                            let resizable = shape.is_none_or(|s| s.shape != RegionShape::Freehand);
                            for n in ResizeNode::ALL.into_iter().filter(|_| resizable) {
                                let p = n.position(&local_sel.to_rect_d());
                                painter = painter.fill_color(accent).fill_rect(
                                    p.0 as f32 - 4.0,
                                    p.1 as f32 - 4.0,
                                    8.0,
                                    8.0,
                                );
                            }
                        }
                        painter
                    })
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h_full()
                    .pointer_events(PointerEvents::None);

                    let magnifier_layer = when(
                        move || show_magnifier.get() && backdrop.with(Option::is_some),
                        move || {
                            view()
                                .absolute()
                                .top(px(0.0))
                                .left(px(0.0))
                                .w(move || px(mag_size.get() as f32))
                                .h(move || px(mag_size.get() as f32))
                                .pointer_events(PointerEvents::None)
                                .translate_x(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    let loupe = mag_size.get() as f32;
                                    let (lx, _) = magnifier_origin(lcx, lcy, vw, vh, loupe);
                                    px(lx.clamp(0.0, (vw - loupe).max(0.0)))
                                })
                                .translate_y(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    let loupe = mag_size.get() as f32;
                                    let (_, ly) = magnifier_origin(lcx, lcy, vw, vh, loupe);
                                    px(ly.clamp(0.0, (vh - loupe).max(0.0)))
                                })
                                .opacity(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    if point_in_viewport(lcx, lcy, vw, vh) { 1.0_f32 } else { 0.0_f32 }
                                })
                                .child(
                                    canvas(move || {
                                        let (vw, vh) = local_viewport.get();
                                        let (vcx, vcy) = cursor.get();
                                        let (lcx, lcy) = surface_virtual_to_local(
                                            mon_origin,
                                            mon_span,
                                            (vw, vh),
                                            (vcx, vcy),
                                        );
                                        if !point_in_viewport(lcx, lcy, vw, vh) {
                                            return Painter::new();
                                        }
                                        let loupe = mag_size.get() as f32;
                                        let src_w = (mag_pixels.get() as f32).max(5.0);
                                        let accent = theme.accent();
                                        backdrop.with(|b| {
                                            let painter = Painter::new();
                                            let Some(bg) = b.as_ref() else {
                                                return painter;
                                            };
                                            let px_x = vcx * bg.scale;
                                            let px_y = vcy * bg.scale;
                                            let src_bounds = bounds(
                                                point(
                                                    ScaledPixels(
                                                        (px_x - src_w * 0.5).clamp(
                                                            0.0,
                                                            (bg.pixel_width as f32 - src_w).max(0.0),
                                                        ),
                                                    ),
                                                    ScaledPixels(
                                                        (px_y - src_w * 0.5).clamp(
                                                            0.0,
                                                            (bg.pixel_height as f32 - src_w).max(0.0),
                                                        ),
                                                    ),
                                                ),
                                                size(ScaledPixels(src_w), ScaledPixels(src_w)),
                                            );
                                            let loupe_dst = bounds(
                                                point(px(0.0), px(0.0)),
                                                size(px(loupe), px(loupe)),
                                            );
                                            painter
                                                .draw_image_part_src(
                                                    &bg.image,
                                                    Some(src_bounds),
                                                    loupe_dst,
                                                )
                                                .stroke_color(accent)
                                                .line_width(2.0)
                                                .stroke_rect(loupe_dst)
                                                .fill_color(hsla(0.0, 0.0, 1.0, 0.8))
                                                .fill_rect(loupe * 0.5, 0.0, 1.0, loupe)
                                                .fill_rect(0.0, loupe * 0.5, loupe, 1.0)
                                        })
                                    })
                                    .w_full()
                                    .h_full()
                                    .pointer_events(PointerEvents::None),
                                )
                        },
                    );

                    let crosshair_v = when(
                        move || show_crosshair,
                        move || {
                            view()
                                .absolute()
                                .top(px(0.0))
                                .left(px(0.0))
                                .w(px(1.0))
                                .h_full()
                                .pointer_events(PointerEvents::None)
                                .bg(move || screen_crosshair_color(theme.accent()))
                                .translate_x(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, _) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    px(lcx.clamp(0.0, vw))
                                })
                                .opacity(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    if point_in_viewport(lcx, lcy, vw, vh) { 1.0_f32 } else { 0.0_f32 }
                                })
                        },
                    );

                    let crosshair_h = when(
                        move || show_crosshair,
                        move || {
                            view()
                                .absolute()
                                .top(px(0.0))
                                .left(px(0.0))
                                .w_full()
                                .h(px(1.0))
                                .pointer_events(PointerEvents::None)
                                .bg(move || screen_crosshair_color(theme.accent()))
                                .translate_y(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (_, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    px(lcy.clamp(0.0, vh))
                                })
                                .opacity(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    if point_in_viewport(lcx, lcy, vw, vh) { 1.0_f32 } else { 0.0_f32 }
                                })
                        },
                    );

                    let crosshair_reticle = when(
                        move || show_crosshair,
                        move || {
                            let halo = hsla(0.0, 0.0, 0.0, 0.85);
                            let core = hsla(0.0, 0.0, 1.0, 0.98);
                            view()
                                .absolute()
                                .top(px(0.0))
                                .left(px(0.0))
                                .w(px(RETICLE_SIZE))
                                .h(px(RETICLE_SIZE))
                                .pointer_events(PointerEvents::None)
                                .translate_x(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    px(crosshair_reticle_origin(lcx, lcy).0)
                                })
                                .translate_y(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    px(crosshair_reticle_origin(lcx, lcy).1)
                                })
                                .opacity(move || {
                                    let (vw, vh) = local_viewport.get();
                                    let (lcx, lcy) = surface_virtual_to_local(
                                        mon_origin,
                                        mon_span,
                                        (vw, vh),
                                        cursor.get(),
                                    );
                                    if point_in_viewport(lcx, lcy, vw, vh) { 1.0_f32 } else { 0.0_f32 }
                                })
                                // Left arm (dark halo + bright core)
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(0.0))
                                        .top(px(RETICLE_HALF - 1.0))
                                        .w(px(RETICLE_ARM_LEN))
                                        .h(px(3.0))
                                        .bg(halo)
                                        .pointer_events(PointerEvents::None),
                                )
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(1.0))
                                        .top(px(RETICLE_HALF))
                                        .w(px(RETICLE_ARM_LEN - 2.0))
                                        .h(px(1.0))
                                        .bg(core)
                                        .pointer_events(PointerEvents::None),
                                )
                                // Right arm (dark halo + bright core)
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_ARM_FAR))
                                        .top(px(RETICLE_HALF - 1.0))
                                        .w(px(RETICLE_ARM_LEN))
                                        .h(px(3.0))
                                        .bg(halo)
                                        .pointer_events(PointerEvents::None),
                                )
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_ARM_FAR + 1.0))
                                        .top(px(RETICLE_HALF))
                                        .w(px(RETICLE_ARM_LEN - 2.0))
                                        .h(px(1.0))
                                        .bg(core)
                                        .pointer_events(PointerEvents::None),
                                )
                                // Top arm (dark halo + bright core)
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_HALF - 1.0))
                                        .top(px(0.0))
                                        .w(px(3.0))
                                        .h(px(RETICLE_ARM_LEN))
                                        .bg(halo)
                                        .pointer_events(PointerEvents::None),
                                )
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_HALF))
                                        .top(px(1.0))
                                        .w(px(1.0))
                                        .h(px(RETICLE_ARM_LEN - 2.0))
                                        .bg(core)
                                        .pointer_events(PointerEvents::None),
                                )
                                // Bottom arm (dark halo + bright core)
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_HALF - 1.0))
                                        .top(px(RETICLE_ARM_FAR))
                                        .w(px(3.0))
                                        .h(px(RETICLE_ARM_LEN))
                                        .bg(halo)
                                        .pointer_events(PointerEvents::None),
                                )
                                .child(
                                    view()
                                        .absolute()
                                        .left(px(RETICLE_HALF))
                                        .top(px(RETICLE_ARM_FAR + 1.0))
                                        .w(px(1.0))
                                        .h(px(RETICLE_ARM_LEN - 2.0))
                                        .bg(core)
                                        .pointer_events(PointerEvents::None),
                                )
                        },
                    );

                    view()
                        .flex_1()
                        .size_full()
                        .relative()
                        .focusable(true)
                        .cursor(overlay_cursor(show_crosshair))
                        .element_ref(&overlay_ref)
                        .bg(hsla(0.0, 0.0, 0.0, 0.0))
                        .on_layout(move |b: &Bounds<Points>| {
                            if show_hud && !focused_once.replace(true) {
                                overlay_ref_layout.focus();
                                // Opened from the tray, the app is not in the
                                // foreground, and showing a window does not put it there.
                                #[cfg(target_os = "windows")]
                                overlay_window.focus();
                            }
                            let lw = b.size.width.0.max(1.0);
                            let lh = b.size.height.0.max(1.0);
                            local_viewport.set((lw, lh));
                            virtual_size.update(|cur| {
                                cur.0 = cur.0.max(mon_origin.0 + mon_span.0);
                                cur.1 = cur.1.max(mon_origin.1 + mon_span.1);
                            });
                        })
                        .on_key_down(move |e: &KeyEvent| {
                            let m = e.modifiers;
                            let has_selected_annot = annot_store.with(|c| {
                                c.borrow()
                                    .as_ref()
                                    .and_then(|st| st.editor.selected_id())
                                    .is_some()
                            });
                            // With regions added and none selected, Enter captures those, not the window under the
                            // pointer.
                            if e.key.as_str() == "enter" {
                                reselect_last();
                            }
                            let active_target = selection
                                .get_untracked()
                                .or_else(|| hovered_snap.get_untracked());
                            let outcome = evaluate_region_key(
                                e.key.as_str(),
                                m.shift,
                                m.ctrl || m.cmd,
                                m.alt,
                                popup.get_untracked().is_some(),
                                !is_drawing_region(),
                                has_selected_annot,
                                active_target,
                                virtual_size.get_untracked(),
                            );
                            match outcome {
                                RegionKeyOutcome::None => {}
                                RegionKeyOutcome::ClosePopup => popup.set(None),
                                RegionKeyOutcome::EditorEscape => {
                                    let (handled, ch) = annot_store.with(|c| {
                                        c.borrow_mut().as_mut().map_or(
                                            (false, Changes::NONE),
                                            |st| st.editor.escape(),
                                        )
                                    });
                                    apply_changes(ch);
                                    if !handled {
                                        reset_and_cancel();
                                    }
                                }
                                RegionKeyOutcome::Cancel => reset_and_cancel(),
                                RegionKeyOutcome::Confirm(sel) => {
                                    // Enter takes the window under the pointer when nothing is selected.
                                    if selection.get_untracked().is_none() {
                                        outline.set(hover_outline(shape_sig.get_untracked()));
                                    }
                                    confirm_sel(sel);
                                }
                                RegionKeyOutcome::Copy => copy_region(),
                                RegionKeyOutcome::CycleShape => {
                                    let next = match shape_sig.get_untracked() {
                                        RegionShape::Rectangle => RegionShape::Ellipse,
                                        RegionShape::Ellipse => RegionShape::Freehand,
                                        RegionShape::Freehand => RegionShape::Rectangle,
                                    };
                                    shape_sig.set(next);
                                }
                                RegionKeyOutcome::UpdateSelection(next) => selection.set(Some(next)),
                                RegionKeyOutcome::ClearSelection => selection.set(None),
                                RegionKeyOutcome::DeleteSelectedAnnotation => {
                                    let ch = annot_store.with(|c| {
                                        c.borrow_mut()
                                            .as_mut()
                                            .map_or(Changes::NONE, |st| st.editor.delete_selected())
                                    });
                                    apply_changes(ch);
                                }
                            }
                        })
                        .on_context_menu(move |ev: &ContextMenuEvent| {
                            let pt = to_virtual((ev.position.x.0, ev.position.y.0));
                            cursor.set(pt);
                            let dragging = drag_start.get_untracked().is_some()
                                || active_resize.get_untracked().is_some()
                                || move_drag.get_untracked().is_some();
                            let scale = scale_sig.get_untracked();
                            let ap = AnnotPoint::new(pt.0 * scale, pt.1 * scale);
                            let hit_annot = !is_drawing_region()
                                && !opts.select_only
                                && annot_store.with(|c| {
                                    c.borrow()
                                        .as_ref()
                                        .and_then(|st| st.editor.hit_test_active_tool(ap))
                                        .is_some()
                                });
                            let hit_region = selection.get_untracked().is_some_and(|sel| {
                                sel.to_rect_d().contains((pt.0 as f64, pt.1 as f64))
                            }) || regions_sig.with_untracked(|rs| {
                                rs.iter().any(|r| r.contains((pt.0 as f64, pt.1 as f64)))
                            });

                            match evaluate_right_click(
                                popup.get_untracked().is_some(),
                                dragging,
                                hit_annot,
                                hit_region,
                            ) {
                                RegionRightClickOutcome::ClosePopup => popup.set(None),
                                RegionRightClickOutcome::AbortDrag => {
                                    drag_start.set(None);
                                    active_resize.set(None);
                                    move_drag.set(None);
                                    freehand_pts.set(Vec::new());
                                    selection.set(None);
                                }
                                RegionRightClickOutcome::RemoveShape => {
                                    if hit_annot {
                                        let ch = annot_store.with(|c| {
                                            let mut guard = c.borrow_mut();
                                            let Some(st) = guard.as_mut() else {
                                                return Changes::NONE;
                                            };
                                            if let Some(id) = st.editor.hit_test_active_tool(ap) {
                                                st.editor.select(Some(id));
                                                st.editor.delete_selected()
                                            } else {
                                                Changes::NONE
                                            }
                                        });
                                        apply_changes(ch);
                                    } else {
                                        let at = (pt.0 as f64, pt.1 as f64);
                                        if selection.get_untracked().is_some_and(|sel| sel.to_rect_d().contains(at)) {
                                            selection.set(None);
                                            outline.set(None);
                                        } else {
                                            regions_sig.update(|rs| {
                                                if let Some(pos) = rs.iter().rposition(|r| r.contains(at)) {
                                                    rs.remove(pos);
                                                }
                                            });
                                        }
                                    }
                                }
                                RegionRightClickOutcome::CancelCapture => reset_and_cancel(),
                            }
                        })
                        .on_wheel(move |e: &WheelEvent| {
                            let grow = e.delta.xy().1 > 0.0;
                            if e.modifiers.ctrl || e.modifiers.cmd {
                                let next = zoom_magnifier(
                                    mag_size.get_untracked(),
                                    mag_pixels.get_untracked(),
                                    grow,
                                    scale_sig.get_untracked(),
                                );
                                mag_pixels.set(next);
                            } else {
                                match resize_magnifier(
                                    mag_size.get_untracked(),
                                    mag_pixels.get_untracked(),
                                    grow,
                                ) {
                                    selection::MagnifierChange::Set { size, pixel_count } => {
                                        show_magnifier.set(true);
                                        mag_size.set(size);
                                        mag_pixels.set(pixel_count);
                                    }
                                    selection::MagnifierChange::Hide => show_magnifier.set(false),
                                    selection::MagnifierChange::Unchanged => {}
                                }
                            }
                        })
                        .on_pinch(move |e: &PinchEvent| {
                            let grow = e.delta.0 > 0.0;
                            let next = zoom_magnifier(
                                mag_size.get_untracked(),
                                mag_pixels.get_untracked(),
                                grow,
                                scale_sig.get_untracked(),
                            );
                            mag_pixels.set(next);
                        })
                        .test_id("region-overlay")
                        .on_press_down(move |ev: &PressEvent| {
                            overlay_ref_press.focus();
                            let pt = to_virtual((ev.position.x.0, ev.position.y.0));
                            cursor.set(pt);
                            if !is_drawing_region() && !opts.select_only {
                                let scale = scale_sig.get_untracked();
                                let ap = AnnotPoint::new(pt.0 * scale, pt.1 * scale);
                                let mods = to_mods(ev.modifiers);
                                let ch = annot_store.with(|c| {
                                    let mut guard = c.borrow_mut();
                                    let Some(st) = guard.as_mut() else {
                                        return Changes::NONE;
                                    };
                                    backdrop.with_untracked(|b| {
                                        st.ensure_backdrop_loaded(b.as_ref());
                                    });
                                    let res = st.editor.press(ap, mods);
                                    if matches!(res, PressResult::None) {
                                        Changes::SELECTION
                                    } else {
                                        Changes::ALL
                                    }
                                });
                                apply_changes(ch);
                                return;
                            }
                            if let Some(sel) = selection.get_untracked() {
                                let rd = sel.to_rect_d();
                                // A freehand shape can be moved but not resized, as in C# ShareX.
                                let freehand = outline.with_untracked(|o| {
                                    o.as_ref().is_some_and(|o| o.shape == RegionShape::Freehand)
                                });
                                if !freehand && let Some(node) = drag_resize_handle(pt, rd, 8.0) {
                                    active_resize.set(Some(node));
                                    drag_start.set(Some(pt));
                                    return;
                                }
                                if rd.contains((pt.0 as f64, pt.1 as f64)) {
                                    move_drag.set(Some((pt, sel)));
                                    return;
                                }
                            }
                            if opts.multi_region_mode && !opts.select_only {
                                // Pressing an added region makes it the one being edited.
                                let at = (pt.0 as f64, pt.1 as f64);
                                let mut pressed = None;
                                regions_sig.update(|rs| {
                                    pressed = rs.iter().rposition(|r| r.contains(at)).map(|i| rs.remove(i));
                                });
                                add_selection();
                                if let Some(region) = pressed {
                                    select_region(region);
                                    move_drag.set(selection.get_untracked().map(|sel| (pt, sel)));
                                    return;
                                }
                            }
                            selection.set(None);
                            drag_start.set(Some(pt));
                            outline.set(match shape_sig.get_untracked() {
                                RegionShape::Rectangle => None,
                                shape => Some(CaptureRegion::new(shape, RectD::default())),
                            });
                            if shape_sig.get_untracked() == RegionShape::Freehand {
                                freehand_pts.set(vec![(pt.0 as f64, pt.1 as f64)]);
                                hovered_snap.set(None);
                            } else if opts.detect_windows {
                                hovered_snap.set(snap_at(pt));
                            } else {
                                hovered_snap.set(None);
                            }
                        })
                        .on_mouse_move(move |ev: &MouseEvent| {
                            if show_fps.get_untracked() {
                                fps_counter.with(|c| {
                                    let mut f = c.borrow_mut();
                                    f.tick(Instant::now());
                                    if let Some(val) = f.fps() {
                                        fps_readout.set(Some(val));
                                    }
                                });
                            }
                            let pt = to_virtual((ev.position.x.0, ev.position.y.0));
                            cursor.set(pt);
                            if !is_drawing_region() && !opts.select_only {
                                let scale = scale_sig.get_untracked();
                                let ap = AnnotPoint::new(pt.0 * scale, pt.1 * scale);
                                let mods = to_mods(ev.modifiers);
                                let ch = annot_store.with(|c| {
                                    c.borrow_mut()
                                        .as_mut()
                                        .map_or(Changes::NONE, |st| st.editor.drag(ap, mods))
                                });
                                // A hover over the toolbar ends up here too. With nothing changed,
                                // a new version would rebuild the toolbar under the pointer and
                                // lose a press on it.
                                if ch.any() {
                                    apply_changes(ch);
                                }
                                return;
                            }
                            if let (Some(node), Some(prev)) =
                                (active_resize.get_untracked(), drag_start.get_untracked())
                            {
                                if let Some(sel) = selection.get_untracked() {
                                    let resized = node.resize(
                                        &sel.to_rect_d(),
                                        ((pt.0 - prev.0) as f64, (pt.1 - prev.1) as f64),
                                    );
                                    selection.set(Some(RegionSelection::from_rect_d(resized)));
                                    drag_start.set(Some(pt));
                                }
                                return;
                            }
                            if let Some((orig_pt, orig_sel)) = move_drag.get_untracked() {
                                let dx = pt.0 - orig_pt.0;
                                let dy = pt.1 - orig_pt.1;
                                let (vw, vh) = virtual_size.get_untracked();
                                selection.set(Some(RegionSelection {
                                    x: (orig_sel.x + dx).clamp(0.0, (vw - orig_sel.width).max(0.0)),
                                    y: (orig_sel.y + dy).clamp(0.0, (vh - orig_sel.height).max(0.0)),
                                    width: orig_sel.width,
                                    height: orig_sel.height,
                                }));
                                return;
                            }
                            if let Some(start) = drag_start.get_untracked() {
                                if shape_sig.get_untracked() == RegionShape::Freehand {
                                    freehand_pts
                                        .update(|pts| pts.push((pt.0 as f64, pt.1 as f64)));
                                    let cr = freehand_pts
                                        .with(|pts| CaptureRegion::freehand(pts.clone()));
                                    selection.set(Some(RegionSelection::from_rect_d(cr.bounds)));
                                    outline.set(Some(cr));
                                } else {
                                    let drag = RegionSelection::from_drag(start, pt);
                                    if drag.large_enough() || !drag.is_click_jitter() {
                                        hovered_snap.set(None);
                                        let (vw, vh) = virtual_size.get_untracked();
                                        let rd = selection_rect(
                                            (start.0 as f64, start.1 as f64),
                                            (pt.0 as f64, pt.1 as f64),
                                            (vw as f64, vh as f64),
                                            ev.modifiers.shift,
                                        );
                                        selection.set(Some(RegionSelection::from_rect_d(rd)));
                                    }
                                }
                            } else if opts.detect_windows && let Some(snap) = snap_at(pt) {
                                hovered_snap.set(Some(snap));
                            } else {
                                hovered_snap.set(None);
                            }
                        })
                        .on_mouse_up(move |ev: &MouseEvent| {
                            if ev.button.is_some_and(|b| b != MouseButton::Left) {
                                return;
                            }
                            let pt = to_virtual((ev.position.x.0, ev.position.y.0));
                            if !is_drawing_region() && !opts.select_only {
                                let scale = scale_sig.get_untracked();
                                let ap = AnnotPoint::new(pt.0 * scale, pt.1 * scale);
                                let mods = to_mods(ev.modifiers);
                                let ch = annot_store.with(|c| {
                                    c.borrow_mut()
                                        .as_mut()
                                        .map_or(Changes::NONE, |st| st.editor.release(ap, mods))
                                });
                                // As above: a release with no stroke in progress changes nothing.
                                if ch.any() {
                                    apply_changes(ch);
                                }
                                return;
                            }
                            if active_resize.get_untracked().is_some()
                                || move_drag.get_untracked().is_some()
                            {
                                active_resize.set(None);
                                move_drag.set(None);
                                drag_start.set(None);
                                return;
                            }
                            let start_opt = drag_start.get_untracked();
                            drag_start.set(None);
                            if let Some(start) = start_opt {
                                let snap = opts
                                    .detect_windows
                                    .then(|| snap_at(start).or_else(|| hovered_snap.get_untracked()))
                                    .flatten();
                                // A freehand region is what its path encloses; the path usually ends where it
                                // started. A path too small to be one counts as a click.
                                let freehand = outline
                                    .get_untracked()
                                    .filter(|o| o.shape == RegionShape::Freehand);
                                let released = match freehand {
                                    Some(path) if path.is_valid_selection() => {
                                        Some(RegionSelection::from_rect_d(path.bounds))
                                    }
                                    Some(_) => {
                                        outline.set(None);
                                        RegionSelection::released(pt, pt, snap)
                                    }
                                    None => RegionSelection::released(start, pt, snap),
                                };
                                let Some(sel) = released else {
                                    selection.set(None);
                                    return;
                                };
                                if opts.multi_region_mode || opts.select_only || !opts.quick_capture {
                                    selection.set(Some(sel));
                                } else {
                                    confirm_sel(sel);
                                }
                            }
                        })
                        .child(backdrop_layer)
                        .child(selection_layer)
                        .child(magnifier_layer)
                        .child(crosshair_v)
                        .child(crosshair_h)
                        .child(crosshair_reticle)
                        .child(toolbar_block)
                        .child(hud_bar)
                        .child(when(move || show_hud, move || toast_overlay(theme, toast, |_| ())))
                });
                container = container.child(win);
            }
            container
        },
    )
}

const SCREEN_CROSSHAIR_ALPHA: f32 = 0.85;

/// Screen-wide crosshair line color derived from the active theme accent color.
pub fn screen_crosshair_color(accent: Hsla) -> Hsla {
    hsla(accent.h, accent.s, accent.l, (accent.a * SCREEN_CROSSHAIR_ALPHA).clamp(0.0, 1.0))
}

/// Cursor shown on the region capture surface: hidden while the overlay renders its own crosshair
/// so the OS hardware cursor cannot visibly race ahead of the crosshair intersection.
pub fn overlay_cursor(show_crosshair: bool) -> Cursor {
    if show_crosshair {
        Cursor::None
    } else {
        Cursor::Crosshair
    }
}

/// Backward-compatible Region overlay helper using default options.
pub fn region_overlay_window(
    theme: ShareXTheme,
    open: Signal<bool>,
    backdrop: Signal<Option<RegionBackdrop>>,
    on_confirm: impl Fn(RegionSelection, Option<RgbaImage>, Vec<CaptureRegion>) + Copy + 'static,
    on_cancel: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let default_opts = signal(RegionOverlayOptions::default());
    region_overlay_window_with_options(
        theme,
        open,
        backdrop,
        default_opts,
        on_confirm,
        on_cancel,
    )
}

fn apply_annot_changes(st_mut: &mut AnnotState, ch: Changes) -> bool {
    if !ch.any() {
        return false;
    }
    if st_mut.editor.document.annotations.is_empty() {
        st_mut.layers.clear();
        return true;
    }
    let (w, h) = (
        st_mut.editor.document.width(),
        st_mut.editor.document.height(),
    );
    let target = LayerTarget::for_image(w, h, 1.0);
    let _ = st_mut.layers.update(
        &mut st_mut.renderer,
        &st_mut.editor,
        &mut st_mut.effect_textures,
        &target,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_normalizes_reverse_coordinates() {
        let sel = RegionSelection::from_drag((400.0, 300.0), (100.0, 50.0));
        assert_eq!(
            sel,
            RegionSelection {
                x: 100.0,
                y: 50.0,
                width: 300.0,
                height: 250.0
            }
        );
        assert_eq!(
            sel.to_pixel_rect(1.25),
            PixelRect {
                x: 125,
                y: 63,
                width: 375,
                height: 313
            }
        );
    }

    #[test]
    fn click_jitter_captures_window_without_leaving_a_tiny_crop() {
        let start = (100.0, 100.0);
        let window = RegionSelection::from_pixel_rect(pixel_rect(0, 0, 800, 600), 1.25);
        let jitter = (100.0, 101.0);
        assert_eq!(RegionSelection::released(start, jitter, Some(window)), Some(window));
        assert_eq!(RegionSelection::released(start, (105.0, 101.0), Some(window)), Some(window));
        assert_eq!(RegionSelection::released(start, jitter, None), None);
        assert_eq!(RegionSelection::released(start, (300.0, 101.0), Some(window)), None);
        let tiny = RegionSelection::from_rect_d(selection_rect(
            (100.0, 100.0), (100.0, 101.0), (3072.0, 1728.0), false,
        ));
        assert_eq!(tiny.to_pixel_rect(1.25), pixel_rect(125, 125, 1, 3));
        assert_eq!(evaluate_region_key("Enter", false, false, false, false, false, false,
            Some(tiny), (3072.0, 1728.0)), RegionKeyOutcome::None);
        let drag = RegionSelection::released(start, (420.0, 260.0), Some(window)).unwrap();
        assert_eq!(drag.to_pixel_rect(1.25), pixel_rect(125, 125, 400, 200));
    }

    #[test]
    fn backdrop_samples_hex_and_window_snap() {
        let rgba = vec![0x09, 0xAA, 0xFF, 0xFF, 0, 0, 0, 255];
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(2, 1, rgba.clone()),
            pixel_width: 2,
            pixel_height: 1,
            scale: 1.0,
            snap_rects: vec![PixelRect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            }],
            monitors: vec![pixel_rect(0, 0, 2, 1)],
            initial_pointer: None,
            raw_rgba: std::sync::Arc::new(rgba),
        };
        assert_eq!(bg.sample_hex(0, 0).as_deref(), Some("#09AAFF"));
        assert!(bg.snap_at(1, 0).is_some());
        assert!(bg.snap_at(5, 5).is_none());
    }

    #[test]
    fn region_toolbar_layout_keeps_host_shapes_and_excludes_crop() {
        let layout = region_toolbar_layout(&[], true);
        assert!(layout.items.iter().any(|i| i.id == RECTANGLE_REGION_ITEM_ID && i.visible));
        assert!(layout.items.iter().any(|i| i.id == ELLIPSE_REGION_ITEM_ID && !i.visible));
        assert!(layout.items.iter().any(|i| i.id == FREEHAND_REGION_ITEM_ID && !i.visible));
        assert!(!layout.items.iter().any(|i| matches!(i.kind.tool(), Some(EditorTool::Crop | EditorTool::CutOut))));
    }

    #[test]
    fn escape_cancels_overlay_for_dom_and_lowercase_keys() {
        for key in ["Escape", "escape"] {
            assert_eq!(
                evaluate_region_key(key, false, false, false, false, false, false, None, (1920.0, 1080.0)),
                RegionKeyOutcome::Cancel
            );
            assert_eq!(
                evaluate_region_key(key, false, false, false, true, false, false, None, (1920.0, 1080.0)),
                RegionKeyOutcome::ClosePopup
            );
            assert_eq!(
                evaluate_region_key(key, false, false, false, false, true, false, None, (1920.0, 1080.0)),
                RegionKeyOutcome::EditorEscape
            );
        }
    }

    #[test]
    fn dom_arrow_enter_tab_and_delete_keys_map_correctly() {
        let sel = RegionSelection {
            x: 100.0,
            y: 100.0,
            width: 50.0,
            height: 40.0,
        };
        assert_eq!(
            evaluate_region_key("Enter", false, false, false, false, false, false, Some(sel), (1920.0, 1080.0)),
            RegionKeyOutcome::Confirm(sel)
        );
        assert_eq!(
            evaluate_region_key("Tab", false, false, false, false, false, false, None, (1920.0, 1080.0)),
            RegionKeyOutcome::CycleShape
        );
        assert_eq!(
            evaluate_region_key("ArrowRight", true, false, false, false, false, false, Some(sel), (1920.0, 1080.0)),
            RegionKeyOutcome::UpdateSelection(RegionSelection {
                x: 110.0,
                y: 100.0,
                width: 50.0,
                height: 40.0,
            })
        );
        assert_eq!(
            evaluate_region_key("Delete", false, false, false, false, false, true, Some(sel), (1920.0, 1080.0)),
            RegionKeyOutcome::DeleteSelectedAnnotation
        );
        assert_eq!(
            evaluate_region_key("Delete", false, false, false, false, false, false, Some(sel), (1920.0, 1080.0)),
            RegionKeyOutcome::ClearSelection
        );
    }

    #[test]
    fn right_click_cancels_when_empty_or_removes_targeted_shape() {
        assert_eq!(
            evaluate_right_click(false, false, false, false),
            RegionRightClickOutcome::CancelCapture
        );
        assert_eq!(
            evaluate_right_click(false, true, false, false),
            RegionRightClickOutcome::AbortDrag
        );
        assert_eq!(
            evaluate_right_click(false, false, false, true),
            RegionRightClickOutcome::RemoveShape
        );
        assert_eq!(
            evaluate_right_click(false, false, true, false),
            RegionRightClickOutcome::RemoveShape
        );
        assert_eq!(
            evaluate_right_click(true, false, false, false),
            RegionRightClickOutcome::ClosePopup
        );
    }

    #[test]
    fn multi_monitor_surfaces_cover_every_display() {
        use nsh_core::desktop::DisplayId;
        let d1 = Display::new(
            DisplayId(1),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            true,
        );
        let d2 = Display::new(
            DisplayId(2),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            false,
        );
        let rgba = vec![0u8; 3200 * 1080 * 4];
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(3200, 1080, rgba.clone()),
            pixel_width: 3200,
            pixel_height: 1080,
            scale: 1.0,
            snap_rects: vec![],
            monitors: vec![
                pixel_rect(0, 0, 1920, 1080),
                pixel_rect(1920, 0, 1280, 720),
            ],
            initial_pointer: None,
            raw_rgba: std::sync::Arc::new(rgba),
        };
        let surfaces = build_monitor_surfaces(&[d1, d2], Some(&bg));
        assert_eq!(surfaces.len(), 2);
        assert_eq!(surfaces[0].src_rect, pixel_rect(0, 0, 1920, 1080));
        assert_eq!(surfaces[0].logical_origin, (0.0, 0.0));
        assert!(surfaces[0].show_hud);
        assert_eq!(surfaces[1].src_rect, pixel_rect(1920, 0, 1280, 720));
        assert_eq!(surfaces[1].logical_origin, (1920.0, 0.0));
        assert!(!surfaces[1].show_hud);
    }

    #[test]
    fn surfaces_match_monitors_by_position_not_list_order() {
        use nsh_core::desktop::DisplayId;
        let d1 = Display::new(
            DisplayId(1),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            true,
        );
        let d2 = Display::new(
            DisplayId(2),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            false,
        );
        let rgba = vec![0u8; 4];
        // The backend listed the right hand monitor first.
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(1, 1, rgba.clone()),
            pixel_width: 3200,
            pixel_height: 1080,
            scale: 1.0,
            snap_rects: vec![],
            monitors: vec![
                pixel_rect(1920, 0, 1280, 720),
                pixel_rect(0, 0, 1920, 1080),
            ],
            initial_pointer: None,
            raw_rgba: std::sync::Arc::new(rgba),
        };
        let surfaces = build_monitor_surfaces(&[d1, d2], Some(&bg));
        assert_eq!(surfaces[0].src_rect, pixel_rect(0, 0, 1920, 1080));
        assert_eq!(surfaces[0].logical_origin, (0.0, 0.0));
        assert!(surfaces[0].show_hud);
        assert_eq!(surfaces[1].src_rect, pixel_rect(1920, 0, 1280, 720));
        assert_eq!(surfaces[1].logical_origin, (1920.0, 0.0));
        assert_eq!(surfaces[1].virtual_size, (1280.0, 720.0));
    }

    #[test]
    fn stacked_monitors_listed_bottom_first_still_match() {
        use nsh_core::desktop::DisplayId;
        let top = Display::new(
            DisplayId(1),
            bounds(point(px(0.0), px(0.0)), size(px(1600.0), px(900.0))),
            bounds(point(px(0.0), px(0.0)), size(px(1600.0), px(900.0))),
            true,
        );
        let bottom = Display::new(
            DisplayId(2),
            bounds(point(px(0.0), px(900.0)), size(px(1024.0), px(768.0))),
            bounds(point(px(0.0), px(900.0)), size(px(1024.0), px(768.0))),
            false,
        );
        let rgba = vec![0u8; 4];
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(1, 1, rgba.clone()),
            pixel_width: 1600,
            pixel_height: 1668,
            scale: 1.0,
            snap_rects: vec![],
            monitors: vec![pixel_rect(0, 900, 1024, 768), pixel_rect(0, 0, 1600, 900)],
            initial_pointer: None,
            raw_rgba: std::sync::Arc::new(rgba),
        };
        let surfaces = build_monitor_surfaces(&[top, bottom], Some(&bg));
        assert_eq!(surfaces[0].src_rect, pixel_rect(0, 0, 1600, 900));
        assert_eq!(surfaces[1].src_rect, pixel_rect(0, 900, 1024, 768));
    }

    #[test]
    fn mixed_scale_surfaces_map_pointer_and_selection_to_source_pixels() {
        use nsh_core::desktop::DisplayId;
        // 1x primary (1920x1080 px) left of a 2x display (1280x720 points, 2560x1440 px).
        let d1 = Display::new(
            DisplayId(1),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            bounds(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0))),
            true,
        );
        let d2 = Display::new(
            DisplayId(2),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            bounds(point(px(1920.0), px(0.0)), size(px(1280.0), px(720.0))),
            false,
        );
        let rgba = vec![0u8; 4];
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(1, 1, rgba.clone()),
            pixel_width: 4480,
            pixel_height: 1440,
            scale: 1.0,
            snap_rects: vec![],
            monitors: vec![
                pixel_rect(0, 0, 1920, 1080),
                pixel_rect(1920, 0, 2560, 1440),
            ],
            initial_pointer: None,
            raw_rgba: std::sync::Arc::new(rgba),
        };
        let surfaces = build_monitor_surfaces(&[d1, d2], Some(&bg));
        let s2 = &surfaces[1];
        assert_eq!(s2.logical_size, (1280.0, 720.0));
        assert_eq!(s2.virtual_size, (2560.0, 1440.0));

        // 100 points into the 2x display are 200 source pixels.
        let v = surface_local_to_virtual(s2.logical_origin, s2.virtual_size, s2.logical_size, (100.0, 50.0));
        assert_eq!(v, (2120.0, 100.0));
        let sel = RegionSelection::from_drag(
            v,
            surface_local_to_virtual(s2.logical_origin, s2.virtual_size, s2.logical_size, (300.0, 150.0)),
        );
        assert_eq!(sel.to_pixel_rect(bg.scale), pixel_rect(2120, 100, 400, 200));

        // Drawing maps the same selection back to where the pointer was.
        let local = surface_virtual_rect_to_local(
            s2.logical_origin,
            s2.virtual_size,
            s2.logical_size,
            sel.to_rect_d(),
        );
        assert_eq!((local.x, local.y, local.width, local.height), (100.0, 50.0, 200.0, 100.0));

        // The 1x display is unchanged.
        let s1 = &surfaces[0];
        assert_eq!(
            surface_local_to_virtual(s1.logical_origin, s1.virtual_size, s1.logical_size, (100.0, 50.0)),
            (100.0, 50.0)
        );
    }

    #[test]
    fn selection_only_release_and_escape_update_region_layers() {
        let mut st = AnnotState::default();
        let bg = RgbaImage::from_pixel(200, 150, image::Rgba([40, 80, 120, 255]));
        st.editor.document = sharex_annotate::Document::new(bg);
        st.editor.set_tool(EditorTool::Rectangle);
        let mods = sharex_annotate::Modifiers::default();

        // Draw and keep active: layers split while interacting.
        st.editor.press(AnnotPoint::new(20.0, 20.0), mods);
        let ch_drag = st.editor.drag(AnnotPoint::new(100.0, 90.0), mods);
        assert!(apply_annot_changes(&mut st, ch_drag));
        assert!(st.layers.is_split());

        // Release returns Changes::SELECTION; must still collapse layers to rest.
        let ch_rel = st.editor.release(AnnotPoint::new(100.0, 90.0), mods);
        assert!(ch_rel.selection && !ch_rel.image, "unexpected release changes: {ch_rel:?}");
        assert!(apply_annot_changes(&mut st, ch_rel));
        assert!(!st.layers.is_split());

        // Draw a second shape and press Escape: must clear the ghost shape and collapse layers.
        st.editor.press(AnnotPoint::new(120.0, 20.0), mods);
        let ch_drag2 = st.editor.drag(AnnotPoint::new(180.0, 80.0), mods);
        assert!(apply_annot_changes(&mut st, ch_drag2));
        assert!(st.layers.is_split());
        assert_eq!(st.editor.document.annotations.len(), 2);

        let (handled, ch_esc) = st.editor.escape();
        assert!(handled && ch_esc.selection && !ch_esc.image, "unexpected escape changes: {ch_esc:?}");
        assert!(apply_annot_changes(&mut st, ch_esc));
        assert!(!st.layers.is_split());
        assert_eq!(st.editor.document.annotations.len(), 1);
    }

    #[test]
    fn annot_state_hydrates_backdrop_lazily_and_releases_on_close() {
        let pixels = std::sync::Arc::new(vec![128u8; 640 * 360 * 4]);
        let bg = RegionBackdrop {
            image: ImageSrc::rgba(640, 360, vec![128u8; 640 * 360 * 4]),
            pixel_width: 640,
            pixel_height: 360,
            scale: 1.0,
            snap_rects: Vec::new(),
            monitors: Vec::new(),
            initial_pointer: None,
            raw_rgba: pixels,
        };

        let mut st = AnnotState::default();
        st.reset_for_open(EditorOptions::default());
        assert!(!st.backdrop_loaded);
        assert_eq!(st.editor.document.image.dimensions(), (1, 1));

        st.editor.set_tool(EditorTool::Arrow);
        st.ensure_backdrop_loaded(Some(&bg));
        assert!(st.backdrop_loaded);
        assert_eq!(st.editor.document.image.dimensions(), (640, 360));
        assert_eq!(st.editor.tool, EditorTool::Arrow);

        st.clear_for_close();
        assert!(!st.backdrop_loaded);
        assert_eq!(st.editor.document.image.dimensions(), (1, 1));
        assert_eq!(st.active_host, Some(RECTANGLE_REGION_ITEM_ID));
    }

    #[test]
    fn screen_crosshair_color_matches_theme_accent() {
        use sharex_nsh_ui::Rgba8Ext;
        use sharex_theme::{Palette, Rgba8, ThemeKind};

        let default_accent = Palette::dark().accent.to_hsla();
        let default_line = screen_crosshair_color(default_accent);
        assert!((default_line.h - default_accent.h).abs() < 1e-5);
        assert!((default_line.s - default_accent.s).abs() < 1e-5);
        assert!((default_line.l - default_accent.l).abs() < 1e-5);
        assert!((default_line.a - SCREEN_CROSSHAIR_ALPHA).abs() < 1e-5);

        let custom_accent = Palette::with_kind_and_accent(ThemeKind::Dark, Rgba8::rgb(0x007D41))
            .accent
            .to_hsla();
        let custom_line = screen_crosshair_color(custom_accent);
        assert!((custom_line.h - custom_accent.h).abs() < 1e-5);
        assert!((custom_line.s - custom_accent.s).abs() < 1e-5);
        assert!((custom_line.l - custom_accent.l).abs() < 1e-5);
        assert!((custom_line.a - SCREEN_CROSSHAIR_ALPHA).abs() < 1e-5);
        assert!((custom_line.h - default_line.h).abs() > 0.05);
    }

    #[test]
    fn overlay_cursor_hides_os_pointer_only_when_crosshair_is_shown() {
        assert_eq!(overlay_cursor(true), Cursor::None);
        assert_eq!(overlay_cursor(false), Cursor::Crosshair);
    }

    #[test]
    fn surface_local_cursor_and_magnifier_placement_stay_in_bounds() {
        assert_eq!(
            surface_virtual_to_local((1920.0, 0.0), (2560.0, 1440.0), (1280.0, 720.0), (2120.0, 100.0)),
            (100.0, 50.0)
        );
        assert!(point_in_viewport(100.0, 50.0, 1280.0, 720.0));
        assert!(!point_in_viewport(-1.0, 50.0, 1280.0, 720.0));
        assert!(!point_in_viewport(1281.0, 50.0, 1280.0, 720.0));

        assert_eq!(magnifier_origin(100.0, 100.0, 1280.0, 720.0, 150.0), (120.0, 120.0));
        assert_eq!(magnifier_origin(1200.0, 680.0, 1280.0, 720.0, 150.0), (1030.0, 510.0));
        assert_eq!(magnifier_origin(50.0, 50.0, 100.0, 100.0, 150.0), (8.0, 8.0));
    }

    #[test]
    fn crosshair_reticle_stays_centered_on_intersection_including_edges() {
        assert_eq!(crosshair_reticle_origin(100.0, 200.0), (90.0, 190.0));
        assert_eq!(crosshair_reticle_origin(0.0, 0.0), (-10.0, -10.0));
        assert_eq!(crosshair_reticle_origin(1920.0, 1080.0), (1910.0, 1070.0));
        // Left and right arms are symmetric around the 1px intersection at RETICLE_HALF.
        assert_eq!(RETICLE_HALF - RETICLE_ARM_LEN, RETICLE_ARM_FAR - (RETICLE_HALF + 1.0));
    }

    #[test]
    fn ctrl_c_copies_and_plain_c_does_nothing() {
        let eval = |ctrl| {
            evaluate_region_key("c", false, ctrl, false, false, false, false, None, (100.0, 100.0))
        };
        assert_eq!(eval(true), RegionKeyOutcome::Copy);
        assert_eq!(eval(false), RegionKeyOutcome::None);
    }

    fn copy_backdrop() -> RegionBackdrop {
        let raw = std::sync::Arc::new([10u8, 20, 30, 255].repeat(100 * 80));
        RegionBackdrop {
            image: ImageSrc::rgba(100, 80, vec![0u8; 100 * 80 * 4]),
            pixel_width: 100,
            pixel_height: 80,
            scale: 1.0,
            snap_rects: Vec::new(),
            monitors: Vec::new(),
            initial_pointer: None,
            raw_rgba: raw,
        }
    }

    #[test]
    fn copy_takes_the_selection_with_its_annotations() {
        let backdrop = copy_backdrop();
        let selection = Some(RegionSelection { x: 10.0, y: 10.0, width: 50.0, height: 40.0 });
        let mut st = AnnotState::default();
        assert!(copy_source(&st, Some(&backdrop), None, None, &[], 1.0).is_none());

        let plain = copy_source(&st, Some(&backdrop), selection, None, &[], 1.0).unwrap().render();
        assert_eq!(plain.dimensions(), (50, 40));
        assert!(plain.pixels().all(|p| p.0 == [10, 20, 30, 255]));

        st.ensure_backdrop_loaded(Some(&backdrop));
        st.editor.set_tool(EditorTool::Rectangle);
        let mods = AnnotMods::default();
        st.editor.press(AnnotPoint::new(20.0, 20.0), mods);
        st.editor.drag(AnnotPoint::new(40.0, 35.0), mods);
        st.editor.release(AnnotPoint::new(40.0, 35.0), mods);
        assert!(st.has_annotations());

        let drawn = copy_source(&st, Some(&backdrop), selection, None, &[], 1.0).unwrap().render();
        assert_eq!(drawn.dimensions(), (50, 40));
        assert_ne!(drawn.as_raw(), plain.as_raw());
        let whole = copy_source(&st, Some(&backdrop), None, None, &[], 1.0).unwrap().render();
        assert_eq!(whole.dimensions(), (100, 80));
    }

    /// The dim left at each pixel after replaying the operations the preview shades with.
    fn shade(painter: Painter, width: u32, height: u32) -> tiny_skia::Pixmap {
        use nsh_core::canvas::{CanvasOp, Num, PathOp};
        use tiny_skia::{BlendMode, PathBuilder, Pixmap, Rect, Transform};
        let n = |v: Num| v.get(|_| 0.0);
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let mut paint = tiny_skia::Paint { anti_alias: false, ..Default::default() };
        let mut path = PathBuilder::new();
        for op in painter.finish().ops {
            match op {
                CanvasOp::FillStyle(nsh_core::canvas::Paint::Color(color)) => {
                    paint.set_color_rgba8(0, 0, 0, color.0 as u8);
                }
                CanvasOp::Composite(mode) => {
                    paint.blend_mode = match mode {
                        Composite::DestinationOut => BlendMode::DestinationOut,
                        _ => BlendMode::SourceOver,
                    };
                }
                CanvasOp::FillRect([x, y, w, h]) => {
                    let rect = Rect::from_xywh(n(x), n(y), n(w), n(h)).unwrap();
                    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                }
                CanvasOp::BeginPath => path = PathBuilder::new(),
                CanvasOp::Path(PathOp::Rect([x, y, w, h])) => {
                    path.push_rect(Rect::from_xywh(n(x), n(y), n(w), n(h)).unwrap());
                }
                CanvasOp::Path(PathOp::MoveTo(x, y)) => path.move_to(n(x), n(y)),
                CanvasOp::Path(PathOp::LineTo(x, y)) => path.line_to(n(x), n(y)),
                CanvasOp::Path(PathOp::Ellipse { geometry: [x, y, rx, ry, _], .. }) => {
                    let (x, y, rx, ry) = (n(x), n(y), n(rx), n(ry));
                    path.push_oval(Rect::from_ltrb(x - rx, y - ry, x + rx, y + ry).unwrap());
                }
                CanvasOp::Path(PathOp::Close) => path.close(),
                CanvasOp::Fill(None, rule) => {
                    let rule = match rule {
                        FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
                        FillRule::NonZero => tiny_skia::FillRule::Winding,
                    };
                    if let Some(path) = path.clone().finish() {
                        pixmap.fill_path(&path, &paint, rule, Transform::identity(), None);
                    }
                }
                other => panic!("the shading does not use {other:?}"),
            }
        }
        pixmap
    }

    #[test]
    fn overlapping_shapes_are_not_dimmed_in_the_preview() {
        let clear = [
            CaptureRegion::new(RegionShape::Ellipse, RectD::new(20.0, 20.0, 100.0, 80.0)),
            // Over the corner of the ellipse's box, and into the ellipse itself.
            CaptureRegion::new(RegionShape::Rectangle, RectD::new(10.0, 10.0, 50.0, 40.0)),
        ];
        let surface = RectD::new(0.0, 0.0, 200.0, 150.0);
        let pixmap = shade(shade_outside(Painter::new(), surface, &clear, hsla(0.0, 0.0, 0.0, 0.45)), 200, 150);
        let dim = |x, y| pixmap.pixel(x, y).unwrap().alpha();
        let outside = dim(180, 130);
        assert!(outside > 0);
        for (x, y) in [(22, 22), (50, 40), (70, 60), (12, 12)] {
            assert_eq!(dim(x, y), 0, "({x}, {y}) is captured");
        }
        // Inside the ellipse's box, outside both shapes: dimmed once, as everywhere else.
        assert_eq!(dim(115, 95), outside);
    }

}
