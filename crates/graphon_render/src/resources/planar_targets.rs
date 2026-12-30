//! Exact-resolution planar capture targets, with a single portable array binding.
//! Each mip is rendered at its own native extent before publication. Padding in
//! a larger array layer is never sampled (receivers clamp per mip in texel space).
use super::*;

type Size = (u32, u32);
type Slots = [Option<Size>; 4];

pub(super) const NO_DEBUG_SLOT: usize = usize::MAX;

const PLANAR_TARGET_BUDGET: u64 = 256 << 20;

/// Nominal bytes in live GPU resources, not adapter heap usage or CPU allocations.
/// The published legacy view and inactive frame/cluster aliases own no extra memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanarMemoryStats {
    pub capture_bytes: u64,
    pub publication_bytes: u64,
    pub atlas_bytes: u64,
    pub buffer_bytes: u64,
    pub dummy_bytes: u64,
}

impl PlanarMemoryStats {
    pub fn total_bytes(&self) -> u64 {
        self.capture_bytes
            + self.publication_bytes
            + self.atlas_bytes
            + self.buffer_bytes
            + self.dummy_bytes
    }
}

pub(super) fn make_shadow_atlas(device: &Device, resident: bool) -> Texture {
    let edge = if resident {
        PLANAR_SHADOW_ATLAS_SIZE
    } else {
        1
    };
    device.create_texture(&TextureDescriptor {
        label: Some("planar shadow atlas"),
        size: Extent3d {
            width: edge,
            height: edge,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: gbuffer_spec::DEPTH_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

pub(super) fn sample_array_view(texture: &Texture) -> TextureView {
    texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    })
}

pub(crate) struct PlaneTarget {
    size: Size,
    color: Texture,
    mips: Vec<TextureView>,
    depth: TextureView,
    scene_view: TextureView,
    mip_groups: Vec<BindGroup>,
    copy_group: BindGroup,
    glass_group: BindGroup,
}

pub(crate) struct PlanarTargetRef<'a> {
    pub size: Size,
    pub color: &'a Texture,
    pub mips: &'a [TextureView],
    pub depth: &'a TextureView,
    pub scene_view: &'a TextureView,
    pub mip_groups: &'a [BindGroup],
    pub copy_group: &'a BindGroup,
    pub glass_group: &'a BindGroup,
}

impl PlaneTarget {
    fn new(frame: &FrameResources, device: &Device, size: Size) -> Self {
        let (color, _, mips) = render_targets::rt_texture_mips(
            device,
            "planar capture",
            REFLECTION_CAPTURE_FORMAT,
            size,
            TextureUsages::COPY_SRC,
        );
        let attachment = |label, format| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some(label),
                    size: Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let depth = attachment("planar capture depth", gbuffer_spec::DEPTH_FORMAT);
        let scene_view = attachment("planar capture scene", REFLECTION_CAPTURE_FORMAT);
        let (mip_groups, copy_group, glass_group) =
            frame.planar_local_groups(device, &mips, &scene_view, &depth);
        Self {
            size,
            color,
            mips,
            depth,
            scene_view,
            mip_groups,
            copy_group,
            glass_group,
        }
    }

    fn as_ref(&self) -> PlanarTargetRef<'_> {
        PlanarTargetRef {
            size: self.size,
            color: &self.color,
            mips: &self.mips,
            depth: &self.depth,
            scene_view: &self.scene_view,
            mip_groups: &self.mip_groups,
            copy_group: &self.copy_group,
            glass_group: &self.glass_group,
        }
    }
}

/// Exactly the legacy rt_texture_mips chain, including NPOT and a 1px axis.
fn mip_count((w, h): Size) -> u32 {
    (u32::BITS - (w.min(h).max(1) - 1).leading_zeros()).max(1)
}

fn array_extent(slots: Slots) -> (Size, u32) {
    slots
        .into_iter()
        .enumerate()
        .fold(((1, 1), 1), |((w, h), layers), (i, slot)| {
            slot.map_or(((w, h), layers), |(sw, sh)| {
                ((w.max(sw), h.max(sh)), i as u32 + 1)
            })
        })
}

fn color_bytes(size: Size) -> u64 {
    (0..mip_count(size)).fold(0u64, |sum, l| {
        sum.saturating_add(
            u64::from((size.0 >> l).max(1))
                .saturating_mul(u64::from((size.1 >> l).max(1)))
                .saturating_mul(8),
        )
    })
}

/// Resident RGBA16F mip chains + per-target depth/scene copy + published array.
/// The legacy shared shadow atlas/cluster storage do not grow with plane count.
fn target_bytes(slots: Slots) -> u64 {
    let (max, layers) = array_extent(slots);
    let array_bytes = if layers > 1 {
        color_bytes(max).saturating_mul(layers.into())
    } else {
        0
    };
    slots.into_iter().flatten().fold(array_bytes, |total, s| {
        total.saturating_add(color_bytes(s)).saturating_add(
            u64::from(s.0)
                .saturating_mul(u64::from(s.1))
                .saturating_mul(12),
        )
    })
}

impl FrameResources {
    pub fn planar_memory_stats(&self) -> PlanarMemoryStats {
        fn capture(size: Size) -> u64 {
            color_bytes(size) + u64::from(size.0) * u64::from(size.1) * 12
        }
        let texels = |t: &Texture| u64::from(t.width()) * u64::from(t.height());
        let scratch_bytes = if self.planar_scratch_resident {
            self.planar_cluster_buffer.size() + self.planar_frame_buffer.size()
        } else {
            0
        };
        PlanarMemoryStats {
            capture_bytes: capture(self.planar_size)
                + self
                    .planar_extra_targets
                    .iter()
                    .flatten()
                    .map(|t| capture(t.size))
                    .sum::<u64>(),
            publication_bytes: self.planar_output_array.as_ref().map_or(0, |t| {
                color_bytes((t.width(), t.height())) * u64::from(t.depth_or_array_layers())
            }),
            atlas_bytes: texels(&self.planar_shadow_atlas) * 4,
            buffer_bytes: self.planar_params_buffer.size()
                + self.planar_zero_params_buffer.size()
                + self.planar_shadow_vp_buffer.size()
                + self.planar_shadow_args.size()
                + self.planar_shadow_list.size()
                + self.planar_shadow_sel.size()
                + self
                    .planar_slot_upload
                    .iter()
                    .flatten()
                    .map(Buffer::size)
                    .sum::<u64>()
                + scratch_bytes
                + self
                    .planar_cull
                    .as_ref()
                    .map_or(0, |cull| cull.allocated_bytes()),
            dummy_bytes: texels(&self.planar_white_tex) * 4 + texels(&self.planar_debug_black) * 8,
        }
    }

    fn set_planar_scratch_residency(&mut self, device: &Device, resident: bool) {
        if self.planar_scratch_resident == resident {
            return;
        }
        self.planar_scratch_resident = resident;
        self.planar_clusters_had_lights = false;
        self.planar_clear_clusters = false;
        if resident {
            self.planar_frame_buffer =
                uniform_buffer(device, "planar frame uniform", FRAME_UNIFORM_SIZE);
            self.planar_cluster_buffer = device.create_buffer(&BufferDescriptor {
                label: Some("planar light clusters"),
                size: CLUSTER_BUFFER_SIZE,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else {
            // Keep shared bind layouts valid. No mirror upload/dispatch is allowed without a resident target.
            self.planar_frame_buffer = self.frame_buffer.clone();
            self.planar_cluster_buffer = self.cluster_buffer.clone();
            self.planar_slot_upload.fill(None);
        }
        self.planar_frame_group = Self::build_frame_group(
            &self.cloud_shadow_view,
            device,
            &self.bgl_frame,
            &self.planar_frame_buffer,
            &self.lights_buffer,
            &self.planar_cluster_buffer,
            &self.material_sampler,
            &self.post_params_buffer,
            &self.material_sampler_clamp,
            &self.gpu_texture_descriptors,
        );
    }

    pub(super) fn rebind_planar_fwd_light(&mut self, device: &Device) {
        self.planar_fwd_group = Self::build_planar_fwd_group(
            device,
            &self.bgl_forward_light,
            &self.linear_sampler,
            &self.comparison_sampler,
            &self.planar_white_view,
            &self.point_shadow_atlas_view,
            &self.planar_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.env_spec_view,
            &self.brdf_lut_view,
            "planar fwd light group",
        );
    }

    /// Keep a full-size mini-CSM only while any admitted plane needs shadows.
    /// This scratch transition does not invalidate already published reflection images.
    pub(crate) fn ensure_planar_shadow_residency(&mut self, device: &Device, needed: bool) {
        if (self.planar_shadow_atlas.width() > 1) != needed {
            self.planar_shadow_atlas = make_shadow_atlas(device, needed);
            self.planar_shadow_atlas_view =
                self.planar_shadow_atlas.create_view(&Default::default());
            self.rebind_planar_fwd_light(device);
        }
        self.set_planar_shadow_capacity(device, if needed { self.cull_capacity.max(1) } else { 1 });
    }

    /// Input dimensions already come from the validated viewport and a scale <= 1.
    /// Keep a larger legacy-only capture intact; reject excess explicit planes
    /// in reverse slot order instead of silently rescaling or aliasing them.
    pub(crate) fn admitted_planar_slots(mut requested: Slots) -> Slots {
        for size in &mut requested {
            if matches!(size, Some((0, _) | (_, 0))) {
                *size = None;
            }
        }
        for slot in (1..requested.len()).rev() {
            if target_bytes(requested) <= PLANAR_TARGET_BUDGET {
                break;
            }
            requested[slot] = None;
        }
        requested
    }

    pub(crate) fn ensure_planar_slots(&mut self, device: &Device, requested: Slots) -> bool {
        let admitted = Self::admitted_planar_slots(requested);
        self.set_planar_scratch_residency(device, admitted.iter().any(Option::is_some));
        let debug_slot = admitted
            .iter()
            .position(Option::is_some)
            .unwrap_or(NO_DEBUG_SLOT);
        let legacy = admitted[0].unwrap_or((1, 1));
        if self.planar_target_layout == admitted {
            return false;
        }
        self.planar_target_layout = admitted;
        self.resize_legacy_planar_target(device, legacy);
        for (i, size) in admitted[1..].iter().copied().enumerate() {
            if self.planar_extra_targets[i].as_ref().map(|t| t.size) != size {
                self.planar_extra_targets[i] = size.map(|s| PlaneTarget::new(self, device, s));
            }
        }
        let (max, layers) = array_extent(admitted);
        self.planar_output_array = (layers > 1).then(|| {
            device.create_texture(&TextureDescriptor {
                label: Some("planar published array"),
                size: Extent3d {
                    width: max.0,
                    height: max.1,
                    depth_or_array_layers: layers,
                },
                mip_level_count: mip_count(max),
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: REFLECTION_CAPTURE_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_DST
                    | TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        });
        self.planar_publication_generation = self.planar_publication_generation.wrapping_add(1);
        self.planar_debug_slot = debug_slot;
        self.planar_reflect_view = self.planar_debug_texture().create_view(&Default::default());
        self.planar_sample_view = sample_array_view(
            self.planar_output_array
                .as_ref()
                .unwrap_or(&self.planar_reflect_tex),
        );
        self.rebuild_geometry_sg_group(device);
        self.rebuild_rt_groups(device);
        true
    }

    pub(crate) fn planar_debug_texture(&self) -> &Texture {
        if self.planar_debug_slot == NO_DEBUG_SLOT {
            &self.planar_debug_black
        } else {
            self.planar_target(self.planar_debug_slot).color
        }
    }

    /// The debug compositor samples a direct D2 view, not the material validity table.
    /// Never expose another owner's stale layer while the capture budget defers publication.
    pub(crate) fn set_planar_debug_validity(&mut self, device: &Device, valid: [bool; 4]) {
        let next = valid
            .iter()
            .enumerate()
            .position(|(slot, &ok)| ok && self.planar_target_layout[slot].is_some())
            .unwrap_or(NO_DEBUG_SLOT);
        if self.planar_debug_slot != next {
            self.planar_debug_slot = next;
            self.planar_reflect_view = self.planar_debug_texture().create_view(&Default::default());
            self.rebuild_rt_groups(device);
        }
    }

    pub fn ensure_planar_size(&mut self, device: &Device, size: Size) -> bool {
        self.ensure_planar_slots(device, [Some(size), None, None, None])
    }

    pub(crate) fn planar_target(&self, slot: usize) -> PlanarTargetRef<'_> {
        if slot != 0 {
            return self.planar_extra_targets[slot - 1]
                .as_ref()
                .expect("only admitted slots are rendered")
                .as_ref();
        }
        PlanarTargetRef {
            size: self.planar_size,
            color: &self.planar_reflect_tex,
            mips: &self.planar_reflect_mips,
            depth: &self.planar_reflect_depth,
            scene_view: &self.planar_scene_view,
            mip_groups: &self.planar_reflect_mip_groups,
            copy_group: &self.planar_copy_group,
            glass_group: &self.planar_glass_group,
        }
    }

    pub(crate) fn publish_planar_slot(&self, encoder: &mut wgpu::CommandEncoder, slot: usize) {
        let Some(output) = self.planar_output_array.as_ref() else {
            return;
        };
        let t = self.planar_target(slot);
        for level in 0..t.color.mip_level_count() {
            let extent = Extent3d {
                width: (t.size.0 >> level).max(1),
                height: (t.size.1 >> level).max(1),
                depth_or_array_layers: 1,
            };
            encoder.copy_texture_to_texture(
                TexelCopyTextureInfo {
                    texture: t.color,
                    mip_level: level,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyTextureInfo {
                    texture: output,
                    mip_level: level,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: slot as u32,
                    },
                    aspect: TextureAspect::All,
                },
                extent,
            );
        }
    }

    fn planar_local_groups(
        &self,
        device: &Device,
        mips: &[TextureView],
        scene: &TextureView,
        depth: &TextureView,
    ) -> (Vec<BindGroup>, BindGroup, BindGroup) {
        (
            Self::build_planar_mip_groups(
                device,
                &self.bgl_blit,
                &self.linear_sampler,
                &self.rt.overlay,
                &self.rt.ui_overlay,
                mips,
            ),
            Self::build_planar_copy_group(
                device,
                &self.bgl_blit,
                &mips[0],
                &self.linear_sampler,
                &self.rt.overlay,
                &self.rt.ui_overlay,
            ),
            Self::build_planar_glass_group(
                device,
                &self.bgl_glass,
                &self.instances_buffer,
                &self.cull_buffer,
                scene,
                depth,
                &self.linear_sampler,
                &self.planar_zero_params_buffer,
                &self.planar_white_array,
                self.sky_env_binding(),
            ),
        )
    }

    pub(super) fn rebind_planar_capture_groups(&mut self, device: &Device) {
        (
            self.planar_reflect_mip_groups,
            self.planar_copy_group,
            self.planar_glass_group,
        ) = self.planar_local_groups(
            device,
            &self.planar_reflect_mips,
            &self.planar_scene_view,
            &self.planar_reflect_depth,
        );
        for i in 0..self.planar_extra_targets.len() {
            if let Some(t) = self.planar_extra_targets[i].as_ref() {
                let groups = self.planar_local_groups(device, &t.mips, &t.scene_view, &t.depth);
                let t = self.planar_extra_targets[i].as_mut().unwrap();
                (t.mip_groups, t.copy_group, t.glass_group) = groups;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_npot_targets_array_and_layer_budget() {
        let requested = [Some((997, 553)), Some((329, 183)), None, Some((777, 431))];
        assert_eq!(array_extent(requested), ((997, 553), 4));
        assert_eq!(FrameResources::admitted_planar_slots(requested), requested);
        for (w, h) in requested.into_iter().flatten() {
            for l in 0..mip_count((w, h)) {
                assert!(
                    (w >> l).max(1) <= (997u32 >> l).max(1)
                        && (h >> l).max(1) <= (553u32 >> l).max(1)
                );
            }
        }
        let large = Some((3840, 2160));
        assert_eq!(
            FrameResources::admitted_planar_slots([large; 4]),
            [large, None, None, None]
        );
        assert_eq!(
            FrameResources::admitted_planar_slots([Some((8192, 8192)), large, None, None]),
            [Some((8192, 8192)), None, None, None]
        );
    }
}
