//! Opt-in P0.4 scene provider. No regular ray pass selects Hybrid implicitly.
//! The CPU source cook is shared with P0.2/P0.3. Held GPU queries retain an
//! immutable arena and its matching provenance, independent of later scene edits.
mod residency;
use super::upload_ring::FrameUploads;
use super::{sdf_clipmap::checked_gpu, terrain_sdf::TerrainCache, RenderSnapshot, Renderer};
use crate::snapshot::InstanceSnapshots;
use crate::{bvh::ProxyBvhOptions, hybrid_trace::HybridScene};
pub use residency::HybridGeometryCacheStats;
use std::sync::{Arc, Weak};
use wgpu::{
    util::{BufferInitDescriptor, DeviceExt},
    Buffer, BufferUsages, Device,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HybridGeometry {
    #[default]
    Disabled,
    /// Use actual eligible terrain triangles; a pending source is never substituted with an OBB.
    ExactTerrain,
    /// Diagnostic context only, not a correctness reference for real terrain.
    ProxyReference,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HybridSceneState {
    #[default]
    Disabled,
    Pending,
    Unavailable(String),
    Ready {
        primitives: u32,
        arena_bytes: u64,
        provenance_bytes: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SceneKey {
    geometry: u64,
    identities: u64,
    source: u64,
}
struct BoundScene {
    arena: Buffer,
    objects: Buffer,
    field_base: u32,
    field_key: Option<[u8; 32]>,
    generation: Option<u64>,
}

#[derive(Default)]
pub(super) struct SceneProvider {
    mode: HybridGeometry,
    inputs: Option<(
        u64,
        InstanceSnapshots,
        Weak<crate::mesh::MeshLibrary>,
        u64,
        u64,
    )>,
    key: Option<SceneKey>,
    bound: Option<BoundScene>,
    state: HybridSceneState,
    shadow: Option<residency::Shadow>,
    stats: HybridGeometryCacheStats,
}

impl Renderer {
    /// Enable preparation for explicit Hybrid queries, independently of SSRTGI/ambient probes.
    /// Setting a mode takes effect on the next prepared frame. Disabled releases private buffers.
    pub fn set_hybrid_trace_geometry(&mut self, mode: HybridGeometry) {
        self.hybrid_scene.select_mode(mode);
    }
}

impl SceneProvider {
    pub fn select_mode(&mut self, mode: HybridGeometry) {
        if self.mode != mode {
            *self = Self {
                mode,
                stats: self.stats,
                state: if mode == HybridGeometry::Disabled {
                    HybridSceneState::Disabled
                } else {
                    HybridSceneState::Pending
                },
                ..Default::default()
            };
        }
    }
}

impl Renderer {
    pub fn set_hybrid_trace_requested(&mut self, enabled: bool) {
        self.set_hybrid_trace_geometry(if enabled {
            HybridGeometry::ExactTerrain
        } else {
            HybridGeometry::Disabled
        });
    }

    /// Transfer counters of the private, frame-local SSRTGI Hybrid scene only.
    pub fn hybrid_geometry_cache_stats(&self) -> HybridGeometryCacheStats {
        self.ssrtgi_provider.stats
    }

    pub fn hybrid_trace_status(&self) -> &HybridSceneState {
        &self.hybrid_scene.state
    }

    /// Submit after this frame's resource uploads. An absent, disabled or stale
    /// clipmap leaves the exact scene intact. Pending/failed *geometry* is an error,
    /// not an empty scene. No readback or allocation occurs here.
    pub fn hybrid_trace_scene(&self) -> Result<HybridScene<'_>, &HybridSceneState> {
        let b = self
            .hybrid_scene
            .bound
            .as_ref()
            .ok_or(&self.hybrid_scene.state)?;
        let clipmap = b
            .generation
            .and_then(|g| self.sdf_clipmap.matching(g, b.field_key));
        let source_key = b
            .field_key
            .map(|digest| u64::from_le_bytes(digest[..8].try_into().unwrap()));
        Ok(HybridScene {
            proxies: &b.arena,
            objects: &b.objects,
            clipmap,
            source_key,
            layout: ProxyBvhOptions::runtime(),
        })
    }
}

impl SceneProvider {
    #[cfg(test)]
    pub(crate) fn objects_for_test(&self) -> Option<&Buffer> {
        self.bound.as_ref().map(|b| &b.objects)
    }
    pub fn arena(&self) -> Option<&Buffer> {
        self.bound.as_ref().map(|b| &b.arena)
    }
    pub fn state(&self) -> &HybridSceneState {
        &self.state
    }
    pub fn resident_field(&self, generation: u64) -> Option<(&Buffer, u32)> {
        let b = self.bound.as_ref()?;
        (b.generation == Some(generation)).then_some((&b.arena, b.field_base))
    }
    /// Static camera movement does not change membership. Immutable source references
    /// let the no-GI consumer avoid hashing/repacking every instance on every update.
    pub fn proxy_key(&mut self, s: &RenderSnapshot, existing: Option<u64>) -> u64 {
        if let Some((serial, instances, meshes, geo, _)) = &self.inputs {
            if *serial == s.scene_serial
                && s.instances.shares_storage_with(instances)
                && meshes.ptr_eq(&Arc::downgrade(&s.meshes))
            {
                return existing.unwrap_or(*geo);
            }
        }
        let geo = existing.unwrap_or_else(|| super::gi_proxy_key(s));
        let ids = s
            .instances
            .iter()
            .filter(|i| i.material.base_pass && (!i.sectioned || i.section == 0))
            .fold(0xCBF29CE484222325u64, |h, i| {
                (h ^ i.object_id).wrapping_mul(0x100000001B3)
            });
        self.inputs = Some((
            s.scene_serial,
            s.instances.clone(),
            Arc::downgrade(&s.meshes),
            geo,
            ids,
        ));
        geo
    }
    pub fn requires_exact_source(&self) -> bool {
        self.mode == HybridGeometry::ExactTerrain
    }
    pub fn enabled(&self) -> bool {
        self.mode != HybridGeometry::Disabled
    }
    pub fn abort_frame(&mut self) {
        if self.enabled() {
            self.bound = None;
            self.shadow = None;
            self.key = None;
            self.state = HybridSceneState::Pending;
        }
    }

    pub fn prepare(
        &mut self,
        d: &Device,
        s: &RenderSnapshot,
        proxy_key: u64,
        terrain: &TerrainCache,
        mut frame_uploads: Option<&mut FrameUploads>,
    ) {
        if !self.enabled() {
            return;
        }
        let has_terrain = self.requires_exact_source() && terrain.has_sources();
        if has_terrain && terrain.prepared.is_none() {
            self.abort_frame();
            if !terrain.status.pending {
                self.state = HybridSceneState::Unavailable(
                    terrain
                        .status
                        .reason
                        .clone()
                        .unwrap_or_else(|| "exact terrain source unavailable".into()),
                );
            }
            return;
        }
        let generation = has_terrain.then(|| terrain.generation());
        // The legacy cache intentionally ignores object identity for analytical proxies.
        // This provider cannot reuse an old provenance buffer after ID-only edits.
        let identities = self.inputs.as_ref().expect("source inputs").4;
        let key = SceneKey {
            geometry: proxy_key,
            identities,
            source: generation.unwrap_or(0),
        };
        if self.key == Some(key) {
            return;
        }
        let field = if has_terrain {
            terrain.prepared.as_ref()
        } else {
            None
        };
        let source_key = field.map(|p| p.field.key);
        if let (Some(uploads), Some(shadow), Some(b)) = (
            frame_uploads.as_deref_mut(),
            self.shadow.as_mut(),
            self.bound.as_ref(),
        ) {
            if b.generation == generation && b.field_key == source_key {
                if let Some(changes) = shadow.plan(s, field) {
                    if shadow
                        .write(d, uploads, &b.arena, &b.objects, changes, &mut self.stats)
                        .is_ok()
                    {
                        self.key = Some(key);
                        return;
                    }
                    // If staging could not be verified, try a fresh immutable publication.
                }
            }
        }
        self.shadow = None;
        self.bound = None;
        self.key = Some(key);
        let mut ids = Vec::new();
        let mut meta = frame_uploads
            .is_some()
            .then(super::frame_data::ProxyPackingMetadata::default);
        let (words, _, _) = super::frame_data::pack_proxy_range(
            s,
            ProxyBvhOptions::runtime(),
            field,
            false,
            Some(&mut ids),
            0..s.instances.len(),
            meta.as_mut(),
            true,
        );
        let count = (words[0] + words[1]) as u32;
        assert_eq!(ids.len(), count as usize);
        let prefix = (1 + words[0] as usize + 4 * words[1] as usize + 2 * words[2] as usize) * 4;
        let payload = field.map_or(&[][..], |p| p.field.words.as_flattened());
        let bytes = (words.len() + payload.len()) as u64 * 4;
        // WGSL uses f32(+0.5) addressing for the legacy table. Beyond this,
        // truncating the scene would turn certain intersections into false misses.
        if words[3] >= 8_388_608.
            || bytes
                > d.limits()
                    .max_buffer_size
                    .min(d.limits().max_storage_buffer_binding_size as u64)
        {
            self.state =
                HybridSceneState::Unavailable("hybrid scene exceeds device/address limit".into());
            return;
        }
        if ids.is_empty() {
            ids.push([0; 2]);
        }
        let extra_usage = if frame_uploads.is_some() {
            BufferUsages::COPY_DST
        } else {
            BufferUsages::empty()
        };
        let result = checked_gpu(d, || {
            let arena = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Hybrid immutable exact geometry"),
                size: bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | extra_usage,
                mapped_at_creation: true,
            });
            {
                let mut dst = arena
                    .slice(..)
                    .get_mapped_range_mut()
                    .map_err(|e| e.to_string())?;
                let mut offset = 0;
                for data in [&words[..prefix], payload, &words[prefix..]] {
                    let src = super::f32_bytes(data);
                    dst.slice(offset..offset + src.len()).copy_from_slice(src);
                    offset += src.len();
                }
            }
            arena.unmap();
            let id_bytes: Vec<u8> = ids.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
            let objects = d.create_buffer_init(&BufferInitDescriptor {
                label: Some("Hybrid exact object IDs lo/hi"),
                contents: &id_bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | extra_usage,
            });
            Ok(BoundScene {
                arena,
                objects,
                generation,
                field_key: field.map(|p| p.field.key),
                field_base: (prefix / 4) as u32,
            })
        });
        match result {
            Ok(b) => {
                if let Some(metadata) = meta {
                    let shadow = residency::Shadow::from_full(
                        s,
                        words,
                        ids,
                        metadata,
                        std::mem::size_of_val(payload),
                    );
                    shadow.record_full(&mut self.stats);
                    self.shadow = Some(shadow);
                }
                self.state = HybridSceneState::Ready {
                    primitives: count,
                    arena_bytes: b.arena.size(),
                    provenance_bytes: b.objects.size(),
                };
                self.bound = Some(b);
            }
            Err(error) => self.state = HybridSceneState::Unavailable(error),
        }
    }
}
