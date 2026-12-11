//! Collision bridge between graphon_physics rigid colliders and deformable bodies.
//!
//! The legacy Tiny-NeDO CapsuleSet remains a conformance input. Scene collision
//! uses this independent, dynamically sized proxy stream and therefore has no
//! engine-wide 32-capsule limit.

use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec3};
use graphon_physics::{ColliderSnapshot, ColliderSnapshotShape, PhysicsWorld, FRICTION};
use std::collections::BTreeSet;

pub const KIND_SPHERE: u32 = 1;
pub const KIND_CAPSULE: u32 = 2;
pub const KIND_BOX: u32 = 3;
pub const KIND_PLANE: u32 = 4;
pub const KIND_CYLINDER: u32 = 5;
pub const KIND_CONE: u32 = 6;
pub const KIND_HULL: u32 = 7;
pub const KIND_MESH: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactMaterial {
    pub friction: f32,
    pub stiffness: f32,
    pub thickness: f32,
}

impl Default for ContactMaterial {
    fn default() -> Self {
        Self {
            friction: FRICTION,
            stiffness: 1.8e4,
            thickness: 0.012,
        }
    }
}

impl ContactMaterial {
    pub fn validate(self) -> Result<(), String> {
        if !self.friction.is_finite() || self.friction < 0.0 {
            return Err("collision friction must be finite and non-negative".into());
        }
        if !self.stiffness.is_finite() || self.stiffness <= 0.0 {
            return Err("contact stiffness must be finite and positive".into());
        }
        if !self.thickness.is_finite() || self.thickness < 0.0 {
            return Err("contact thickness must be finite and non-negative".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionFilter {
    /// Deformable object's layer. graphon_physics currently exposes 16 layers.
    pub collision_layer: u8,
    /// Owning entity is excluded from collision with itself.
    pub owner_entity: Option<u64>,
    /// Additional entity-level exclusions.
    pub excluded_entities: BTreeSet<u64>,
}

impl Default for CollisionFilter {
    fn default() -> Self {
        Self {
            collision_layer: 0,
            owner_entity: None,
            excluded_entities: BTreeSet::new(),
        }
    }
}

impl CollisionFilter {
    pub fn validate(&self) -> Result<(), String> {
        if self.collision_layer >= 16 {
            return Err("deformable collision layer must be in 0..16".into());
        }
        Ok(())
    }

    pub(crate) fn accepts_snapshot(&self, collider: &ColliderSnapshot) -> bool {
        if collider.sensor {
            return false;
        }
        if self.owner_entity == Some(collider.entity_id)
            || self.excluded_entities.contains(&collider.entity_id)
        {
            return false;
        }
        (collider.layer_mask & (1u16 << self.collision_layer)) != 0
    }

    fn accepts_proxy(&self, collider: &ColliderProxy) -> bool {
        if self.owner_entity == Some(collider.entity_id)
            || self.excluded_entities.contains(&collider.entity_id)
        {
            return false;
        }
        (collider.layer_mask & (1u16 << self.collision_layer)) != 0
    }
}

#[derive(Clone, Debug)]
pub enum CollisionShape {
    Sphere {
        radius: f32,
    },
    Capsule {
        half_height: f32,
        radius: f32,
    },
    Box {
        half: Vec3,
    },
    /// Infinite plane through ColliderProxy::position; normal is local.
    Plane {
        normal: Vec3,
    },
    Cylinder {
        half_height: f32,
        radius: f32,
    },
    Cone {
        half_height: f32,
        radius: f32,
    },
    Hull {
        vertices: Vec<Vec3>,
        /// Outward-oriented triangles.
        triangles: Vec<[u32; 3]>,
    },
    Mesh {
        vertices: Vec<Vec3>,
        triangles: Vec<[u32; 3]>,
    },
}

#[derive(Clone, Debug)]
pub struct ColliderProxy {
    pub entity_id: u64,
    pub position: Vec3,
    pub rotation: Quat,
    /// Rigid-body origin used for angular surface velocity. This intentionally
    /// differs from position for Compound children.
    pub motion_origin: Vec3,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub layer_mask: u16,
    pub material: ContactMaterial,
    pub shape: CollisionShape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionSample {
    pub entity_id: u64,
    pub signed_distance: f32,
    pub normal: Vec3,
    pub surface_velocity: Vec3,
    pub material: ContactMaterial,
}

impl ColliderProxy {
    pub fn plane(
        entity_id: u64,
        point: Vec3,
        normal: Vec3,
        layer_mask: u16,
        material: ContactMaterial,
    ) -> Result<Self, String> {
        if !normal.is_finite() || normal.length_squared() <= 1.0e-12 {
            return Err("plane normal must be finite and non-zero".into());
        }
        let proxy = Self {
            entity_id,
            position: point,
            rotation: Quat::IDENTITY,
            motion_origin: point,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            layer_mask,
            material,
            shape: CollisionShape::Plane {
                normal: normal.normalize(),
            },
        };
        proxy.validate()?;
        Ok(proxy)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.material.validate()?;
        if !self.position.is_finite()
            || !self.motion_origin.is_finite()
            || !self.linear_velocity.is_finite()
            || !self.angular_velocity.is_finite()
        {
            return Err("collider transform/velocity contains non-finite values".into());
        }
        let q = self.rotation.to_array();
        let q_len2 = q.iter().map(|value| value * value).sum::<f32>();
        if q.iter().any(|value| !value.is_finite()) || q_len2 <= 1.0e-12 {
            return Err("collider rotation must be finite and non-zero".into());
        }

        let positive = |value: f32| value.is_finite() && value > 0.0;
        match &self.shape {
            CollisionShape::Sphere { radius } => {
                if !positive(*radius) {
                    return Err("sphere radius must be positive".into());
                }
            }
            CollisionShape::Capsule {
                half_height,
                radius,
            }
            | CollisionShape::Cylinder {
                half_height,
                radius,
            }
            | CollisionShape::Cone {
                half_height,
                radius,
            } => {
                if !half_height.is_finite() || *half_height < 0.0 || !positive(*radius) {
                    return Err("primitive dimensions are invalid".into());
                }
            }
            CollisionShape::Box { half } => {
                if !half.is_finite() || half.min_element() <= 0.0 {
                    return Err("box half extents must be finite and positive".into());
                }
            }
            CollisionShape::Plane { normal } => {
                if !normal.is_finite() || normal.length_squared() <= 1.0e-12 {
                    return Err("plane normal must be finite and non-zero".into());
                }
            }
            CollisionShape::Hull {
                vertices,
                triangles,
            }
            | CollisionShape::Mesh {
                vertices,
                triangles,
            } => {
                if vertices.iter().any(|vertex| !vertex.is_finite()) {
                    return Err("collision mesh contains non-finite vertices".into());
                }
                if triangles
                    .iter()
                    .flatten()
                    .any(|&index| index as usize >= vertices.len())
                {
                    return Err("collision mesh contains invalid triangle indices".into());
                }
            }
        }
        Ok(())
    }

    pub fn sample(&self, point: Vec3) -> Option<CollisionSample> {
        if self.validate().is_err() || !point.is_finite() {
            return None;
        }
        let rotation = self.rotation.normalize();
        let local = rotation.conjugate() * (point - self.position);
        let (signed_distance, local_normal) = match &self.shape {
            CollisionShape::Sphere { radius } => {
                let length = local.length();
                let normal = if length > 1.0e-7 {
                    local / length
                } else {
                    Vec3::Y
                };
                (length - *radius, normal)
            }
            CollisionShape::Capsule {
                half_height,
                radius,
            } => capsule_sdf(local, *half_height, *radius),
            CollisionShape::Box { half } => box_sdf(local, *half),
            CollisionShape::Plane { normal } => {
                let n = normal.normalize();
                (local.dot(n), n)
            }
            CollisionShape::Cylinder {
                half_height,
                radius,
            } => cylinder_sdf(local, *half_height, *radius),
            CollisionShape::Cone {
                half_height,
                radius,
            } => cone_sdf(local, *half_height, *radius),
            CollisionShape::Hull {
                vertices,
                triangles,
            } => hull_sdf(local, vertices, triangles)?,
            CollisionShape::Mesh {
                vertices,
                triangles,
            } => mesh_sdf(local, vertices, triangles)?,
        };
        let normal = (rotation * local_normal).normalize_or_zero();
        if normal.length_squared() <= 1.0e-12 || !signed_distance.is_finite() {
            return None;
        }
        Some(CollisionSample {
            entity_id: self.entity_id,
            signed_distance,
            normal,
            surface_velocity: self.linear_velocity
                + self.angular_velocity.cross(point - self.motion_origin),
            material: self.material,
        })
    }

    pub(crate) fn bound_radius(&self) -> f32 {
        match &self.shape {
            CollisionShape::Sphere { radius } => *radius,
            CollisionShape::Capsule {
                half_height,
                radius,
            } => *half_height + *radius,
            CollisionShape::Box { half } => half.length(),
            CollisionShape::Plane { .. } => 0.0,
            CollisionShape::Cylinder {
                half_height,
                radius,
            }
            | CollisionShape::Cone {
                half_height,
                radius,
            } => (half_height * half_height + radius * radius).sqrt(),
            CollisionShape::Hull { vertices, .. } | CollisionShape::Mesh { vertices, .. } => {
                vertices
                    .iter()
                    .map(|vertex| vertex.length())
                    .fold(0.0_f32, f32::max)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CollisionScene {
    filter: CollisionFilter,
    colliders: Vec<ColliderProxy>,
}

impl CollisionScene {
    pub fn new(filter: CollisionFilter) -> Result<Self, String> {
        filter.validate()?;
        Ok(Self {
            filter,
            colliders: Vec::new(),
        })
    }

    pub fn from_physics(
        physics: &PhysicsWorld,
        filter: CollisionFilter,
        defaults: ContactMaterial,
    ) -> Result<Self, String> {
        Self::from_snapshots(&physics.collider_snapshots(), filter, defaults)
    }

    /// Build a collision scene from the authoritative main-thread Play snapshot.
    /// This keeps PhysicsWorld off the render thread without stale collider poses.
    pub fn from_snapshots(
        snapshots: &[ColliderSnapshot],
        filter: CollisionFilter,
        defaults: ContactMaterial,
    ) -> Result<Self, String> {
        filter.validate()?;
        defaults.validate()?;
        let mut scene = Self::new(filter)?;
        for snapshot in snapshots {
            if !scene.filter.accepts_snapshot(snapshot) {
                continue;
            }
            let position = snapshot.position;
            let rotation = snapshot.rotation;
            scene.append_snapshot(&snapshot, &snapshot.shape, position, rotation, defaults)?;
        }
        Ok(scene)
    }

    /// Evaluate a Jolt fixed-step collider snapshot at an exact GPU substep
    /// fraction. No collider mesh cloning or mutations of the CPU world.
    pub fn from_snapshots_at_alpha(
        snapshots: &[ColliderSnapshot],
        filter: CollisionFilter,
        defaults: ContactMaterial,
        alpha: f32,
    ) -> Result<Self, String> {
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err("invalid rigid substep interpolation fraction".into());
        }
        filter.validate()?;
        defaults.validate()?;
        let mut scene = Self::new(filter)?;
        for snapshot in snapshots {
            if !scene.filter.accepts_snapshot(snapshot) {
                continue;
            }
            let position = snapshot.previous_position.lerp(snapshot.position, alpha);
            let rotation = snapshot
                .previous_rotation
                .normalize()
                .slerp(snapshot.rotation.normalize(), alpha)
                .normalize();
            if !position.is_finite() || !rotation.is_finite() {
                return Err("nonfinite interpolated Jolt pose".into());
            }
            scene.append_snapshot_origin(
                snapshot,
                &snapshot.shape,
                position,
                rotation,
                position,
                defaults,
            )?;
        }
        Ok(scene)
    }

    pub(crate) fn append_snapshot(
        &mut self,
        snapshot: &ColliderSnapshot,
        shape: &ColliderSnapshotShape,
        position: Vec3,
        rotation: Quat,
        defaults: ContactMaterial,
    ) -> Result<(), String> {
        self.append_snapshot_origin(
            snapshot,
            shape,
            position,
            rotation,
            snapshot.position,
            defaults,
        )
    }
    fn append_snapshot_origin(
        &mut self,
        snapshot: &ColliderSnapshot,
        shape: &ColliderSnapshotShape,
        position: Vec3,
        rotation: Quat,
        body_origin: Vec3,
        defaults: ContactMaterial,
    ) -> Result<(), String> {
        if let ColliderSnapshotShape::Compound { children } = shape {
            for child in children {
                self.append_snapshot_origin(
                    snapshot,
                    &child.shape,
                    position + rotation * child.translation,
                    rotation * child.rotation,
                    body_origin,
                    defaults,
                )?;
            }
            return Ok(());
        }

        let material = ContactMaterial {
            friction: snapshot.friction,
            stiffness: defaults.stiffness,
            thickness: defaults.thickness,
        };
        let proxy = ColliderProxy {
            entity_id: snapshot.entity_id,
            position,
            rotation,
            motion_origin: body_origin,
            linear_velocity: snapshot.linear_velocity,
            angular_velocity: snapshot.angular_velocity,
            layer_mask: snapshot.layer_mask,
            material,
            shape: snapshot_shape(shape)?,
        };
        self.push(proxy)?;
        Ok(())
    }

    pub fn push(&mut self, collider: ColliderProxy) -> Result<bool, String> {
        collider.validate()?;
        if !self.filter.accepts_proxy(&collider) {
            return Ok(false);
        }
        self.colliders.push(collider);
        Ok(true)
    }

    pub fn filter(&self) -> &CollisionFilter {
        &self.filter
    }

    pub fn colliders(&self) -> &[ColliderProxy] {
        &self.colliders
    }

    pub fn len(&self) -> usize {
        self.colliders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.colliders.is_empty()
    }

    pub fn sample_closest(&self, point: Vec3) -> Option<CollisionSample> {
        self.colliders
            .iter()
            .filter_map(|collider| collider.sample(point))
            .min_by(|a, b| a.signed_distance.total_cmp(&b.signed_distance))
    }

    pub fn pack(&self) -> Result<PackedCollisionScene, String> {
        PackedCollisionScene::from_scene(self)
    }
}

fn snapshot_shape(shape: &ColliderSnapshotShape) -> Result<CollisionShape, String> {
    Ok(match shape {
        ColliderSnapshotShape::Sphere { radius } => CollisionShape::Sphere { radius: *radius },
        ColliderSnapshotShape::Box { half } => CollisionShape::Box { half: *half },
        ColliderSnapshotShape::Capsule {
            half_height,
            radius,
        } => CollisionShape::Capsule {
            half_height: *half_height,
            radius: *radius,
        },
        ColliderSnapshotShape::Cylinder {
            half_height,
            radius,
        } => CollisionShape::Cylinder {
            half_height: *half_height,
            radius: *radius,
        },
        ColliderSnapshotShape::Cone {
            half_height,
            radius,
        } => CollisionShape::Cone {
            half_height: *half_height,
            radius: *radius,
        },
        ColliderSnapshotShape::Hull { points, triangles } => CollisionShape::Hull {
            vertices: points.clone(),
            triangles: triangles.clone(),
        },
        ColliderSnapshotShape::Mesh {
            vertices,
            triangles,
        } => CollisionShape::Mesh {
            vertices: vertices.clone(),
            triangles: triangles.clone(),
        },
        ColliderSnapshotShape::Compound { .. } => {
            return Err("compound collider must be flattened before proxy conversion".into())
        }
    })
}

/// Uniform header for the dynamic scene-collider stream.
/// bit 31 of deform_layer stores owner_entity presence; low bits store layer index.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct CollisionParams {
    pub count: u32,
    pub deform_layer: u32,
    pub owner_lo: u32,
    pub owner_hi: u32,
}

/// 9 x vec4 = 144 bytes; storage-buffer ABI is mirrored in physics_grad.wgsl.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCollider {
    pub meta: [u32; 4],
    pub entity: [u32; 4],
    pub center_radius: [f32; 4],
    pub rotation: [f32; 4],
    pub shape: [f32; 4],
    pub motion_origin: [f32; 4],
    pub linear_friction: [f32; 4],
    pub angular_stiffness: [f32; 4],
    pub material: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuTriangle {
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub c: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub struct PackedCollisionScene {
    pub params: CollisionParams,
    pub colliders: Vec<GpuCollider>,
    pub triangles: Vec<GpuTriangle>,
}

/// Exact authoritative substep poses, with topology packed only once.
/// The GPU atlas contains only collider records; mesh triangles are shared.
pub struct PackedCollisionFrame {
    pub current: PackedCollisionScene,
    pub poses: Vec<GpuCollider>,
}
impl PackedCollisionFrame {
    pub fn from_snapshots(
        snapshots: &[ColliderSnapshot],
        filter: CollisionFilter,
        defaults: ContactMaterial,
        substeps: u32,
    ) -> Result<Self, String> {
        if substeps == 0 {
            return Err("zero rigid substeps".into());
        }
        let current =
            CollisionScene::from_snapshots_at_alpha(snapshots, filter.clone(), defaults, 1.0)?
                .pack()?;
        let count = current.colliders.len();
        if count == 0 || substeps == 1 {
            return Ok(Self {
                current,
                poses: Vec::new(),
            });
        }
        let size = count
            .checked_mul(substeps as usize)
            .ok_or("rigid pose atlas size overflow")?;
        let mut poses = Vec::with_capacity(size);
        for substep in 0..substeps {
            let start = poses.len();
            poses.extend_from_slice(&current.colliders);
            if substep + 1 == substeps {
                continue;
            }
            let alpha = (substep + 1) as f32 / substeps as f32;
            let mut records = poses[start..].iter_mut();
            for snapshot in snapshots.iter().filter(|s| filter.accepts_snapshot(s)) {
                let position = snapshot.previous_position.lerp(snapshot.position, alpha);
                let rotation = snapshot
                    .previous_rotation
                    .normalize()
                    .slerp(snapshot.rotation.normalize(), alpha)
                    .normalize();
                write_snapshot_pose(&snapshot.shape, position, rotation, position, &mut records)?;
            }
            if records.next().is_some() {
                return Err("rigid pose topology mismatch".into());
            }
        }
        // Static colliders do not need a GPU atlas or substep copies.
        if poses.chunks_exact(count).all(|p| {
            bytemuck::cast_slice::<_, u8>(p) == bytemuck::cast_slice::<_, u8>(&current.colliders)
        }) {
            poses.clear();
        }
        Ok(Self { current, poses })
    }
}
fn write_snapshot_pose<'a>(
    shape: &ColliderSnapshotShape,
    position: Vec3,
    rotation: Quat,
    origin: Vec3,
    records: &mut impl Iterator<Item = &'a mut GpuCollider>,
) -> Result<(), String> {
    if let ColliderSnapshotShape::Compound { children } = shape {
        for child in children {
            write_snapshot_pose(
                &child.shape,
                position + rotation * child.translation,
                rotation * child.rotation,
                origin,
                records,
            )?;
        }
        return Ok(());
    }
    let q = rotation.to_array();
    if !position.is_finite()
        || !origin.is_finite()
        || q.iter().any(|v| !v.is_finite())
        || q.iter().map(|v| v * v).sum::<f32>() <= 1.0e-12
    {
        return Err("invalid interpolated rigid pose".into());
    }
    let record = records.next().ok_or("rigid pose topology mismatch")?;
    record.center_radius[..3].copy_from_slice(&position.to_array());
    record.rotation = rotation.normalize().to_array();
    record.motion_origin[..3].copy_from_slice(&origin.to_array());
    Ok(())
}

impl PackedCollisionScene {
    pub fn empty(filter: &CollisionFilter) -> Result<Self, String> {
        filter.validate()?;
        Ok(Self {
            params: collision_params(filter, 0),
            colliders: Vec::new(),
            triangles: Vec::new(),
        })
    }

    fn from_scene(scene: &CollisionScene) -> Result<Self, String> {
        let mut colliders = Vec::with_capacity(scene.colliders.len());
        let mut triangles = Vec::new();
        for proxy in &scene.colliders {
            proxy.validate()?;
            let gpu = pack_proxy(proxy, &mut triangles)?;
            colliders.push(gpu);
        }
        let count = u32::try_from(colliders.len())
            .map_err(|_| "scene collider count exceeds u32 index space")?;
        Ok(Self {
            params: collision_params(&scene.filter, count),
            colliders,
            triangles,
        })
    }
}

fn collision_params(filter: &CollisionFilter, count: u32) -> CollisionParams {
    let (owner_lo, owner_hi, owner_flag) = match filter.owner_entity {
        Some(entity) => (entity as u32, (entity >> 32) as u32, 0x8000_0000),
        None => (0, 0, 0),
    };
    CollisionParams {
        count,
        deform_layer: u32::from(filter.collision_layer) | owner_flag,
        owner_lo,
        owner_hi,
    }
}

fn pack_proxy(
    proxy: &ColliderProxy,
    geometry: &mut Vec<GpuTriangle>,
) -> Result<GpuCollider, String> {
    let (kind, shape, center_radius_w, bound_radius, geom_offset, geom_count) = match &proxy.shape {
        CollisionShape::Sphere { radius } => (KIND_SPHERE, [0.0; 4], *radius, *radius, 0, 0),
        CollisionShape::Capsule {
            half_height,
            radius,
        } => (
            KIND_CAPSULE,
            [*radius, *half_height, 0.0, 0.0],
            0.0,
            *half_height + *radius,
            0,
            0,
        ),
        CollisionShape::Box { half } => (
            KIND_BOX,
            [half.x, half.y, half.z, 0.0],
            0.0,
            half.length(),
            0,
            0,
        ),
        CollisionShape::Plane { normal } => (
            KIND_PLANE,
            [normal.x, normal.y, normal.z, 0.0],
            0.0,
            0.0,
            0,
            0,
        ),
        CollisionShape::Cylinder {
            half_height,
            radius,
        } => (
            KIND_CYLINDER,
            [*radius, *half_height, 0.0, 0.0],
            0.0,
            (half_height * half_height + radius * radius).sqrt(),
            0,
            0,
        ),
        CollisionShape::Cone {
            half_height,
            radius,
        } => (
            KIND_CONE,
            [*radius, *half_height, 0.0, 0.0],
            0.0,
            (half_height * half_height + radius * radius).sqrt(),
            0,
            0,
        ),
        CollisionShape::Hull {
            vertices,
            triangles,
        } => {
            let (offset, count) = append_triangles(geometry, vertices, triangles)?;
            (
                KIND_HULL,
                [0.0; 4],
                0.0,
                proxy.bound_radius(),
                offset,
                count,
            )
        }
        CollisionShape::Mesh {
            vertices,
            triangles,
        } => {
            let (offset, count) = append_triangles(geometry, vertices, triangles)?;
            (
                KIND_MESH,
                [0.0; 4],
                0.0,
                proxy.bound_radius(),
                offset,
                count,
            )
        }
    };

    let entity = proxy.entity_id;
    Ok(GpuCollider {
        meta: [kind, u32::from(proxy.layer_mask), geom_offset, geom_count],
        entity: [entity as u32, (entity >> 32) as u32, 0, 0],
        center_radius: [
            proxy.position.x,
            proxy.position.y,
            proxy.position.z,
            center_radius_w,
        ],
        rotation: proxy.rotation.normalize().to_array(),
        shape,
        motion_origin: [
            proxy.motion_origin.x,
            proxy.motion_origin.y,
            proxy.motion_origin.z,
            0.0,
        ],
        linear_friction: [
            proxy.linear_velocity.x,
            proxy.linear_velocity.y,
            proxy.linear_velocity.z,
            proxy.material.friction,
        ],
        angular_stiffness: [
            proxy.angular_velocity.x,
            proxy.angular_velocity.y,
            proxy.angular_velocity.z,
            proxy.material.stiffness,
        ],
        material: [proxy.material.thickness, bound_radius, 0.0, 0.0],
    })
}

fn append_triangles(
    output: &mut Vec<GpuTriangle>,
    vertices: &[Vec3],
    triangles: &[[u32; 3]],
) -> Result<(u32, u32), String> {
    let offset =
        u32::try_from(output.len()).map_err(|_| "collision triangle offset exceeds u32")?;
    let total = output
        .len()
        .checked_add(triangles.len())
        .ok_or("collision triangle count overflow")?;
    if total > u32::MAX as usize {
        return Err("collision triangle storage exceeds u32 index space".into());
    }
    for triangle in triangles {
        let [ia, ib, ic] = *triangle;
        let a = *vertices
            .get(ia as usize)
            .ok_or("collision triangle index out of bounds")?;
        let b = *vertices
            .get(ib as usize)
            .ok_or("collision triangle index out of bounds")?;
        let c = *vertices
            .get(ic as usize)
            .ok_or("collision triangle index out of bounds")?;
        output.push(GpuTriangle {
            a: [a.x, a.y, a.z, 0.0],
            b: [b.x, b.y, b.z, 0.0],
            c: [c.x, c.y, c.z, 0.0],
        });
    }
    let count =
        u32::try_from(triangles.len()).map_err(|_| "collision triangle count exceeds u32")?;
    Ok((offset, count))
}

fn capsule_sdf(p: Vec3, half_height: f32, radius: f32) -> (f32, Vec3) {
    let a = Vec3::new(0.0, -half_height, 0.0);
    let b = Vec3::new(0.0, half_height, 0.0);
    let ab = b - a;
    let denom = ab.length_squared();
    let t = if denom > 1.0e-12 {
        ((p - a).dot(ab) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let delta = p - (a + t * ab);
    let length = delta.length();
    let normal = if length > 1.0e-7 {
        delta / length
    } else {
        Vec3::X
    };
    (length - radius, normal)
}

fn box_sdf(p: Vec3, half: Vec3) -> (f32, Vec3) {
    let q = p.abs() - half;
    let outside = q.max(Vec3::ZERO);
    let outside_distance = outside.length();
    let sign = Vec3::new(p.x.signum(), p.y.signum(), p.z.signum());
    if outside_distance > 1.0e-7 {
        return (
            outside_distance,
            Vec3::new(sign.x * outside.x, sign.y * outside.y, sign.z * outside.z)
                / outside_distance,
        );
    }
    if q.x >= q.y && q.x >= q.z {
        (q.x, Vec3::new(sign.x, 0.0, 0.0))
    } else if q.y >= q.z {
        (q.y, Vec3::new(0.0, sign.y, 0.0))
    } else {
        (q.z, Vec3::new(0.0, 0.0, sign.z))
    }
}

fn cylinder_sdf(p: Vec3, half_height: f32, radius: f32) -> (f32, Vec3) {
    let rho = (p.x * p.x + p.z * p.z).sqrt();
    let radial = if rho > 1.0e-7 {
        Vec3::new(p.x / rho, 0.0, p.z / rho)
    } else {
        Vec3::X
    };
    let dx = rho - radius;
    let dy = p.y.abs() - half_height;
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    let outside = (ox * ox + oy * oy).sqrt();
    let distance = dx.max(dy).min(0.0) + outside;
    let sy = if p.y >= 0.0 { 1.0 } else { -1.0 };
    let normal = if outside > 1.0e-7 {
        if ox > 0.0 && oy > 0.0 {
            Vec3::new(
                radial.x * ox / outside,
                sy * oy / outside,
                radial.z * ox / outside,
            )
        } else if ox > 0.0 {
            radial
        } else {
            Vec3::new(0.0, sy, 0.0)
        }
    } else if dx >= dy {
        radial
    } else {
        Vec3::new(0.0, sy, 0.0)
    };
    (distance, normal)
}

fn cone_sdf(p: Vec3, half_height: f32, radius: f32) -> (f32, Vec3) {
    let h = half_height.max(1.0e-7);
    let rho = (p.x * p.x + p.z * p.z).sqrt();
    let radial = if rho > 1.0e-7 {
        Vec3::new(p.x / rho, 0.0, p.z / rho)
    } else {
        Vec3::X
    };

    // 2D meridian: side segment (radius,-h) -> (0,+h) and base y=-h.
    let ax = radius;
    let ay = -h;
    let bx = 0.0;
    let by = h;
    let sx = bx - ax;
    let sy = by - ay;
    let denom = sx * sx + sy * sy;
    let t = (((rho - ax) * sx + (p.y - ay) * sy) / denom).clamp(0.0, 1.0);
    let side_x = ax + t * sx;
    let side_y = ay + t * sy;
    let side_d2 = (rho - side_x).powi(2) + (p.y - side_y).powi(2);

    let base_x = rho.clamp(0.0, radius);
    let base_d2 = (rho - base_x).powi(2) + (p.y + h).powi(2);

    let allowed_radius = radius * ((h - p.y) / (2.0 * h)).clamp(0.0, 1.0);
    let inside = p.y >= -h && p.y <= h && rho <= allowed_radius;
    let sign = if inside { -1.0 } else { 1.0 };

    if side_d2 <= base_d2 {
        let nx = 2.0 * h;
        let ny = radius;
        let inv = 1.0 / (nx * nx + ny * ny).sqrt().max(1.0e-7);
        (
            sign * side_d2.sqrt(),
            Vec3::new(radial.x * nx * inv, ny * inv, radial.z * nx * inv),
        )
    } else {
        (sign * base_d2.sqrt(), -Vec3::Y)
    }
}

fn hull_sdf(p: Vec3, vertices: &[Vec3], triangles: &[[u32; 3]]) -> Option<(f32, Vec3)> {
    let mut best_distance = f32::NEG_INFINITY;
    let mut best_normal = Vec3::ZERO;
    for &[ia, ib, ic] in triangles {
        let a = *vertices.get(ia as usize)?;
        let b = *vertices.get(ib as usize)?;
        let c = *vertices.get(ic as usize)?;
        let raw = (b - a).cross(c - a);
        let len = raw.length();
        if len <= 1.0e-8 {
            continue;
        }
        let normal = raw / len;
        let distance = (p - a).dot(normal);
        if distance > best_distance {
            best_distance = distance;
            best_normal = normal;
        }
    }
    best_distance
        .is_finite()
        .then_some((best_distance, best_normal))
}

fn mesh_sdf(p: Vec3, vertices: &[Vec3], triangles: &[[u32; 3]]) -> Option<(f32, Vec3)> {
    let mut best_d2 = f32::INFINITY;
    let mut best_delta = Vec3::ZERO;
    let mut best_face_normal = Vec3::ZERO;
    for &[ia, ib, ic] in triangles {
        let a = *vertices.get(ia as usize)?;
        let b = *vertices.get(ib as usize)?;
        let c = *vertices.get(ic as usize)?;
        let closest = closest_point_triangle(p, a, b, c);
        let delta = p - closest;
        let d2 = delta.length_squared();
        if d2 < best_d2 {
            let face_normal = (b - a).cross(c - a).normalize_or_zero();
            if face_normal.length_squared() <= 1.0e-12 {
                continue;
            }
            best_d2 = d2;
            best_delta = delta;
            best_face_normal = face_normal;
        }
    }
    if !best_d2.is_finite() {
        return None;
    }
    let distance = best_d2.sqrt();
    let side = if best_delta.dot(best_face_normal) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let normal = if distance > 1.0e-7 {
        side * best_delta / distance
    } else {
        best_face_normal
    };
    Some((side * distance, normal))
}

fn closest_point_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + v * ab;
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + w * ac;
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + w * (c - b);
    }
    let inv = 1.0 / (va + vb + vc).max(1.0e-20);
    let v = vb * inv;
    let w = vc * inv;
    a + ab * v + ac * w
}

#[cfg(test)]
mod rigid_pose_frame_tests {
    use super::*;
    use graphon_physics::ColliderSnapshotChild;

    #[test]
    fn pose_atlas_matches_original_packer_bit_for_bit() {
        let snapshots = vec![ColliderSnapshot {
            entity_id: 7,
            position: Vec3::new(0.7, 0.9, -0.5),
            rotation: Quat::from_rotation_y(1.2),
            previous_position: Vec3::new(-0.2, 0.3, 0.1),
            previous_rotation: Quat::from_rotation_x(-0.4),
            linear_velocity: Vec3::new(1.0, 0.0, 0.0),
            angular_velocity: Vec3::new(0.0, 1.0, 0.0),
            friction: 0.4,
            collision_layer: 0,
            layer_mask: u16::MAX,
            sensor: false,
            shape: ColliderSnapshotShape::Compound {
                children: vec![
                    ColliderSnapshotChild {
                        translation: Vec3::new(0.2, 0.1, 0.3),
                        rotation: Quat::from_rotation_z(0.3),
                        shape: ColliderSnapshotShape::Sphere { radius: 0.15 },
                    },
                    ColliderSnapshotChild {
                        translation: Vec3::new(-0.4, 0.1, 0.2),
                        rotation: Quat::from_rotation_x(0.2),
                        shape: ColliderSnapshotShape::Mesh {
                            vertices: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
                            triangles: vec![[0, 1, 2]],
                        },
                    },
                ],
            },
        }];
        let filter = CollisionFilter::default();
        let defaults = ContactMaterial::default();
        let substeps = 7;
        let frame =
            PackedCollisionFrame::from_snapshots(&snapshots, filter.clone(), defaults, substeps)
                .unwrap();
        assert_eq!(frame.current.colliders.len(), 2);
        for substep in 0..substeps {
            let expected = CollisionScene::from_snapshots_at_alpha(
                &snapshots,
                filter.clone(),
                defaults,
                (substep + 1) as f32 / substeps as f32,
            )
            .unwrap()
            .pack()
            .unwrap();
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(
                    &frame.poses[substep as usize * 2..substep as usize * 2 + 2]
                ),
                bytemuck::cast_slice::<_, u8>(&expected.colliders)
            );
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&frame.current.triangles),
                bytemuck::cast_slice::<_, u8>(&expected.triangles)
            );
        }
    }
}
