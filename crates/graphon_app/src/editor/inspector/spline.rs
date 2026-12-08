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
            let position = match spline.points.as_slice() {
                [] => [0.0, 0.0, 0.0],
                [last] => {
                    let p = glam::Vec3::from_array(last.position) + glam::Vec3::X * 3.0;
                    p.to_array()
                }
                points => {
                    let last = glam::Vec3::from_array(points[points.len() - 1].position);
                    let prev = glam::Vec3::from_array(points[points.len() - 2].position);
                    (last + (last - prev).normalize_or_zero() * 3.0).to_array()
                }
            };
            spline.points.push(SplinePoint {
                position,
                ..Default::default()
            });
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
        let a = glam::Vec3::from_array(spline.points[i].position);
        let b = spline
            .points
            .get(i + 1)
            .map(|p| glam::Vec3::from_array(p.position))
            .unwrap_or(a + glam::Vec3::X * 3.0);
        spline.points.insert(
            i + 1,
            SplinePoint {
                position: a.lerp(b, 0.5).to_array(),
                ..Default::default()
            },
        );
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
