//! GraphonEngine: bounded, ordered CPU tessellation of final shapes.
//! Workers only own epaint data; they never build widgets or access a Context.

use crate::tessellator::Tessellator;
use crate::{ClippedPrimitive, ClippedShape, ColorMode, Primitive, Shape, TextureId};
use rayon::prelude::*;
use std::cell::Cell;
use std::sync::OnceLock;

// An ordinary warmed terrain-editor frame is ~450 top-level shapes. Keep
// its exact serial path (no worker wake, scan, cloning, or partition allocation).
const MIN_SHAPES: usize = 512;
const MAX_THREADS: usize = 4;
thread_local! { static WORK: Cell<(usize, usize)> = const { Cell::new((0, 0)) }; }

// Keep upstream behaviour for other egui integrations without changing
// TessellationOptions' public structure or serialised fields.
thread_local! { static GE_EDITOR: Cell<bool> = const { Cell::new(false) }; }
pub(crate) fn enabled() -> bool {
    GE_EDITOR.get()
}

/// Use GE's bounded geometry policy for this synchronous editor call.
pub fn editor_frame<R>(build: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            GE_EDITOR.set(self.0);
        }
    }
    let _guard = Restore(GE_EDITOR.replace(true));
    build()
}

/// Nonempty input jobs and distinct participating CPU threads, for the last
/// call on this thread. Counts include a serial fallback, not the idle pool.
pub fn last_work() -> (usize, usize) {
    WORK.get()
}

pub(crate) fn record_serial(nonempty: bool) {
    WORK.set((usize::from(nonempty), usize::from(nonempty)));
}

fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism().ok()?.get();
        // Leave CPU time for the owner and render thread. A user's Rayon
        // width is an upper bound, never reconfigure the shared global pool.
        let limit = std::env::var("RAYON_NUM_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(MAX_THREADS);
        let width = (cpus / 2).min(MAX_THREADS).min(limit);
        (width >= 2)
            .then(|| {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(width)
                    .thread_name(|i| format!("egui-geometry-{i}"))
                    .build()
                    .ok()
            })
            .flatten()
    })
    .as_ref()
}

// A PathStroke UV callback is user code and can depend on call order or
// thread identity. PaintCallbacks, in contrast, are carried through uncalled.
fn weight(shape: &Shape) -> Option<usize> {
    let n = match shape {
        Shape::Vec(group) => {
            return group
                .iter()
                .try_fold(1usize, |n, s| Some(n.saturating_add(weight(s)?)));
        }
        Shape::Path(p) if matches!(p.stroke.color, ColorMode::UV(_)) => return None,
        Shape::CubicBezier(p) if matches!(p.stroke.color, ColorMode::UV(_)) => return None,
        Shape::QuadraticBezier(p) if matches!(p.stroke.color, ColorMode::UV(_)) => return None,
        Shape::Text(t) => 4 + t.galley.num_vertices / 8,
        Shape::Path(p) => 4 + p.points.len(),
        Shape::CubicBezier(_) | Shape::QuadraticBezier(_) | Shape::Ellipse(_) => 48,
        Shape::Mesh(m) => 2 + m.vertices.len() / 8,
        Shape::Rect(_) | Shape::Circle(_) => 8,
        _ => 1,
    };
    Some(n)
}

// Split only where both leaves really reach epaint's batching decision. A
// culled user-texture mesh can leave an *empty default-texture* tail in the
// serial stream; never infer its actual texture from the requested texture.
// None = unsafe split, Some(false) = hard barrier, Some(true) = stitch mesh.
fn boundary(left: &ClippedShape, right: &ClippedShape) -> Option<bool> {
    if !left.clip_rect.is_positive()
        || !right.clip_rect.is_positive()
        || matches!(left.shape, Shape::Vec(_))
        || matches!(right.shape, Shape::Vec(_))
    {
        return None;
    }
    if left.clip_rect != right.clip_rect
        || matches!(left.shape, Shape::Callback(_))
        || matches!(right.shape, Shape::Callback(_))
    {
        return Some(false);
    }
    (left.shape.texture_id() == TextureId::default())
        .then(|| right.shape.texture_id() == TextureId::default())
}

pub(crate) fn try_build(
    tess: &Tessellator,
    shapes: &mut Vec<ClippedShape>,
) -> Option<Vec<ClippedPrimitive>> {
    if shapes.len() < MIN_SHAPES {
        return None;
    }
    let total = shapes
        .iter()
        .try_fold(0usize, |n, s| Some(n.saturating_add(weight(&s.shape)?)))?;
    let pool = pool()?;
    let max_jobs = pool.current_num_threads() * 2;
    let per_job = total.div_ceil(max_jobs).max(1);
    let mut cuts = Vec::with_capacity(max_jobs);
    let mut budget = 0usize;
    for (i, pair) in shapes.windows(2).enumerate() {
        budget = budget.saturating_add(weight(&pair[0].shape)?);
        if budget >= per_job
            && cuts.len() + 1 < max_jobs
            && let Some(stitch) = boundary(&pair[0], &pair[1])
        {
            cuts.push((i + 1, stitch));
            budget = 0;
        }
    }
    if cuts.is_empty() {
        return None;
    }

    // Split the caller's owned frame into disjoint borrowed slices. No copies
    // of the shape array or per-shape jobs: each worker moves its input once.
    let mut tail = shapes.as_mut_slice();
    let mut jobs = Vec::with_capacity(cuts.len() + 1);
    let (mut begin, mut stitch_left) = (0, false);
    for (end, stitch_next) in cuts {
        let (batch, rest) = tail.split_at_mut(end - begin);
        jobs.push((stitch_left, batch));
        tail = rest;
        begin = end;
        stitch_left = stitch_next;
    }
    jobs.push((stitch_left, tail));
    let count = jobs.len();
    let batches = pool.install(|| {
        jobs.into_par_iter()
            .map(|(stitch, shapes)| {
                let mut local = tess.clone();
                let mut out = Vec::new();
                for shape in shapes {
                    local.tessellate_clipped_shape(
                        ClippedShape {
                            clip_rect: shape.clip_rect,
                            shape: std::mem::replace(&mut shape.shape, Shape::Noop),
                        },
                        &mut out,
                    );
                }
                let bit = 1u32 << rayon::current_thread_index().expect("private worker");
                (stitch, bit, out)
            })
            .collect::<Vec<_>>()
    });

    shapes.clear(); // consumed; only final debug processing remains
    let mut out: Vec<ClippedPrimitive> = Vec::new();
    let mut workers = 0;
    for (stitch, bit, batch) in batches {
        workers |= bit;
        let mut batch = batch.into_iter();
        if stitch {
            let head = batch.next().expect("positive right leaf");
            let tail = out.last_mut().expect("positive left leaf");
            debug_assert_eq!(tail.clip_rect, head.clip_rect);
            let (Primitive::Mesh(left), Primitive::Mesh(right)) =
                (&mut tail.primitive, head.primitive)
            else {
                unreachable!("proven mesh boundary");
            };
            left.append(right);
        }
        out.extend(batch);
    }
    WORK.set((count, workers.count_ones() as usize));
    Some(out) // debug overlays, empty-batch pruning & validation happen once upstream
}
