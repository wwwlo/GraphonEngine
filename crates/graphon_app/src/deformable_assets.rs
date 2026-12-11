//! Stage 21: scene authoring, shared asset resolution, and Play lifecycle.
//! Data and runtime are separate: only SceneDeformableComponents is serialized.
use crate::{asset_ids::AssetRegistry, scene::GesRef};
use glam::Mat4;
use graphon_deform::{
    asset::DeformableAsset,
    asset_formats::{AssetLink, BakedSdfFile, DeformableAssetFile, DeformableMaterialFile},
    cloth::ClothComponent,
    damage::TearingComponent,
    material::DeformableMaterial,
    render_mesh::SimulationCageComponent,
    rods::{HairSimulationComponent, RodComponent},
    soft_body::SoftBodyComponent,
    world::{DeformableHandle, DeformableWorld},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DeformableAttachment {
    pub vertex: u32,
    pub target_entity: u64,
    #[serde(default)]
    pub local_offset: [f32; 3],
    #[serde(default = "one")]
    pub stiffness: f32,
}
fn one() -> f32 {
    1.0
}

/// Shared preset IDs used by the ribbon and viewport Create menus.
/// Rope is a flexible RodComponent preset, not a second solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeformablePreset {
    Cloth,
    SoftBody,
    ElasticRod,
    Hair,
    Rope,
    Attachment,
    SdfCollider,
    WindVolume,
}
impl DeformablePreset {
    pub const ALL: [Self; 8] = [
        Self::Cloth,
        Self::SoftBody,
        Self::ElasticRod,
        Self::Hair,
        Self::Rope,
        Self::Attachment,
        Self::SdfCollider,
        Self::WindVolume,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Cloth => "Cloth",
            Self::SoftBody => "Soft Body",
            Self::ElasticRod => "Elastic Rod",
            Self::Hair => "Hair",
            Self::Rope => "Rope",
            Self::Attachment => "Deformable Attachment",
            Self::SdfCollider => "SDF Collider",
            Self::WindVolume => "Wind Volume",
        }
    }
    pub fn stem(self) -> Option<&'static str> {
        match self {
            Self::Cloth => Some("cloth"),
            Self::SoftBody => Some("soft_body"),
            Self::ElasticRod => Some("elastic_rod"),
            Self::Hair => Some("hair"),
            Self::Rope => Some("rope"),
            _ => None,
        }
    }
    pub fn visual_ref(self) -> Option<String> {
        self.stem()
            .map(|name| format!("file:assets/deformables/presets/{name}.gltf#{name}"))
    }
    pub fn components(self) -> Option<SceneDeformableComponents> {
        let mut c = SceneDeformableComponents::default();
        c.asset = self.stem().map(|name| GesRef {
            uid: 0,
            path: format!("deformables/presets/{name}.gdf"),
        });
        match self {
            Self::Cloth => c.cloth = Some(ClothComponent::default()),
            Self::SoftBody => c.soft_body = Some(SoftBodyComponent::default()),
            Self::ElasticRod => c.rod = Some(RodComponent::default()),
            Self::Hair => c.hair = Some(HairSimulationComponent::default()),
            Self::Rope => {
                c.rod = Some(RodComponent {
                    radius: 0.018,
                    contact_radius: 0.019,
                    bend_stiffness: 0.0005,
                    twist_stiffness: 0.0002,
                    pin_root_orientation: false,
                    ..RodComponent::default()
                })
            }
            Self::SdfCollider => c.colliders.push(DeformableCollider {
                sdf: GesRef {
                    uid: 0,
                    path: "deformables/presets/sphere.gsdf".into(),
                },
                enabled: true,
                friction: 0.4,
            }),
            Self::WindVolume => c.wind_volumes.push(WindVolume {
                half_extents: [2.; 3],
                velocity: [2., 0., 0.],
                turbulence: 0.0,
            }),
            Self::Attachment => return None,
        }
        Some(c)
    }
}

/// Pick an unused source vertex, including reservations from bone pins and
/// hair roots. No infinite search and no out-of-range authored vertex.
pub fn next_attachment_vertex(c: &SceneDeformableComponents, count: usize) -> Option<u32> {
    let used: std::collections::BTreeSet<u32> = c
        .attachments
        .iter()
        .map(|a| a.vertex)
        .chain(
            c.animation
                .iter()
                .flat_map(|b| b.pins.iter().map(|p| p.vertex)),
        )
        .chain(
            c.animation
                .iter()
                .flat_map(|b| b.hair_roots.iter().map(|r| r.vertex)),
        )
        .collect();
    (0..count.min(u32::MAX as usize) as u32).find(|v| !used.contains(v))
}

pub(crate) fn load_source_asset(
    reference: &GesRef,
    registry: &AssetRegistry,
) -> Result<DeformableAssetFile, String> {
    DeformableAssetFile::load(&open_ref(reference, registry, "gdf")?.1)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DeformableCollider {
    pub sdf: GesRef,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default = "one")]
    pub friction: f32,
}
fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WindVolume {
    pub half_extents: [f32; 3],
    pub velocity: [f32; 3],
    #[serde(default)]
    pub turbulence: f32,
}
impl WindVolume {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .half_extents
            .iter()
            .any(|&v| !v.is_finite() || v <= 0.0)
            || self.velocity.iter().any(|v| !v.is_finite())
            || !self.turbulence.is_finite()
            || self.turbulence < 0.0
        {
            return Err("invalid wind volume".into());
        }
        Ok(())
    }
}

/// Optional component set attached to a stable .ges node ID.
/// Multiple simulators on one node are intentionally rejected; attachments,
/// local colliders and wind volumes may coexist with a simulator.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneDeformableComponents {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<GesRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material_asset: Option<GesRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_material: Option<DeformableMaterial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloth: Option<ClothComponent>,
    #[serde(default, skip_serializing_if = "is_default_simulation_cage")]
    pub simulation_cage: SimulationCageComponent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tearing: Option<TearingComponent>,
    /// Static physics pins painted on simulation vertices in the viewport.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin_vertices: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soft_body: Option<SoftBodyComponent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rod: Option<RodComponent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hair: Option<HairSimulationComponent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<DeformableAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation: Option<graphon_deform::animation::AnimationBinding>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub colliders: Vec<DeformableCollider>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wind_volumes: Vec<WindVolume>,
}
impl SceneDeformableComponents {
    pub fn validate(&self) -> Result<(), String> {
        let n = usize::from(self.cloth.is_some())
            + usize::from(self.soft_body.is_some())
            + usize::from(self.rod.is_some())
            + usize::from(self.hair.is_some());
        if n > 1 {
            return Err("only one deformable simulator may be active on a node".into());
        }
        if n == 1 && self.asset.is_none() {
            return Err("deformable simulator requires a .gdf asset".into());
        }
        if let Some(asset) = &self.asset {
            validate_ref(asset, "gdf")?;
        }
        if let Some(asset) = &self.material_asset {
            validate_ref(asset, "gdfm")?;
        }
        if let Some(material) = &self.physical_material {
            material.validate().map_err(str::to_string)?;
        }
        if let Some(v) = self.cloth {
            v.validate().map_err(str::to_string)?;
        }
        self.simulation_cage.validate().map_err(str::to_string)?;
        if self.cloth.is_none() && !is_default_simulation_cage(&self.simulation_cage) {
            return Err("simulation cage authoring requires ClothComponent".into());
        }
        if let Some(v) = self.tearing {
            v.validate().map_err(str::to_string)?;
            if self.cloth.is_none() {
                return Err("tearing/plasticity requires ClothComponent".into());
            }
        }
        if let Some(v) = &self.soft_body {
            v.validate().map_err(str::to_string)?;
        }
        if let Some(v) = self.rod {
            v.validate().map_err(str::to_string)?;
        }
        if let Some(v) = self.hair {
            v.validate().map_err(str::to_string)?;
        }
        let mut vertices = std::collections::BTreeSet::new();
        if !self.pin_vertices.is_empty() && self.cloth.is_none() {
            return Err("painted pins require ClothComponent".into());
        }
        for &vertex in &self.pin_vertices {
            if !vertices.insert(vertex) {
                return Err("duplicate painted physics pin".into());
            }
        }
        for attachment in &self.attachments {
            if attachment.target_entity == 0
                || !vertices.insert(attachment.vertex)
                || attachment.local_offset.iter().any(|v| !v.is_finite())
                || !attachment.stiffness.is_finite()
                || !(0.0..=1.0).contains(&attachment.stiffness)
            {
                return Err("invalid or duplicate deformable attachment".into());
            }
        }
        if let Some(binding) = &self.animation {
            binding.validate()?;
            if !self.has_simulator() {
                return Err("animation binding requires a simulator".into());
            }
            for vertex in binding
                .pins
                .iter()
                .map(|p| p.vertex)
                .chain(binding.hair_roots.iter().map(|r| r.vertex))
            {
                if !vertices.insert(vertex) {
                    return Err("duplicate entity/bone attachment vertex".into());
                }
            }
        }
        for collider in &self.colliders {
            validate_ref(&collider.sdf, "gsdf")?;
            if !collider.friction.is_finite() || collider.friction < 0.0 {
                return Err("invalid deformable collider friction".into());
            }
        }
        for wind in &self.wind_volumes {
            wind.validate()?;
        }
        Ok(())
    }
    pub fn has_simulator(&self) -> bool {
        self.cloth.is_some()
            || self.soft_body.is_some()
            || self.rod.is_some()
            || self.hair.is_some()
    }
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}
fn is_default_simulation_cage(value: &SimulationCageComponent) -> bool {
    *value == SimulationCageComponent::default()
}

fn validate_ref(reference: &GesRef, extension: &str) -> Result<(), String> {
    AssetLink {
        uid: reference.uid,
        path: reference.path.clone(),
    }
    .validate(extension)
}
fn relative_path(
    reference: &GesRef,
    registry: &AssetRegistry,
    extension: &str,
) -> Result<String, String> {
    validate_ref(reference, extension)?;
    let rel = registry.path_of(reference.uid).unwrap_or(&reference.path);
    let rel = rel.strip_prefix("assets/").unwrap_or(rel);
    AssetLink {
        uid: reference.uid,
        path: rel.to_string(),
    }
    .validate(extension)?;
    Ok(rel.to_string())
}
fn physical_path(relative: &str) -> PathBuf {
    if let Some(path) = crate::asset_mounts::resolve_asset(&format!("assets/{relative}")) {
        return path;
    }
    let local = Path::new("assets").join(relative);
    if local.is_file() {
        return local;
    }
    // Cargo unit tests run with CWD = crates/graphon_app, not the workspace
    // root. Resolve checked-in fixtures from the crate's manifest directory,
    // but do not embed a source-checkout fallback in production binaries.
    #[cfg(test)]
    {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let fixture = repo.join("assets").join(relative);
        if fixture.is_file() {
            return fixture;
        }
    }
    local
}
/// Validates the fully resolved path before opening it, including mounted
/// assets. A UID has precedence over a stale path, per the existing registry.
fn open_ref(
    reference: &GesRef,
    registry: &AssetRegistry,
    ext: &str,
) -> Result<(String, PathBuf), String> {
    let relative = relative_path(reference, registry, ext)?;
    Ok((relative.clone(), physical_path(&relative)))
}

#[derive(Clone)]
pub struct ActiveDeformable {
    pub components: SceneDeformableComponents,
    pub asset: Option<Arc<DeformableAsset>>,
    pub sdf_colliders: Vec<Arc<BakedSdfFile>>,
}
#[derive(Default)]
pub struct DeformablePlayState {
    pub entities: BTreeMap<u64, ActiveDeformable>,
    pub handles: BTreeMap<u64, DeformableHandle>,
    pub instances: DeformableWorld,
    pub assets: BTreeMap<String, Arc<DeformableAsset>>,
    pub source_files: BTreeMap<String, Arc<DeformableAssetFile>>,
    pub sdf_cache: BTreeMap<String, Arc<BakedSdfFile>>,
    pub animation_frames: BTreeMap<u64, graphon_deform::animation::AnimationFrame>,
    pub animation_epochs: BTreeMap<u64, u64>,
    pub animation_errors: BTreeMap<u64, String>,
}
impl DeformablePlayState {
    /// Build the complete Play state transactionally: a failed load cannot
    /// leave half-instantiated entities or stale GPU resources from old Play.
    pub fn instantiate(
        authored: &BTreeMap<u64, SceneDeformableComponents>,
        registry: &AssetRegistry,
    ) -> Result<Self, String> {
        Self::instantiate_with_transforms(authored, registry, &BTreeMap::new())
    }

    /// The authoring mesh is local-space; runtime vertex positions must be
    /// initialized in the corresponding scene node's world-space transform.
    pub fn instantiate_with_transforms(
        authored: &BTreeMap<u64, SceneDeformableComponents>,
        registry: &AssetRegistry,
        transforms: &BTreeMap<u64, Mat4>,
    ) -> Result<Self, String> {
        let mut runtime = Self::default();
        for (&entity, components) in authored {
            components
                .validate()
                .map_err(|e| format!("entity {entity}: {e}"))?;
            let asset = if components.has_simulator() {
                let reference = components.asset.as_ref().expect("validated .gdf");
                let (rel, disk) = open_ref(reference, registry, "gdf")?;
                if !runtime.source_files.contains_key(&rel) {
                    runtime
                        .source_files
                        .insert(rel.clone(), Arc::new(DeformableAssetFile::load(&disk)?));
                }
                let source = runtime.source_files.get(&rel).expect("source cached");
                let expected = if components.cloth.is_some() {
                    "cloth"
                } else if components.soft_body.is_some() {
                    "soft_body"
                } else {
                    "rods"
                };
                if source.kind() != expected {
                    return Err(format!(
                        "entity {entity}: expected {expected}, found {}",
                        source.kind()
                    ));
                }
                // Material priority: component inline override, explicit
                // .gdfm binding, inherited .gdf reference, then defaults.
                let material = if let Some(material) = components.physical_material {
                    material
                } else if let Some(reference) = components.material_asset.as_ref() {
                    DeformableMaterialFile::load(&open_ref(reference, registry, "gdfm")?.1)?
                        .material
                } else if let Some(reference) = source.material.as_ref() {
                    let linked = GesRef {
                        uid: reference.uid,
                        path: reference.path.clone(),
                    };
                    DeformableMaterialFile::load(&open_ref(&linked, registry, "gdfm")?.1)?.material
                } else if let Some(cloth) = components.cloth {
                    // Without an explicit/linked .gdfm, ClothComponent is the
                    // authoritative Stage 11 material source. Do not silently
                    // replace its authored values with generic material defaults.
                    DeformableMaterial {
                        density: cloth.density,
                        stretch_stiffness: cloth.stretch_stiffness,
                        bending_stiffness: cloth.bending_stiffness,
                        thickness: cloth.thickness,
                        damping: cloth.damping,
                        friction: cloth.friction,
                    }
                } else {
                    DeformableMaterial::default()
                };
                // A shared physical mesh may have different per-instance
                // material overrides. Do not silently reuse the first material.
                let key = format!(
                    "{rel}#{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
                    material.density.to_bits(),
                    material.stretch_stiffness.to_bits(),
                    material.bending_stiffness.to_bits(),
                    material.thickness.to_bits(),
                    material.damping.to_bits(),
                    material.friction.to_bits()
                );
                if !runtime.assets.contains_key(&key) {
                    runtime.assets.insert(
                        key.clone(),
                        Arc::new(
                            DeformableAsset::new(source.mesh.clone(), material)
                                .map_err(str::to_string)?,
                        ),
                    );
                }
                Some(Arc::clone(
                    runtime.assets.get(&key).expect("material variant cached"),
                ))
            } else {
                None
            };
            if let Some(asset) = &asset {
                if let Some(binding) = &components.animation {
                    let n = asset.mesh().rest_positions.len();
                    if binding
                        .pins
                        .iter()
                        .map(|p| p.vertex)
                        .chain(binding.hair_roots.iter().map(|r| r.vertex))
                        .any(|v| v as usize >= n)
                    {
                        return Err(format!(
                            "entity {entity}: bone attachment vertex out of range"
                        ));
                    }
                }
                if components
                    .pin_vertices
                    .iter()
                    .any(|&v| v as usize >= asset.mesh().rest_positions.len())
                {
                    return Err(format!("entity {entity}: painted pin vertex out of range"));
                }
                for attachment in &components.attachments {
                    if attachment.vertex as usize >= asset.mesh().rest_positions.len() {
                        return Err(format!("entity {entity}: attachment vertex out of range"));
                    }
                }
            }
            let mut sdf_colliders = Vec::new();
            for collider in components.colliders.iter().filter(|c| c.enabled) {
                let (rel, disk) = open_ref(&collider.sdf, registry, "gsdf")?;
                if !runtime.sdf_cache.contains_key(&rel) {
                    runtime
                        .sdf_cache
                        .insert(rel.clone(), Arc::new(BakedSdfFile::load(&disk)?));
                }
                sdf_colliders.push(Arc::clone(runtime.sdf_cache.get(&rel).unwrap()));
            }
            if let Some(asset) = asset.as_ref() {
                let transform = transforms.get(&entity).copied().unwrap_or(Mat4::IDENTITY);
                let handle = runtime
                    .instances
                    .spawn_transformed(Arc::clone(asset), transform)
                    .map_err(str::to_string)?;
                runtime.handles.insert(entity, handle);
            }
            runtime.entities.insert(
                entity,
                ActiveDeformable {
                    components: components.clone(),
                    asset,
                    sdf_colliders,
                },
            );
        }
        Ok(runtime)
    }
}
