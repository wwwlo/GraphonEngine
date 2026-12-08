//! Inspector authoring for scene-level spline components.

use super::*;

pub(crate) fn spline_component_ui(
    ui: &mut egui::Ui,
    spline: &mut crate::scene::SceneSpline,
    world_transform: glam::Mat4,
) -> bool {
    use crate::scene::{SplineInterpolation, SplinePoint};

    let mut dirty = false;

    ui.horizontal(|ui| {
        ui.label("Интерполяция");
        let text = match spline.interpolation {
            SplineInterpolation::Linear => "Linear",
            SplineInterpolation::CatmullRom => "Catmull-Rom",
            SplineInterpolation::Bezier => "Bezier",
        };
        egui::ComboBox::from_id_salt("spline_interpolation")
            .selected_text(text)
            .show_ui(ui, |ui| {
                dirty |= ui
                    .selectable_value(
                        &mut spline.interpolation,
                        SplineInterpolation::Linear,
                        "Linear",
                    )
                    .changed();
                dirty |= ui
                    .selectable_value(
                        &mut spline.interpolation,
                        SplineInterpolation::CatmullRom,
                        "Catmull-Rom",
                    )
                    .changed();
                dirty |= ui
                    .selectable_value(
                        &mut spline.interpolation,
                        SplineInterpolation::Bezier,
                        "Bezier",
                    )
                    .changed();
            });
    });

    dirty |= ui.checkbox(&mut spline.closed, "Замкнутый контур").changed();
    ui.horizontal(|ui| {
        ui.label("Точность длины");
        let mut samples = spline.samples_per_segment as u32;
        if ui
            .add(egui::DragValue::new(&mut samples).range(4..=256).speed(1))
            .on_hover_text("Сэмплов на сегмент для arc-length и nearest-point")
            .changed()
        {
            spline.samples_per_segment = samples as u16;
            dirty = true;
        }
    });

    let length = crate::spline::world_length(spline, world_transform);
    ui.label(
        egui::RichText::new(format!(
            "Точек: {}   Сегментов: {}   Длина: {:.3} м",
            spline.points.len(),
            crate::spline::segment_count(spline),
            length
        ))
        .small()
        .weak(),
    );

    ui.horizontal_wrapped(|ui| {
        if ui.button("＋ Точка").clicked() {
            if spline.closed && spline.points.len() >= 2 {
                insert_point_after(spline, spline.points.len() - 1);
            } else {
                let position = match spline.points.as_slice() {
                    [] => [0.0, 0.0, 0.0],
                    [last] => {
                        let p =
                            glam::Vec3::from_array(last.position) + glam::Vec3::X * 3.0;
                        p.to_array()
                    }
                    points => {
                        let last =
                            glam::Vec3::from_array(points[points.len() - 1].position);
                        let prev =
                            glam::Vec3::from_array(points[points.len() - 2].position);
                        let direction = (last - prev).normalize_or_zero();
                        let direction = if direction.length_squared() > 0.5 {
                            direction
                        } else {
                            glam::Vec3::X
                        };
                        (last + direction * 3.0).to_array()
                    }
                };
                spline.points.push(SplinePoint {
                    position,
                    ..Default::default()
                });
            }
            dirty = true;
        }

        if ui
            .add_enabled(spline.points.len() >= 2, egui::Button::new("Развернуть"))
            .on_hover_text("Развернуть направление пути и поменять местами Bezier handles")
            .clicked()
        {
            spline.points.reverse();
            for point in &mut spline.points {
                std::mem::swap(&mut point.in_handle, &mut point.out_handle);
            }
            dirty = true;
        }

        if ui
            .add_enabled(
                spline.points.len() >= 2
                    && matches!(spline.interpolation, SplineInterpolation::Bezier),
                egui::Button::new("Auto handles"),
            )
            .on_hover_text("Сгенерировать гладкие Bezier handles по соседним точкам")
            .clicked()
        {
            auto_bezier_handles(spline);
            dirty = true;
        }
    });

    ui.separator();
    let mut remove = None;
    let mut insert_after = None;
    let bezier = matches!(spline.interpolation, SplineInterpolation::Bezier);

    for i in 0..spline.points.len() {
        let header = format!("Точка {}", i + 1);
        egui::CollapsingHeader::new(header)
            .id_salt(("spline_point", i))
            .default_open(i < 4)
            .show(ui, |ui| {
                let point = &mut spline.points[i];
                dirty |= edit_vec3(ui, "Позиция", &mut point.position, 0.05);

                if bezier {
                    dirty |= edit_vec3(ui, "Handle in", &mut point.in_handle, 0.05);
                    dirty |= edit_vec3(ui, "Handle out", &mut point.out_handle, 0.05);
                }

                ui.horizontal(|ui| {
                    ui.label("Roll°");
                    let mut degrees = point.roll.to_degrees();
                    if ui
                        .add(
                            egui::DragValue::new(&mut degrees)
                                .speed(1.0)
                                .range(-3600.0..=3600.0),
                        )
                        .changed()
                    {
                        point.roll = degrees.to_radians();
                        dirty = true;
                    }

                    ui.label("Scale");
                    if ui
                        .add(
                            egui::DragValue::new(&mut point.scale)
                                .speed(0.02)
                                .range(0.0..=1000.0),
                        )
                        .changed()
                    {
                        dirty = true;
                    }
                });

                ui.horizontal(|ui| {
                    if ui.small_button("＋ после").clicked() {
                        insert_after = Some(i);
                    }
                    if ui
                        .add_enabled(spline.points.len() > 1, egui::Button::new("Удалить"))
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
            });
    }

    if let Some(i) = insert_after {
        insert_point_after(spline, i);
        dirty = true;
    }
    if let Some(i) = remove {
        spline.points.remove(i);
        dirty = true;
    }

    dirty
}

fn edit_vec3(ui: &mut egui::Ui, label: &str, value: &mut [f32; 3], speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (axis, component) in ["X", "Y", "Z"].into_iter().zip(value.iter_mut()) {
            ui.label(axis);
            changed |= ui
                .add(egui::DragValue::new(component).speed(speed))
                .changed();
        }
    });
    changed
}

fn midpoint_angle(a: f32, b: f32) -> f32 {
    let mut delta = (b - a) % std::f32::consts::TAU;
    if delta > std::f32::consts::PI {
        delta -= std::f32::consts::TAU;
    } else if delta < -std::f32::consts::PI {
        delta += std::f32::consts::TAU;
    }
    a + delta * 0.5
}

fn insert_point_after(spline: &mut crate::scene::SceneSpline, index: usize) {
    use crate::scene::{SplineInterpolation, SplinePoint};

    let n = spline.points.len();
    if index >= n {
        return;
    }
    if n < 2 || (!spline.closed && index + 1 >= n) {
        let a = glam::Vec3::from_array(spline.points[index].position);
        let direction = index
            .checked_sub(1)
            .and_then(|previous| spline.points.get(previous))
            .map(|previous| a - glam::Vec3::from_array(previous.position))
            .filter(|direction| direction.length_squared() > 1e-8)
            .unwrap_or(glam::Vec3::X * 3.0)
            .normalize_or_zero();
        spline.points.insert(
            index + 1,
            SplinePoint {
                position: (a + direction * 3.0).to_array(),
                roll: spline.points[index].roll,
                scale: spline.points[index].scale,
                ..Default::default()
            },
        );
        return;
    }

    let next = if index + 1 < n { index + 1 } else { 0 };
    let a = spline.points[index];
    let b = spline.points[next];
    let roll = midpoint_angle(a.roll, b.roll);
    let scale = (a.scale + b.scale) * 0.5;

    if matches!(spline.interpolation, SplineInterpolation::Bezier) {
        // De Casteljau split at t=0.5. Updating the two outer handles plus
        // the new point preserves the exact cubic curve.
        let p0 = glam::Vec3::from_array(a.position);
        let p1 = p0 + glam::Vec3::from_array(a.out_handle);
        let p3 = glam::Vec3::from_array(b.position);
        let p2 = p3 + glam::Vec3::from_array(b.in_handle);
        let q0 = p0.lerp(p1, 0.5);
        let q1 = p1.lerp(p2, 0.5);
        let q2 = p2.lerp(p3, 0.5);
        let r0 = q0.lerp(q1, 0.5);
        let r1 = q1.lerp(q2, 0.5);
        let p = r0.lerp(r1, 0.5);

        spline.points[index].out_handle = (q0 - p0).to_array();
        spline.points[next].in_handle = (q2 - p3).to_array();
        spline.points.insert(
            index + 1,
            SplinePoint {
                position: p.to_array(),
                in_handle: (r0 - p).to_array(),
                out_handle: (r1 - p).to_array(),
                roll,
                scale,
            },
        );
        return;
    }

    // Linear/Catmull-Rom: place the new point on the pre-insertion curve.
    // Catmull-Rom changes its neighborhood after insertion, but does not jump
    // the point itself away from the authored path.
    let segments = crate::spline::segment_count(spline).max(1);
    let u = (index as f32 + 0.5) / segments as f32;
    let position = crate::spline::world_position_normalized(
        spline,
        glam::Mat4::IDENTITY,
        u,
    )
    .unwrap_or_else(|| {
        glam::Vec3::from_array(a.position).lerp(glam::Vec3::from_array(b.position), 0.5)
    });
    spline.points.insert(
        index + 1,
        SplinePoint {
            position: position.to_array(),
            roll,
            scale,
            ..Default::default()
        },
    );
}

fn auto_bezier_handles(spline: &mut crate::scene::SceneSpline) {
    if spline.points.len() < 2 {
        return;
    }
    let source = spline.points.clone();
    let n = source.len();
    for i in 0..n {
        let current = glam::Vec3::from_array(source[i].position);
        let tangent = if spline.closed {
            let prev = glam::Vec3::from_array(source[(i + n - 1) % n].position);
            let next = glam::Vec3::from_array(source[(i + 1) % n].position);
            (next - prev) / 6.0
        } else if i == 0 {
            (glam::Vec3::from_array(source[1].position) - current) / 3.0
        } else if i + 1 == n {
            (current - glam::Vec3::from_array(source[n - 2].position)) / 3.0
        } else {
            let prev = glam::Vec3::from_array(source[i - 1].position);
            let next = glam::Vec3::from_array(source[i + 1].position);
            (next - prev) / 6.0
        };
        spline.points[i].in_handle = (-tangent).to_array();
        spline.points[i].out_handle = tangent.to_array();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_insert_preserves_curve_shape() {
        let mut a = crate::scene::SplinePoint {
            position: [0.0, 0.0, 0.0],
            out_handle: [1.0, 2.0, 0.0],
            ..Default::default()
        };
        a.roll = 0.2;
        let b = crate::scene::SplinePoint {
            position: [4.0, 0.0, 0.0],
            in_handle: [-1.0, 2.0, 0.0],
            roll: 0.8,
            scale: 2.0,
            ..Default::default()
        };
        let mut spline = crate::scene::SceneSpline {
            interpolation: crate::scene::SplineInterpolation::Bezier,
            points: vec![a, b],
            ..Default::default()
        };
        let before: Vec<glam::Vec3> = (0..=20)
            .map(|i| {
                crate::spline::world_position_normalized(
                    &spline,
                    glam::Mat4::IDENTITY,
                    i as f32 / 20.0,
                )
                .unwrap()
            })
            .collect();

        insert_point_after(&mut spline, 0);
        assert_eq!(spline.points.len(), 3);
        for (i, expected) in before.into_iter().enumerate() {
            let actual = crate::spline::world_position_normalized(
                &spline,
                glam::Mat4::IDENTITY,
                i as f32 / 20.0,
            )
            .unwrap();
            assert!(
                actual.abs_diff_eq(expected, 1e-4),
                "u={}: {actual:?} != {expected:?}",
                i as f32 / 20.0
            );
        }
    }

    #[test]
    fn closed_insert_after_last_splits_last_to_first() {
        let mut spline = crate::scene::SceneSpline {
            interpolation: crate::scene::SplineInterpolation::Linear,
            closed: true,
            points: vec![
                crate::scene::SplinePoint {
                    position: [0.0, 0.0, 0.0],
                    ..Default::default()
                },
                crate::scene::SplinePoint {
                    position: [4.0, 0.0, 0.0],
                    ..Default::default()
                },
                crate::scene::SplinePoint {
                    position: [4.0, 0.0, 4.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        insert_point_after(&mut spline, 2);
        assert_eq!(spline.points.len(), 4);
        assert_eq!(spline.points[3].position, [2.0, 0.0, 2.0]);
    }

    #[test]
    fn auto_handles_are_symmetric_on_straight_path() {
        let mut spline = crate::scene::SceneSpline {
            interpolation: crate::scene::SplineInterpolation::Bezier,
            points: vec![
                crate::scene::SplinePoint {
                    position: [0.0, 0.0, 0.0],
                    ..Default::default()
                },
                crate::scene::SplinePoint {
                    position: [3.0, 0.0, 0.0],
                    ..Default::default()
                },
                crate::scene::SplinePoint {
                    position: [6.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        auto_bezier_handles(&mut spline);
        assert!(spline.points[1].in_handle[0] < 0.0);
        assert!(spline.points[1].out_handle[0] > 0.0);
        assert_eq!(
            spline.points[1].in_handle[0].abs(),
            spline.points[1].out_handle[0].abs()
        );
    }
}
