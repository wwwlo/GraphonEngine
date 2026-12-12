//! Disposable alpha-tested material: the regression does not depend on imported art.
use graphon_app::{
    asset_ids::{ensure_uid, new_uid, AssetRegistry, MetaKind},
    graphon_material::GraphonMaterial,
    scene::GesRef,
};
use std::{fs, path::PathBuf};

pub(super) struct BillboardFixture {
    pub directory: PathBuf,
    pub material_uid: u64,
}

impl BillboardFixture {
    pub fn new(assets: &mut AssetRegistry) -> Self {
        // Material texture keys are relative to assets/, including during save restore.
        let directory = PathBuf::from("assets").join(format!(".billboard_smoke_{}", new_uid()));
        fs::create_dir(&directory).expect("create billboard fixture directory");
        let mut fixture = Self {
            directory,
            material_uid: 0,
        };
        let directory = &fixture.directory;
        let texture_path = directory.join("alpha.png");
        let texture = image::RgbaImage::from_fn(8, 8, |x, y| {
            let alpha = if (2..6).contains(&x) && (2..6).contains(&y) {
                255
            } else {
                0
            };
            image::Rgba([255, 255, 255, alpha])
        });
        texture
            .save(&texture_path)
            .expect("write billboard alpha texture");
        let material = GraphonMaterial {
            name: "Simulation billboard regression".into(),
            texture: Some(GesRef {
                uid: 0,
                path: texture_path
                    .strip_prefix("assets")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            }),
            alpha_cutoff: 0.5,
            ..Default::default()
        };
        let material_path = directory.join("billboard.gmat");
        fs::write(
            &material_path,
            material
                .to_gmat_string()
                .expect("encode billboard material"),
        )
        .expect("write billboard material");
        let material_uid = ensure_uid(&material_path, MetaKind::Material).expect("billboard UID");
        fixture.material_uid = material_uid;
        #[derive(serde::Serialize)]
        struct Entry {
            rel: String,
            uid: u64,
        }
        #[derive(serde::Serialize)]
        struct Uids {
            entries: Vec<Entry>,
        }
        let yaml = serde_yaml_ng::to_string(&Uids {
            entries: vec![Entry {
                rel: material_path
                    .strip_prefix("assets")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                uid: material_uid,
            }],
        })
        .expect("encode fixture UID map");
        let report = assets
            .merge_uids(&yaml, "billboard smoke")
            .expect("register billboard fixture");
        assert_eq!(report.uid_conflicts, 0);
        assert_eq!(report.added, 1);
        fixture
    }
}

impl Drop for BillboardFixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.directory) {
            eprintln!("billboard fixture cleanup: {error}");
        }
    }
}
