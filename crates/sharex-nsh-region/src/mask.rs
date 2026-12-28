//! Cuts a captured image to its regions: several of them, or an ellipse or freehand one.

use image::{Rgba, RgbaImage};
use tiny_skia::{FillRule, Mask, Path, PathBuilder, Rect, Transform};

use crate::selection::{CaptureRegion, RegionShape};

/// Makes everything outside all of `regions` transparent, with antialiased edges for ellipses and freehand shapes,
/// as C# ShareX does. The regions are in the pixels of `image`. No regions leave the image as it is.
pub fn mask_region(image: &mut RgbaImage, regions: &[CaptureRegion]) {
    if regions.is_empty() {
        return;
    }
    let (width, height) = image.dimensions();
    let mut covered = vec![0u8; width as usize * height as usize];
    for region in regions {
        let (Some(path), Some(mut mask)) = (path_of(region), Mask::new(width, height)) else {
            continue;
        };
        mask.fill_path(&path, FillRule::EvenOdd, true, Transform::identity());
        for (all, &one) in covered.iter_mut().zip(mask.data()) {
            *all = (*all).max(one);
        }
    }
    for (pixel, cover) in image.pixels_mut().zip(covered) {
        if cover == 0 {
            *pixel = Rgba([0; 4]);
        } else if cover < 255 {
            pixel.0[3] = ((u16::from(pixel.0[3]) * u16::from(cover) + 127) / 255) as u8;
        }
    }
}

fn path_of(region: &CaptureRegion) -> Option<Path> {
    let b = region.bounds;
    match region.shape {
        // Whole pixels, so a rectangle has hard edges.
        RegionShape::Rectangle => Rect::from_ltrb(
            b.x.floor() as f32,
            b.y.floor() as f32,
            b.right().ceil() as f32,
            b.bottom().ceil() as f32,
        )
        .map(PathBuilder::from_rect),
        RegionShape::Ellipse => {
            Rect::from_xywh(b.x as f32, b.y as f32, b.width as f32, b.height as f32).and_then(PathBuilder::from_oval)
        }
        RegionShape::Freehand => {
            let mut builder = PathBuilder::new();
            for (i, &(x, y)) in region.points.iter().enumerate() {
                if i == 0 {
                    builder.move_to(x as f32, y as f32);
                } else {
                    builder.line_to(x as f32, y as f32);
                }
            }
            builder.close();
            builder.finish()
        }
    }
}
