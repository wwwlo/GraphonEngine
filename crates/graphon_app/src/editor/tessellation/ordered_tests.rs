use super::tests::{assert_same, curve};
use super::*;
use egui::epaint::{ClippedShape, PaintCallback, PathShape, PathStroke, RectShape};
use egui::{pos2, vec2, Color32, Context, FontId, Pos2, Rect, Shape, TextureId};
use std::sync::Arc;

#[test]
fn keep_user_uv_callbacks_on_the_frame_owner() {
    let owner = std::thread::current().id();
    let ctx = Context::default();
    ctx.run_ui(Default::default(), |_| {})
        .textures_delta
        .clear();
    let stroke = PathStroke::new_uv(1., move |_, _| {
        assert_eq!(
            std::thread::current().id(),
            owner,
            "user code left frame owner"
        );
        Color32::WHITE
    });
    let path: Shape = PathShape::line(
        (0..40).map(|x| pos2(x as f32, (x % 2) as f32)).collect(),
        stroke,
    )
    .into();
    let shapes = vec![
        ClippedShape {
            clip_rect: Rect::EVERYTHING,
            shape: Shape::Vec(vec![path])
        };
        800
    ];
    set_parallel(&ctx, true);
    assert!(!tessellate(&ctx, shapes, 1.).is_empty());
    assert_eq!(last_geometry_work(), (1, 1));
}

#[test]
fn light_and_empty_frames_do_not_dispatch() {
    let ctx = Context::default();
    ctx.run_ui(Default::default(), |_| {})
        .textures_delta
        .clear();
    set_parallel(&ctx, true);
    assert!(tessellate(&ctx, vec![], 1.).is_empty());
    assert_eq!(last_geometry_work(), (0, 0));
    let _ = tessellate(
        &ctx,
        vec![
            ClippedShape {
                clip_rect: Rect::EVERYTHING,
                shape: Shape::Noop
            };
            32
        ],
        1.,
    );
    assert_eq!(last_geometry_work(), (1, 1));
}

#[test]
fn ordered_geometry_preserves_original_batches_and_workers_at_both_dpis() {
    for dpi in [1.0, 2.0] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(dpi);
        let mut frame = ctx.run_ui(Default::default(), |ui| {
            let rect = Rect::from_min_size(pos2(2., 2.), vec2(180., 128.));
            let small = Rect::from_min_size(pos2(6., 12.), vec2(42., 35.));
            let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
            let cb = Shape::Callback(PaintCallback {
                rect,
                callback: Arc::new(0x291_u32),
            });
            let text = ui.painter().layout_no_wrap(
                "Ёж 測 42".into(),
                FontId::proportional(14.),
                Color32::WHITE,
            );
            for i in 0..1800usize {
                let p = ui
                    .painter()
                    .with_clip_rect(if i / 113 % 2 == 0 { rect } else { small });
                let x = (i % 80) as f32;
                let image = |id, area| Shape::image(TextureId::User(id), area, uv, Color32::WHITE);
                p.add(match i % 23 {
                    0 => cb.clone(),
                    1 => Shape::Vec(vec![
                        image(3, rect),
                        cb.clone(),
                        Shape::Vec(vec![image(7, small)]),
                    ]),
                    2 => Shape::Vec(vec![]),
                    3 => image(8, rect.translate(vec2(500., 500.))), // culled with default empty mesh
                    4 => Shape::Noop,
                    5 => image(8, rect),
                    6 => Shape::Rect(
                        RectShape::filled(rect, 5., Color32::WHITE)
                            .with_texture(TextureId::User(9), uv),
                    ),
                    7 => Shape::circle_filled(pos2(x, 15.), 4.5, Color32::GREEN), // exact atlas discs
                    8 => Shape::galley(pos2(x, 6.), text.clone(), Color32::WHITE),
                    _ => curve(pos2(x, 14.), pos2(150., 100.)),
                });
            }
        });
        let atlas_uploaded = !frame.textures_delta.set.is_empty();
        frame.textures_delta.clear(); // headless; no upload, even if a parity assertion fails
        assert!(atlas_uploaded);
        for debug in [false, true] {
            ctx.tessellation_options_mut(|o| {
                o.debug_paint_clip_rects = debug;
                o.debug_ignore_clip_rects = debug;
            });
            set_parallel(&ctx, false);
            let serial = tessellate(&ctx, frame.shapes.clone(), frame.pixels_per_point);
            set_parallel(&ctx, true);
            let batch = tessellate(&ctx, frame.shapes.clone(), frame.pixels_per_point);
            assert_same(&serial, &batch);
            let (jobs, threads) = last_geometry_work();
            assert!(threads <= 4 && jobs <= 8 && threads <= jobs);
            // Tests remain valid on single-core CI. On a sufficiently large
            // machine make sure this actually covered partitioning.
            if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4)
                && std::env::var("RAYON_NUM_THREADS").as_deref() != Ok("1")
            {
                assert!(jobs >= 2);
            }
        }
    }
}
