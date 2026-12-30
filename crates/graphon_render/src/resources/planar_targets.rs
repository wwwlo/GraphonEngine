//! Exact-resolution planar capture targets, with a single portable array binding.
//! Each mip is rendered at its own native extent before publication. Padding in
//! a larger array layer is never sampled (receivers clamp per mip in texel space).
use super::*;

type Size = (u32, u32);
type Slots = [Option<Size>; 4];

const PLANAR_TARGET_BUDGET: u64 = 256 << 20;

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
        let debug_slot = admitted.iter().position(Option::is_some).unwrap_or(0);
        let legacy = admitted[0].unwrap_or((1, 1));
        if self.planar_debug_slot == debug_slot
            && self.planar_size == legacy
            && (1..4)
                .all(|s| self.planar_extra_targets[s - 1].as_ref().map(|t| t.size) == admitted[s])
        {
            return false;
        }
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
        self.planar_debug_slot = debug_slot;
        self.planar_reflect_view = self
            .planar_target(debug_slot)
            .color
            .create_view(&Default::default());
        self.planar_sample_view = sample_array_view(
            self.planar_output_array
                .as_ref()
                .unwrap_or(&self.planar_reflect_tex),
        );
        self.rebuild_geometry_sg_group(device);
        self.rebuild_rt_groups(device);
        true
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
