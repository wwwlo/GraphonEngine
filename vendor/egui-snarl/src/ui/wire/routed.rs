//! GE wire routing shared by the graph canvases. No node or pin data is changed.
use super::{WireStyle, sample_bezier, wire_bezier_3, wire_bezier_5};
use egui::{Pos2, pos2};

/// Returns ordered points from output to input in the caller's coordinate space.
/// `frame_size` is the desired horizontal lead at a port. Use the same scale for
/// positions, lead, and corner radius. This helper does not route around obstacles.
pub fn routed_wire_points(style: WireStyle, frame_size: f32, from: Pos2, to: Pos2) -> Vec<Pos2> {
    if !from.is_finite() || !to.is_finite() {
        return Vec::new();
    }
    if from == to {
        return vec![from];
    }
    let frame = if frame_size.is_finite() {
        frame_size.max(0.0)
    } else {
        0.0
    };
    match style {
        WireStyle::Line => vec![from, to],
        WireStyle::Bezier3 | WireStyle::Bezier5 => {
            if frame == 0.0 {
                return vec![from, to];
            }
            // Use the same control points and chord-error sampler as the canvas.
            fn flatten<const N: usize>(control: [Pos2; N], count: usize) -> Vec<Pos2> {
                (0..count)
                    .map(|i| sample_bezier(&control, i as f32 / (count - 1) as f32))
                    .collect()
            }
            if style == WireStyle::Bezier3 {
                let p = wire_bezier_3(frame, from, to);
                flatten(p, super::bezier_draw_samples_number_3(&p, 0.35))
            } else {
                let p = wire_bezier_5(frame, from, to);
                flatten(p, super::bezier_draw_samples_number_5(&p, 0.35))
            }
        }
        WireStyle::Organic => super::organic_wire_points(frame, from, to, &[], 0.0),
        WireStyle::Bus { corner_radius } | WireStyle::AxisAligned { corner_radius } => {
            rounded_route(&manhattan_knots(from, to, frame), corner_radius)
        }
        WireStyle::Subway { corner_radius } => {
            rounded_route(&subway_knots(from, to, frame), corner_radius)
        }
    }
}

type Knots = smallvec::SmallVec<[Pos2; 8]>;

fn manhattan_knots(a: Pos2, b: Pos2, frame: f32) -> Knots {
    if b.x > a.x {
        if a.y == b.y {
            return smallvec::smallvec![a, b];
        }
        let x = f32::midpoint(a.x, b.x);
        return smallvec::smallvec![a, pos2(x, a.y), pos2(x, b.y), b];
    }
    let lead = reverse_lead(a, b, frame);
    let y = reverse_lane(a.y, b.y, lead);
    smallvec::smallvec![
        a,
        pos2(a.x + lead, a.y),
        pos2(a.x + lead, y),
        pos2(b.x - lead, y),
        pos2(b.x - lead, b.y),
        b
    ]
}

fn reverse_lead(a: Pos2, b: Pos2, frame: f32) -> f32 {
    frame
        .max(1.0)
        .min((a.x - b.x).abs().max((a.y - b.y).abs()) * 0.25)
}

// Nearly level backward edges must not run back over the horizontal pins.
fn reverse_lane(ay: f32, by: f32, lead: f32) -> f32 {
    if (by - ay).abs() >= 2.0 * lead {
        f32::midpoint(ay, by)
    } else {
        ay.max(by) + lead
    }
}

fn subway_knots(a: Pos2, b: Pos2, frame: f32) -> Knots {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if dx <= 0.0 {
        // Two chamfered turns reverse the direction without retracing either port.
        let lead = reverse_lead(a, b, frame);
        let y = reverse_lane(a.y, b.y, lead);
        let right = a.x + lead;
        let left = b.x - lead;
        return smallvec::smallvec![
            a,
            pos2(right, a.y),
            pos2(right + (y - a.y).abs() * 0.5, f32::midpoint(y, a.y)),
            pos2(right, y),
            pos2(left, y),
            pos2(left - (b.y - y).abs() * 0.5, f32::midpoint(y, b.y)),
            pos2(left, b.y),
            b
        ];
    }
    if dy == 0.0 {
        return smallvec::smallvec![a, b];
    }
    let lead = frame.max(1.0).min(dx * 0.25);
    let rise = dy.abs();
    let run = dx - 2.0 * lead;
    if rise <= run {
        let inset = (dx - rise) * 0.5;
        return smallvec::smallvec![a, pos2(a.x + inset, a.y), pos2(b.x - inset, b.y), b];
    }
    // A steep connection cannot fit one 45-degree diagonal. Balance the
    // extra rise between symmetric diagonal returns instead of using an
    // arbitrary slope, or turning the port lead backwards.
    let leg = (rise + run) * 0.25;
    let step_y = dy.signum() * leg;
    smallvec::smallvec![
        a,
        pos2(a.x + lead, a.y),
        pos2(a.x + lead + leg, a.y + step_y),
        pos2(b.x - lead - leg, b.y - step_y),
        pos2(b.x - lead, b.y),
        b
    ]
}

fn push_distinct(points: &mut Vec<Pos2>, p: Pos2) {
    if points.last() != Some(&p) {
        points.push(p);
    }
}

pub(in crate::ui) fn rounded_route(knots: &[Pos2], radius: f32) -> Vec<Pos2> {
    let mut result = Vec::with_capacity(knots.len());
    result.push(knots[0]);
    for triple in knots.windows(3) {
        let (a, b, c) = (triple[0], triple[1], triple[2]);
        let ab = b - a;
        let bc = c - b;
        let (len_in, len_out) = (ab.length(), bc.length());
        if radius <= 0.0 || !radius.is_finite() || len_in == 0.0 || len_out == 0.0 {
            push_distinct(&mut result, b);
            continue;
        }
        let (u, v) = (ab / len_in, bc / len_out);
        let dot = u.dot(v).clamp(-1.0, 1.0);
        if dot.abs() > 0.99999 {
            push_distinct(&mut result, b);
            continue;
        }
        // Circular fillet: tangent distance = r*tan(turn_angle/2).
        // Clamp to half of each segment so adjacent fillets never overlap.
        let half_tan = ((1.0 - dot) / (1.0 + dot)).sqrt();
        let trim = (radius * half_tan).min(len_in * 0.5).min(len_out * 0.5);
        let r = trim / half_tan;
        let start = b - u * trim;
        let end = b + v * trim;
        let side = (u.x * v.y - u.y * v.x).signum();
        let center = start + egui::vec2(-u.y, u.x) * (side * r);
        let radial = start - center;
        let angle = dot.acos();
        // Chord error <= 0.35 graph points (cap for pathological input).
        let step = (2.0 * (1.0 - 0.35 / r.max(0.35)).acos()).max(0.01);
        let n = ((angle / step).ceil() as usize).clamp(2, 64);
        push_distinct(&mut result, start);
        for i in 1..n {
            let (s, c) = (side * angle * i as f32 / n as f32).sin_cos();
            push_distinct(
                &mut result,
                center + egui::vec2(radial.x * c - radial.y * s, radial.x * s + radial.y * c),
            );
        }
        push_distinct(&mut result, end);
    }
    push_distinct(&mut result, *knots.last().unwrap());
    result
}
