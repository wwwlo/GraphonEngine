//! Separate copy of the SSR dispatch arguments. They are storage in the
//! producer passes and are never bound as storage in the indirect consumer.
use super::{frame_init::pipeline_layout, shader};
use wgpu::*;

pub(crate) const IMAGE_WORKGROUP: u32 = 8;
const TRACE_WORKGROUP: u64 = 64;
const PREFERRED_ROW_GROUPS: u64 = 256;
const DISPATCH_BYTES: u64 = 12;

pub(crate) struct SsrMissDispatch {
    layout: BindGroupLayout,
    pub(crate) group: BindGroup,
    pub(crate) args: Option<Buffer>,
    pub(crate) zero: ComputePipeline,
    pub(crate) compact: ComputePipeline,
}

fn dispatch_limits(limits: &Limits) -> (u32, u32) {
    // Limit the padding to a small row on ordinary adapters. If a legal
    // storage binding needs more rows than the device allows, widen the row.
    let axis = u64::from(limits.max_compute_workgroups_per_dimension).max(1);
    let binding_pixels =
        (u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size) / 4)
            .saturating_sub(1);
    let texture_pixels = u64::from(limits.max_texture_dimension_2d).pow(2);
    let required = binding_pixels.min(texture_pixels).div_ceil(TRACE_WORKGROUP);
    let row = PREFERRED_ROW_GROUPS.max(required.div_ceil(axis)).min(axis);
    let max_items = row
        .saturating_mul(axis)
        .saturating_mul(TRACE_WORKGROUP)
        .min(u64::from(u32::MAX));
    (row as u32, max_items as u32)
}

impl SsrMissDispatch {
    pub(crate) fn new(device: &Device, mask: &TextureView, list: &Buffer, indirect: bool) -> Self {
        let rw = |binding, size| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(size),
            },
            count: None,
        };
        let mut entries = vec![
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            rw(1, 4),
        ];
        let args = indirect.then(|| {
            entries.push(rw(2, DISPATCH_BYTES));
            let usage = BufferUsages::STORAGE | BufferUsages::INDIRECT;
            #[cfg(test)]
            let usage = usage | BufferUsages::COPY_SRC;
            device.create_buffer(&BufferDescriptor {
                label: Some("ssr fallback dispatch args"),
                size: DISPATCH_BYTES,
                usage,
                mapped_at_creation: false,
            })
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("ssr miss producers"),
            entries: &entries,
        });
        let group = Self::bind(device, &layout, mask, list, args.as_ref());
        let source = shader(
            device,
            "ssr miss dispatch",
            include_str!("../../../../shaders/ssr_miss_dispatch.wgsl"),
        );
        let producer_layout = pipeline_layout(device, &[Some(&layout)]);
        let (row, cap) = dispatch_limits(&device.limits());
        let make_pipeline = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&producer_layout),
                module: &source,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions {
                    constants: &[
                        ("DISPATCH_ROW_GROUPS", f64::from(row)),
                        ("DISPATCH_MAX_ITEMS", f64::from(cap)),
                    ],
                    ..Default::default()
                },
                cache: None,
            })
        };
        let (zero, compact) = if indirect {
            (make_pipeline("cs_zero"), make_pipeline("cs_compact"))
        } else {
            (
                make_pipeline("cs_zero_direct"),
                make_pipeline("cs_compact_direct"),
            )
        };
        Self {
            layout,
            group,
            args,
            zero,
            compact,
        }
    }

    pub(crate) fn rebind(&mut self, device: &Device, mask: &TextureView, list: &Buffer) {
        self.group = Self::bind(device, &self.layout, mask, list, self.args.as_ref());
    }

    fn bind(
        device: &Device,
        layout: &BindGroupLayout,
        mask: &TextureView,
        list: &Buffer,
        args: Option<&Buffer>,
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(mask),
            },
            BindGroupEntry {
                binding: 1,
                resource: list.as_entire_binding(),
            },
        ];
        if let Some(args) = args {
            entries.push(BindGroupEntry {
                binding: 2,
                resource: args.as_entire_binding(),
            });
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr miss producers"),
            layout,
            entries: &entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_lists_fit_two_dispatch_axes() {
        let base = Limits::default();
        for axis in [512, 16_384, 65_535] {
            let limits = Limits {
                max_compute_workgroups_per_dimension: axis,
                ..base.clone()
            };
            let (row, cap) = dispatch_limits(&limits);
            assert!((1..=axis).contains(&row));
            assert!(
                u64::from(cap)
                    .div_ceil(TRACE_WORKGROUP)
                    .div_ceil(u64::from(row))
                    <= u64::from(axis)
            );
            if axis >= 16_384 {
                assert_eq!(row, PREFERRED_ROW_GROUPS as u32);
                assert!(cap > 65_535 * 64);
            }
        }
    }
}
#[cfg(test)]
#[path = "ssr_miss_dispatch_gpu_test.rs"]
mod gpu_test;
