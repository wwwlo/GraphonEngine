use graphon_app::{
    asset_ids::AssetRegistry,
    deformable_assets::{DeformablePlayState, DeformablePreset},
};
use std::collections::BTreeMap;

#[test]
fn preset_assets_load_and_have_correct_topology() {
    std::env::set_current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("repository asset root");
    let registry = AssetRegistry::empty();
    for (i, preset) in DeformablePreset::ALL.into_iter().enumerate() {
        let Some(components) = preset.components() else {
            assert_eq!(preset, DeformablePreset::Attachment);
            continue;
        };
        let id = (i + 1) as u64;
        let runtime = DeformablePlayState::instantiate(
            &BTreeMap::from([(id, components.clone())]),
            &registry,
        )
        .unwrap();
        assert_eq!(
            runtime.instances.len(),
            usize::from(components.has_simulator())
        );
        if preset == DeformablePreset::SdfCollider {
            assert_eq!(runtime.entities[&id].sdf_colliders[0].resolution, 32);
        }
        if preset == DeformablePreset::WindVolume {
            assert_eq!(
                runtime.entities[&id].components.wind_volumes[0].velocity,
                [2., 0., 0.]
            );
        }
    }
}
