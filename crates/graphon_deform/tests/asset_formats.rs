//! Stage 21 native asset format and migration tests.
use graphon_deform::{
    asset_formats::{
        AssetLink, BakedSdfFile, DeformableAssetFile, DeformableMaterialFile, ASSET_VERSION,
    },
    material::DeformableMaterial,
    mesh::DeformableMesh,
    topology::DeformableTopology,
};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

fn tmp(ext: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "graphon_deform_asset_stage21_{}_{}.{}",
        std::process::id(),
        nonce,
        ext
    ))
}

#[test]
fn gdf_mesh_roundtrip_and_v0_upgrade() {
    let file = DeformableAssetFile {
        version: ASSET_VERSION,
        mesh: DeformableMesh {
            rest_positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            topology: DeformableTopology::Triangles(vec![[0, 1, 2]]),
        },
        material: Some(AssetLink {
            uid: 15,
            path: "deformables/materials/fabric.gdfm".into(),
        }),
    };
    let path = tmp("gdf");
    file.save(&path).unwrap();
    let loaded = DeformableAssetFile::load(&path).unwrap();
    assert_eq!(loaded.version, ASSET_VERSION);
    assert_eq!(loaded.kind(), "cloth");
    assert_eq!(loaded.material.unwrap().uid, 15);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["version"] = 0.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        DeformableAssetFile::load(&path).unwrap().version,
        ASSET_VERSION
    );
    json["version"] = 999.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(DeformableAssetFile::load(&path).is_err());
    fs::remove_file(path).unwrap();
}

#[test]
fn shared_physical_material_and_references_validate() {
    let path = tmp("gdfm");
    let file = DeformableMaterialFile {
        version: 1,
        material: DeformableMaterial {
            friction: 0.8,
            ..Default::default()
        },
    };
    file.save(&path).unwrap();
    let read = DeformableMaterialFile::load(&path).unwrap();
    assert!((read.material.friction - 0.8).abs() < 1e-6);
    assert!(AssetLink {
        uid: 1,
        path: "../secret.gdf".into()
    }
    .validate("gdf")
    .is_err());
    assert!(AssetLink {
        uid: 1,
        path: "deformables/body.gdf".into()
    }
    .validate("gdf")
    .is_ok());
    fs::remove_file(path).unwrap();
}

#[test]
fn gsdf_binary_roundtrip_and_legacy_json_migration() {
    let data = BakedSdfFile {
        version: ASSET_VERSION,
        resolution: 32,
        min: [-1.; 3],
        max: [1.; 3],
        signed: true,
        texels: vec![0x3c00u16; 32 * 32 * 32 * 4],
    };
    let path = tmp("gsdf");
    data.save(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"GSDF"));
    assert_eq!(bytes.len(), 40 + 32 * 32 * 32 * 8);
    let loaded = BakedSdfFile::load(&path).unwrap();
    assert_eq!(loaded.texels, data.texels);
    assert_eq!(loaded.min, [-1.; 3]);
    assert!(loaded.signed);
    // GSDB remains the editor's sparse on-disk encoding, distinct from
    // the GPU baker GSDF0001 interchange. A near-band brick stays exact.
    let mut mixed = data.clone();
    mixed.texels[3] = 0x1000;
    mixed.save_sparse(&path, 0.5).unwrap();
    assert_eq!(&fs::read(&path).unwrap()[..4], b"GSDB");
    let expanded = BakedSdfFile::load(&path).unwrap();
    assert_eq!(&expanded.texels[..4], &mixed.texels[..4]);
    assert_eq!(
        expanded.texels[(31 * 32 * 32) * 4 + 3],
        half::f16::from_f32(0.5).to_bits()
    );
    let legacy = serde_json::to_vec(&data).unwrap();
    fs::write(&path, legacy).unwrap();
    assert_eq!(BakedSdfFile::load(&path).unwrap().resolution, 32);
    fs::write(&path, b"GSDF").unwrap();
    assert!(BakedSdfFile::load(&path).is_err());
    fs::remove_file(path).unwrap();
}
