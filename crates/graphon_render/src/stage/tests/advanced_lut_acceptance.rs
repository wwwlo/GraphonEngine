//! Offscreen fixture for same-size LUT edits without resetting history or resizing the target.
use super::*;
use crate::lut3d::CubeLut;
use std::sync::Arc;

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn display_cube_same_size_hot_replace_and_explicit_identity_gpu() {
    fn parse(data: &str) -> Arc<CubeLut> {
        Arc::new(CubeLut::parse(data).unwrap())
    }
    let table = |rgb: &str| format!("LUT_3D_SIZE 2\n{}", format!("{rgb}\n").repeat(8));
    let red = parse(&table("1 0 0"));
    let blue = parse(&table("0 0 1"));
    let same_blue = parse(&(table("0 0 1") + "# metadata-only change\n"));
    let identity = parse("LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n");
    let invalid = CubeLut::parse("LUT_3D_SIZE 2\n0 0 0").ok().map(Arc::new);
    assert_eq!(blue.key(), same_blue.key());
    assert!(identity.is_display_identity());
    assert!(invalid.is_none());
    let g = Gpu::new();
    let mut baseline = Run::new(&g, SIZE);
    let mut actual = Run::new(&g, SIZE);
    let mut s = snapshot();
    let validation = g.d.push_error_scope(ErrorFilter::Validation);
    let mut examples = vec![
        (Some(red), 1., Some([255, 0, 0])),
        (Some(blue.clone()), 1., Some([0, 0, 255])),
        (Some(same_blue), 1., Some([0, 0, 255])),
        (Some(identity), 1., None),
        (invalid, 1., None),
        (Some(blue.clone()), 1., Some([0, 0, 255])),
        (Some(blue), 0., None),
    ];
    for (i, (asset, amount, wanted)) in examples.drain(..).enumerate() {
        s.post.lut3d.enabled = false;
        s.lut3d_asset = None;
        baseline.frame(&g, &s, i % 2 == 0);
        s.post.lut3d.enabled = true;
        s.post.lut3d.intensity = amount;
        s.lut3d_asset = asset;
        actual.frame(&g, &s, i % 2 != 0);
        let observed = actual.rt(&g, "intermediate");
        let ref_image = baseline.rt(&g, "intermediate");
        if let Some(rgb) = wanted {
            assert!(
                observed.data.chunks_exact(4).all(|c| c[0..3] == rgb),
                "stale/mismatched color LUT at frame {i}"
            );
            assert!(observed.diff(&ref_image) > 0);
            let key = s.lut3d_asset.as_ref().unwrap().key();
            assert_eq!(
                actual
                    .r
                    .resources
                    .advanced_post
                    .lut
                    .as_ref()
                    .unwrap()
                    .asset_key(),
                key
            );
        } else {
            assert_eq!(observed.diff(&ref_image), 0, "identity/invalid/zero amount");
            assert!(actual.r.resources.advanced_post.lut.is_none());
        }
        let report = actual.r.take_frame_report().unwrap();
        let passes = report
            .stages
            .iter()
            .flat_map(|x| &x.sub_passes)
            .filter(|s| s.as_str() == "3D color LUT")
            .count();
        assert_eq!(passes, usize::from(wanted.is_some()));
        let histories = ["taa a", "taa b"].map(|v| actual.rt(&g, v).diff(&baseline.rt(&g, v)));
        assert_eq!(histories, [0, 0]);
        println!(
            "same-size LUT hot replace frame={i} draws={passes} temporal differences={histories:?} display_pixels={}",
            observed.data.len() / 4
        );
    }
    assert!(pollster::block_on(validation.pop()).is_none());
}
