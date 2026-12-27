//! Renderer-owned baked density field residency. Four ordinary 3D bindings:
//! no binding arrays, shader-nonuniform indexing or optional device features.
use crate::snapshot::{FogFieldFormat, FogFieldSnapshot, FogMediumSnapshot};
use wgpu::{Device, Queue, TextureView};

pub const FIELD_SLOTS: usize = 4;
pub const MAX_BOXES: usize = 16;
pub const MAX_MEDIA: usize = 32;
pub const MAX_FIELD_BYTES: usize = 32 * 1024 * 1024;
pub const TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// mat4 + tint/density + (slot/scale/edge/noise).
pub const RECORD_FLOATS: usize = 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FogFieldStats {
    pub resident_fields: u32,
    pub resident_bytes: u64,
    pub uploads: u64,
    pub accepted_media: u32,
    pub skipped_invalid: u32,
    pub skipped_budget: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    uid: u64,
    revision: u64,
    size: [u32; 3],
    format: FogFieldFormat,
}
impl From<&FogFieldSnapshot> for Key {
    fn from(f: &FogFieldSnapshot) -> Self {
        Self {
            uid: f.uid,
            revision: f.revision,
            size: f.size,
            format: f.format,
        }
    }
}
impl Key {
    fn bytes(self) -> Option<usize> {
        self.size.into_iter().try_fold(
            match self.format {
                FogFieldFormat::R8Unorm => 1usize,
                FogFieldFormat::R16Float => 2,
            },
            |n, i| n.checked_mul(i as usize),
        )
    }
}
/// Conservative support test against expanded camera frustum plus the actual
/// *view-depth* end of the fog grid (not radial distance). The side-plane
/// guard covers sub-pixel jitter and one tile at typical render resolutions.
pub(crate) struct FogFrustum {
    planes: [glam::Vec4; 7],
}
impl FogFrustum {
    pub fn new(
        camera: &crate::snapshot::CameraSnapshot,
        fog_far: f32,
        viewport: (u32, u32),
    ) -> Self {
        let guard = glam::Mat4::from_scale(glam::Vec3::new(
            1.0 / (1.0 + 32.0 / viewport.0.max(1) as f32),
            1.0 / (1.0 + 32.0 / viewport.1.max(1) as f32),
            1.0,
        ));
        let frustum = crate::passes::cull::Frustum::from_view_proj(guard * camera.view_proj);
        let mut planes = [glam::Vec4::ZERO; 7];
        planes[..6].copy_from_slice(&frustum.planes());
        // RH view forward is -Z. Depth <= far is equivalent to view_z + far >= 0.
        planes[6] = camera.view.row(2) + glam::Vec4::W * fog_far;
        Self { planes }
    }
    pub fn intersects(&self, world_to_uvw: glam::Mat4) -> bool {
        let uvw_to_world = world_to_uvw.inverse();
        if !uvw_to_world.is_finite() {
            return true;
        }
        let center = uvw_to_world.transform_point3(glam::Vec3::splat(0.5));
        let axes = [
            uvw_to_world.x_axis.truncate() * 0.5,
            uvw_to_world.y_axis.truncate() * 0.5,
            uvw_to_world.z_axis.truncate() * 0.5,
        ];
        for p in &self.planes {
            let n = p.truncate();
            let distance = n.dot(center) + p.w;
            let radius = axes.iter().map(|a| n.dot(*a).abs()).sum::<f32>();
            if distance.is_finite()
                && radius.is_finite()
                && distance + radius < -1e-4 * (1.0 + radius + distance.abs())
            {
                return false;
            }
        }
        true
    }
}
pub(crate) struct Fields {
    placeholder: TextureView,
    slots: [Option<(Key, TextureView)>; FIELD_SLOTS],
    invalid: std::collections::HashSet<Key>,
    pub stats: FogFieldStats,
    admitted_ids: Vec<u64>,
    pub selection_revision: u64,
}
impl Fields {
    pub fn new(device: &Device) -> Self {
        let d = texture_desc([1, 1, 1], FogFieldFormat::R8Unorm);
        let placeholder = device.create_texture(&d).create_view(&Default::default());
        Self {
            placeholder,
            slots: Default::default(),
            invalid: Default::default(),
            stats: Default::default(),
            admitted_ids: Vec::new(),
            selection_revision: 0,
        }
    }
    pub fn views(&self) -> [&TextureView; FIELD_SLOTS] {
        std::array::from_fn(|i| self.slots[i].as_ref().map_or(&self.placeholder, |s| &s.1))
    }

    /// Does not access texel bytes on warm frames. Stable by persistent object ID,
    /// not camera position, scene object traversal order, or volume depth.
    pub fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        enabled: bool,
        media: &[FogMediumSnapshot],
        frustum: &FogFrustum,
    ) -> (Vec<[f32; RECORD_FLOATS]>, bool) {
        let referenced = |k: &Key| {
            media
                .iter()
                .filter_map(|m| m.field.as_ref())
                .any(|f| Key::from(f) == *k)
        };
        self.invalid.retain(&referenced);
        if !enabled {
            let mut dirty = false;
            for slot in &mut self.slots {
                if slot.as_ref().is_some_and(|(k, _)| !referenced(k)) {
                    *slot = None;
                    dirty = true;
                }
            }
            self.stats.resident_fields = self.slots.iter().flatten().count() as u32;
            self.stats.resident_bytes = self
                .slots
                .iter()
                .flatten()
                .filter_map(|(k, _)| k.bytes())
                .sum::<usize>() as u64;
            if !self.admitted_ids.is_empty() {
                self.admitted_ids.clear();
                self.selection_revision = self.selection_revision.wrapping_add(1);
            }
            self.stats.accepted_media = 0;
            self.stats.skipped_invalid = 0;
            self.stats.skipped_budget = 0;
            return (Vec::new(), dirty);
        }
        let mut order: Vec<_> = media.iter().collect();
        order.sort_by_key(|m| m.id);
        let mut wanted: Vec<(&FogFieldSnapshot, Key)> = Vec::new();
        let mut rows = Vec::new();
        let (mut bytes, mut boxes, mut invalid, mut over) = (0, 0, 0, 0);
        let max_axis = device.limits().max_texture_dimension_3d;
        for m in order {
            if !m.world_to_uvw.is_finite()
                || !m.world_to_uvw.determinant().is_finite()
                || m.world_to_uvw.determinant() == 0.
                || !m.tint.is_finite()
                || !m.density.is_finite()
                || m.density < 0.
                || !m.edge.is_finite()
                || !m.noise_strength.is_finite()
            {
                invalid += 1;
                continue;
            }
            if !frustum.intersects(m.world_to_uvw) {
                continue;
            }
            if rows.len() == MAX_MEDIA {
                over += 1;
                continue;
            }
            let mut field_key = None;
            if let Some(f) = &m.field {
                let key = Key::from(f);
                if f.uid == 0
                    || key.bytes() != Some(f.data.len())
                    || f.size.iter().any(|d| *d == 0 || *d > max_axis)
                    || !f.scale.is_finite()
                    || f.scale < 0.
                {
                    invalid += 1;
                    continue;
                }
                if !wanted.iter().any(|(_, k)| *k == key) {
                    if wanted.len() == FIELD_SLOTS
                        || f.data.len() > MAX_FIELD_BYTES
                        || f.data.len() > TOTAL_BYTES - bytes
                    {
                        over += 1;
                        continue;
                    }
                    if self.invalid.contains(&key) {
                        invalid += 1;
                        continue;
                    }
                    if !self.slots.iter().flatten().any(|(k, _)| *k == key)
                        && f.format == FogFieldFormat::R16Float
                        && f.data.chunks_exact(2).any(|p| {
                            let h = u16::from_le_bytes([p[0], p[1]]);
                            (h & 0x7c00) == 0x7c00 || h > 0x8000
                        })
                    {
                        self.invalid.insert(key);
                        invalid += 1;
                        continue;
                    }
                    wanted.push((f, key));
                    bytes += f.data.len();
                }
                field_key = Some(key);
            } else {
                if boxes == MAX_BOXES {
                    over += 1;
                    continue;
                }
                boxes += 1;
            }
            rows.push((m, field_key));
        }
        let mut dirty = false;
        // Keep recently visible fields resident when room remains; only
        // discard missing/revised assets or evict to make room for visible ones.
        let mut spare_slots = FIELD_SLOTS - wanted.len();
        let mut spare_bytes = TOTAL_BYTES - bytes;
        for slot in &mut self.slots {
            let Some((key, _)) = slot.as_ref() else {
                continue;
            };
            if wanted.iter().any(|(_, k)| k == key) {
                continue;
            }
            let cost = key.bytes().unwrap_or(TOTAL_BYTES + 1);
            if referenced(key) && spare_slots > 0 && cost <= spare_bytes {
                spare_slots -= 1;
                spare_bytes -= cost;
            } else {
                *slot = None;
                dirty = true;
            }
        }
        for (f, key) in wanted {
            if self.slots.iter().flatten().any(|(k, _)| *k == key) {
                continue;
            }
            let desc = texture_desc(f.size, f.format);
            let tex = device.create_texture(&desc);
            let bpp = if f.format == FogFieldFormat::R8Unorm {
                1
            } else {
                2
            };
            queue.write_texture(
                tex.as_image_copy(),
                &f.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(f.size[0] * bpp),
                    rows_per_image: Some(f.size[1]),
                },
                desc.size,
            );
            let slot = self
                .slots
                .iter_mut()
                .find(|s| s.is_none())
                .expect("validated field cap");
            *slot = Some((key, tex.create_view(&Default::default())));
            self.stats.uploads += 1;
            dirty = true;
        }
        let mut records = Vec::with_capacity(rows.len());
        let mut admitted_ids = Vec::with_capacity(rows.len());
        for (m, key) in rows {
            let slot = if let Some(key) = key {
                let Some(i) = self
                    .slots
                    .iter()
                    .position(|s| s.as_ref().is_some_and(|(k, _)| *k == key))
                else {
                    invalid += 1;
                    continue;
                };
                i as f32
            } else {
                -1.
            };
            let mut r = [0.; RECORD_FLOATS];
            r[..16].copy_from_slice(&m.world_to_uvw.to_cols_array());
            r[16..20].copy_from_slice(&m.tint.max(glam::Vec3::ZERO).extend(m.density).to_array());
            r[20..24].copy_from_slice(&[
                slot,
                m.field.as_ref().map_or(1., |f| f.scale),
                m.edge.clamp(0., 0.5),
                m.noise_strength.clamp(0., 1.),
            ]);
            records.push(r);
            admitted_ids.push(m.id);
        }
        if (invalid, over) != (self.stats.skipped_invalid, self.stats.skipped_budget)
            && (invalid != 0 || over != 0)
        {
            log::warn!(
                "Local Fog: {invalid} invalid and {over} over-budget media skipped (4 fields, 64 MiB total, 32 MiB/field, 16 analytic boxes)"
            );
        }
        self.stats.resident_fields = self.slots.iter().flatten().count() as u32;
        self.stats.resident_bytes = self
            .slots
            .iter()
            .flatten()
            .filter_map(|s| s.0.bytes())
            .sum::<usize>() as u64;
        self.stats.skipped_invalid = invalid;
        self.stats.skipped_budget = over;
        self.stats.accepted_media = records.len() as u32;
        if admitted_ids != self.admitted_ids {
            self.admitted_ids = admitted_ids;
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
        (records, dirty)
    }
}
fn texture_desc(size: [u32; 3], format: FogFieldFormat) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("local fog density"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: size[2],
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: match format {
            FogFieldFormat::R8Unorm => wgpu::TextureFormat::R8Unorm,
            FogFieldFormat::R16Float => wgpu::TextureFormat::R16Float,
        },
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Quat, Vec3};

    fn camera() -> crate::snapshot::CameraSnapshot {
        let view = Mat4::IDENTITY;
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.1, 1000.);
        crate::snapshot::CameraSnapshot {
            position: Vec3::ZERO,
            view,
            inv_view: view,
            proj,
            view_proj: proj,
            inv_view_proj: proj.inverse(),
            near: 0.1,
            far: 1000.,
        }
    }
    fn w2u(center: Vec3, scale: Vec3, q: Quat) -> Mat4 {
        (Mat4::from_scale_rotation_translation(scale, q, center)
            * Mat4::from_translation(Vec3::splat(-0.5)))
        .inverse()
    }
    #[test]
    fn fog_frustum_rejects_far_and_offscreen_fields_but_keeps_intersections() {
        let f = FogFrustum::new(&camera(), 48.0, (1920, 1080));
        let unit = Vec3::ONE;
        for z in [80., 100., 200., 500.] {
            assert!(!f.intersects(w2u(Vec3::new(0., 0., -z), unit, Quat::IDENTITY)));
        }
        assert!(!f.intersects(w2u(Vec3::new(90., 0., -20.), unit, Quat::IDENTITY)));
        assert!(f.intersects(w2u(Vec3::new(0., 0., -40.), unit, Quat::IDENTITY)));
        assert!(f.intersects(w2u(
            Vec3::new(0., 0., -49.),
            Vec3::new(-2., 2., 6.),
            Quat::from_rotation_y(0.35)
        )));
        assert!(f.intersects(w2u(
            Vec3::new(24., 0., -40.),
            Vec3::new(8., 1., 3.),
            Quat::from_rotation_y(0.8)
        )));
    }
}
