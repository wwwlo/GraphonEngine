//! Verify weighted outputs of every injection point, not just snapshot values.
use super::*;

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn local_profile_graph_layers_on_all_stages_gpu() {
    let g = Gpu::new();
    validate_device(&g, || {
        for (index, stage) in STAGES.into_iter().enumerate() {
            let mut actual = Run::new(&g, SIZE);
            let mut reference = Run::new(&g, SIZE);
            let mut s = snapshot();
            let seed = color(4200 + index as u64 * 10, stage, [1., 0., 0.]);
            let overlay = color(4201 + index as u64 * 10, stage, [0., 0., 1.]);
            let oracle = named(4202 + index as u64 * 10, stage, [0.; 3]);
            for (step, weight) in [0.0, 0.25, 0.5, 0.75, 1.0, 0.5, 0.0]
                .into_iter()
                .enumerate()
            {
                // The authored reference mutates a BeforeTaa parameter (a cut); match
                // temporal states explicitly rather than comparing different histories.
                s.reset_history = true;
                s.post_graphs = vec![seed.clone(), overlay.clone()];
                s.local_post.graph_weights = vec![1., weight];
                actual.frame(&g, &s, step % 2 == 0);
                s.post_graphs = vec![camera_post_stack_acceptance::override_color(
                    oracle.clone(),
                    [1. - weight, 0., weight],
                )];
                s.local_post.graph_weights.clear();
                reference.frame(&g, &s, step % 2 != 0);
                let a = actual.rt(&g, "intermediate");
                let b = reference.rt(&g, "intermediate");
                let max_err = a
                    .data
                    .iter()
                    .zip(&b.data)
                    .map(|(x, y)| x.abs_diff(*y))
                    .max()
                    .unwrap();
                assert!(
                    max_err <= 2,
                    "stage {stage:?} weight={weight} max display code delta {max_err}"
                );
                if stage != BeforeTaa {
                    assert_eq!(history(&actual, &reference, &g), [0, 0]);
                }
            }
        }
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn local_profile_four_luts_and_residual_identity_gpu() {
    use crate::lut3d::CubeLut;
    let g = Gpu::new();
    let mut actual = Run::new(&g, SIZE);
    let mut base = Run::new(&g, SIZE);
    let mut s = snapshot();
    let tables = ["1 0 0", "0 1 0", "0 0 1", "1 1 1"].map(|v| {
        std::sync::Arc::new(
            CubeLut::parse(&format!("LUT_3D_SIZE 2\n{}", format!("{v}\n").repeat(8))).unwrap(),
        )
    });
    validate_device(&g, || {
        for (i, w) in [
            [0.125, 0.25, 0.25, 0.375],
            [0.25, 0.0, 0.25, 0.0],
            [0.; 4],
            [0.5, 0.5, 0., 0.],
        ]
        .into_iter()
        .enumerate()
        {
            s.local_post.lut = None;
            s.post.lut3d.enabled = false;
            base.frame(&g, &s, i % 2 == 0);
            s.post.lut3d.enabled = true;
            s.post.lut3d.intensity = 1.;
            s.local_post.lut = Some(tables.iter().cloned().zip(w).collect());
            actual.frame(&g, &s, i % 2 != 0);
            let residual = 1. - w.iter().sum::<f32>();
            let a = actual.rt(&g, "intermediate");
            let b = base.rt(&g, "intermediate");
            for (got, src) in a.data.chunks_exact(4).zip(b.data.chunks_exact(4)) {
                for c in 0..3 {
                    let want = (f32::from(src[c]) * residual + 255. * (w[c] + w[3])).round() as u8;
                    assert!(
                        got[c].abs_diff(want) <= 1,
                        "frame {i} channel {c} got {} want {want}",
                        got[c]
                    );
                }
                assert_eq!(got[3], src[3]);
            }
            assert_eq!(history(&actual, &base, &g), [0, 0]);
        }
    });
}
