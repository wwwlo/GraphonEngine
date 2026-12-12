//! Camera-facing quad representation for distant static simulation objects.
//! The existing procedural plane is XZ with normal +Y and UV v increasing
//! along +Z. This basis maps +Z down the billboard and +Y toward the eye.
use glam::{Mat4, Vec3, Vec4};

/// A finite, nonsingular model for a unit XZ plane, centered in world space.
/// Sizes are full world-space extents. A coincident eye has no valid facing;
/// callers keep the original mesh rather than invent a direction.
pub fn billboard_model(center: Vec3, size: [f32; 2], eye: Vec3, up: Vec3) -> Option<Mat4> {
    if !center.is_finite()
        || !eye.is_finite()
        || !up.is_finite()
        || size.iter().any(|v| !v.is_finite() || *v <= 0.0)
    {
        return None;
    }
    let normal = (eye - center).try_normalize()?;
    // Camera straight above/below the object: deterministic alternate up.
    let right = up.cross(normal).try_normalize().or_else(|| {
        let axis = if normal.x.abs() < 0.9 {
            Vec3::X
        } else {
            Vec3::Z
        };
        axis.cross(normal).try_normalize()
    })?;
    let down = right.cross(normal).try_normalize()?;
    let model = Mat4::from_cols(
        (right * size[0]).extend(0.0),
        normal.extend(0.0),
        (down * size[1]).extend(0.0),
        Vec4::new(center.x, center.y, center.z, 1.0),
    );
    let det = model.determinant();
    (model.is_finite() && det.is_finite() && det > 0.0 && model.inverse().is_finite())
        .then_some(model)
}

/// Project all eight source AABB corners onto the billboard axes. The
/// resulting quad encloses the orthographic projection of the source box
/// even under nonuniform scale, rotation, mirroring or affine shear.
/// Perspective impostor fitting / baked depth is intentionally separate.
pub fn billboard_for_bounds(
    model: Mat4,
    min: Vec3,
    max: Vec3,
    eye: Vec3,
    up: Vec3,
) -> Option<Mat4> {
    if !model.is_finite()
        || !min.is_finite()
        || !max.is_finite()
        || !min.cmple(max).all()
        || model.x_axis.w != 0.0
        || model.y_axis.w != 0.0
        || model.z_axis.w != 0.0
        || model.w_axis.w != 1.0
    {
        return None;
    }
    let center = model.transform_point3(min * 0.5 + max * 0.5);
    let half = max * 0.5 - min * 0.5;
    let basis = billboard_model(center, [1.0, 1.0], eye, up)?;
    let extent = |axis: Vec3| {
        axis.dot(model.x_axis.truncate()).abs() * half.x
            + axis.dot(model.y_axis.truncate()).abs() * half.y
            + axis.dot(model.z_axis.truncate()).abs() * half.z
    };
    billboard_model(
        center,
        [
            2.0 * extent(basis.x_axis.truncate()),
            2.0 * extent(basis.z_axis.truncate()),
        ],
        eye,
        up,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn faces_eye_preserves_uv_orientation_and_size() {
        let c = Vec3::new(1.0, 2.0, 3.0);
        let m = billboard_model(c, [4.0, 2.0], c + Vec3::Z * 10.0, Vec3::Y).unwrap();
        assert_eq!(m.transform_point3(Vec3::ZERO), c);
        assert!(m.x_axis.truncate().abs_diff_eq(Vec3::X * 4.0, 1e-6));
        assert!(m.y_axis.truncate().abs_diff_eq(Vec3::Z, 1e-6));
        assert!(m.z_axis.truncate().abs_diff_eq(-Vec3::Y * 2.0, 1e-6));
        assert!(m.determinant() > 0.0);
    }
    #[test]
    fn projected_bounds_cover_affine_source_corners() {
        let model = Mat4::from_cols(
            Vec4::new(-2., 0.5, 0., 0.),
            Vec4::new(1., 3., 0.4, 0.),
            Vec4::new(0.1, 0., 0.5, 0.),
            Vec4::new(9., 7., -3., 1.),
        );
        let min = Vec3::new(-1., -2., -3.);
        let max = Vec3::new(2., 4., 1.);
        for eye in [Vec3::new(20., 15., 30.), Vec3::new(-20., 10., 4.)] {
            let b = billboard_for_bounds(model, min, max, eye, Vec3::Y).unwrap();
            let inverse = b.inverse();
            for x in [min.x, max.x] {
                for y in [min.y, max.y] {
                    for z in [min.z, max.z] {
                        let p =
                            inverse.transform_point3(model.transform_point3(Vec3::new(x, y, z)));
                        assert!(p.x.abs() <= 0.50001 && p.z.abs() <= 0.50001, "{p:?}");
                    }
                }
            }
        }
    }
    #[test]
    fn invalid_inputs_fail_and_vertical_view_is_stable() {
        let b = billboard_model(Vec3::ZERO, [1., 1.], Vec3::Y, Vec3::Y).unwrap();
        assert!(b.is_finite() && b.determinant() > 0.);
        assert!(billboard_model(Vec3::ZERO, [1., 1.], Vec3::ZERO, Vec3::Y).is_none());
        assert!(billboard_model(Vec3::ZERO, [0., 1.], Vec3::Z, Vec3::Y).is_none());
        assert!(billboard_model(Vec3::ZERO, [f32::NAN, 1.], Vec3::Z, Vec3::Y).is_none());
        assert!(
            billboard_for_bounds(Mat4::IDENTITY, Vec3::ONE, Vec3::ZERO, Vec3::Z, Vec3::Y).is_none()
        );
    }
}
