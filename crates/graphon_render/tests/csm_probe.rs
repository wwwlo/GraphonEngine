// временный тест: печать проекций сценовой геометрии в каскады
#[test]
#[ignore = "диагностический зонд"]
fn probe_cascade_projections() {
    let view = glam::camera::rh::view::look_at_mat4(
        glam::vec3(1.15f32.cos() * 9.5, 4.4, 1.15f32.sin() * 9.5),
        glam::vec3(0.0, 0.9, 0.0),
        glam::vec3(0.0, 1.0, 0.0),
    );
    let proj =
        glam::camera::rh::proj::directx::perspective(50f32.to_radians(), 1280.0 / 720.0, 0.1, 80.0);
    let vp = proj * view;
    let inv_view = view.inverse();
    let camera = graphon_render::snapshot::CameraSnapshot {
        position: inv_view.w_axis.truncate(),
        view,
        inv_view,
        proj,
        view_proj: vp,
        inv_view_proj: vp.inverse(),
        near: 0.1,
        far: 80.0,
    };
    let cascades = graphon_render::csm::fit_cascades(
        &camera,
        glam::vec3(0.500, 0.487, 0.716).normalize(),
        &graphon_render::snapshot::ShadowSettings::default().split_distances_for(80.0),
        64.0,
        graphon_render::snapshot::DEFAULT_SHADOW_CASCADE_SIZE,
    );
    let points = [
        ("origin", glam::vec3(0.0, 0.0, 0.0)),
        ("cube_top", glam::vec3(0.0, 1.6, 0.0)),
        ("ground_far", glam::vec3(8.0, 0.0, 8.0)),
        ("wall", glam::vec3(-7.0, 2.5, -6.5)),
    ];
    for (i, c) in cascades.iter().enumerate() {
        println!(
            "cascade {i}: split_far {:.2} radius {:.2}",
            c.split_far, c.radius
        );
        for (name, p) in points {
            let q = c.view_proj * glam::vec4(p.x, p.y, p.z, 1.0);
            println!("  {name}: ndc=({:+.2},{:+.2},{:+.2})", q.x, q.y, q.z);
        }
    }
}
