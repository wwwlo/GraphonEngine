//! One geometry policy for editor frames and the paired CPU benchmark.
use egui::epaint::ClippedShape;
use egui::{ClippedPrimitive, Context};

pub(super) fn set_parallel(ctx: &Context, value: bool) {
    ctx.tessellation_options_mut(|options| options.parallel_tessellation = value);
}

pub(super) fn tessellate(
    ctx: &Context,
    shapes: Vec<ClippedShape>,
    pixels_per_point: f32,
) -> Vec<ClippedPrimitive> {
    egui::epaint::ordered_geometry::editor_frame(|| ctx.tessellate(shapes, pixels_per_point))
}

pub(super) fn last_geometry_work() -> (usize, usize) {
    egui::epaint::ordered_geometry::last_work()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod ordered_tests;
