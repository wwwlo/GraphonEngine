//! One tessellation policy for editor frames and the paired CPU benchmark.
use egui::epaint::ClippedShape;
use egui::{ClippedPrimitive, Context, Shape};

pub(super) fn set_parallel(ctx: &Context, value: bool) {
    ctx.tessellation_options_mut(|options| options.parallel_tessellation = value);
}

pub(super) fn tessellate(
    ctx: &Context,
    mut shapes: Vec<ClippedShape>,
    pixels_per_point: f32,
) -> Vec<ClippedPrimitive> {
    // epaint 0.36.2 may submit a whole Shape::Vec as one rayon Mesh. A group can
    // contain different texture IDs or PaintCallbacks, neither representable
    // in a single Mesh. Flatten just the groups, as the serial backend does.
    if ctx.tessellation_options(|o| o.parallel_tessellation)
        && shapes.iter().any(|s| matches!(s.shape, Shape::Vec(_)))
    {
        let mut flat = Vec::with_capacity(shapes.len());
        for item in shapes {
            flatten(item, &mut flat);
        }
        shapes = flat;
    }
    ctx.tessellate(shapes, pixels_per_point)
}

fn flatten(item: ClippedShape, dst: &mut Vec<ClippedShape>) {
    if let Shape::Vec(group) = item.shape {
        for shape in group {
            flatten(
                ClippedShape {
                    shape,
                    clip_rect: item.clip_rect,
                },
                dst,
            );
        }
    } else {
        dst.push(item);
    }
}

#[cfg(test)]
mod tests;
