//! GPU wide-BVH traversal cache. BVH2 remains the authoritative source
//! for geometry, refit, native RT, and escape-link debugging.
use super::{words, Slot};
use graphon_runtime_config::Key as RuntimeKey;
use wgpu::util::DeviceExt;

const MAGIC: u32 = 0x47525739;
const END: u32 = u32::MAX;

pub fn wide_bvh_width() -> u32 {
    static WIDTH: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *WIDTH.get_or_init(|| match RuntimeKey::RtWidth.text().as_ref() {
        "4" => 4,
        "8" => 8,
        _ => 2,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct WideTree {
    pub root: u32,
    pub nodes: u32,
}

#[derive(Clone, Copy, Debug)]
struct TreeLayout {
    root: u32,
    nodes: u32,
    map: u32,
    data: u32,
}

/// Offsets in all records are relative to the original triangle header.
pub struct WidePlan {
    width: u32,
    trees: Vec<TreeLayout>,
    header: Vec<Slot>,
    slots: u32,
}

impl WidePlan {
    pub fn new(width: u32, start: u32, trees: &[WideTree], available_slots: u64) -> Option<Self> {
        if !matches!(width, 4 | 8) {
            return None;
        }
        let mut trees = trees.to_vec();
        trees.retain(|t| t.root != END && t.nodes >= 3 && t.nodes % 2 == 1);
        trees.sort_unstable_by_key(|t| t.root);
        trees.dedup_by_key(|t| t.root);
        if trees.is_empty() {
            return None;
        }
        let count = u32::try_from(trees.len()).ok()?;
        let mut cursor = start.checked_add(1)?.checked_add(count)?;
        let mut layouts = Vec::with_capacity(trees.len());
        for tree in trees {
            let map = cursor;
            cursor = cursor.checked_add(tree.nodes.div_ceil(4))?;
            let data = cursor;
            // Each record uses ceil((1 + 3*k)/4) <= k slots for k>=2.
            // Sum of wide child counts <= original binary edges (N-1).
            cursor = cursor.checked_add(tree.nodes - 1)?;
            layouts.push(TreeLayout {
                root: tree.root,
                nodes: tree.nodes,
                map,
                data,
            });
        }
        let slots = cursor - start;
        if u64::from(slots) > available_slots {
            return None;
        }
        let mut header = Vec::with_capacity(count as usize + 1);
        header.push(words(MAGIC, width, count, slots));
        for t in &layouts {
            header.push(words(t.root, t.nodes, t.map, t.data));
        }
        Some(Self {
            width,
            trees: layouts,
            header,
            slots,
        })
    }

    pub fn header(&self) -> &[Slot] {
        &self.header
    }

    pub fn slots(&self) -> u32 {
        self.slots
    }

    pub fn width(&self) -> u32 {
        self.width
    }
}

pub struct WideBuilder {
    pipeline: wgpu::ComputePipeline,
}

impl WideBuilder {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quantized wide BVH conversion"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../shaders/triangle_wide_build.wgsl").into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("quantized wide BVH conversion"),
            layout: None,
            module: &module,
            entry_point: Some("convert_wide"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { pipeline }
    }

    /// Convert finalized BVH2 bounds. No CPU readback. Separate per-tree
    /// atomic cursors compact variable-size records inside bounded regions.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        base: u32,
        plan: &WidePlan,
    ) {
        for t in &plan.trees {
            let params = [base, t.root, t.nodes, plan.width, t.map, t.data, 0, 0];
            let bytes: Vec<_> = params.iter().flat_map(|x| x.to_ne_bytes()).collect();
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("wide BVH conversion parameters"),
                contents: &bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let cursor = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("wide BVH compact cursor"),
                contents: &[0; 4],
                usage: wgpu::BufferUsages::STORAGE,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("wide BVH conversion resources"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: arena.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: cursor.as_entire_binding(),
                    },
                ],
            });
            let groups = t.nodes.div_ceil(256);
            let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_bvh_shader_validation() {
        let convert = include_str!("../../../../shaders/triangle_wide_build.wgsl");
        let query = concat!(
            "@group(0) @binding(0) var<storage, read> proxies: array<vec4f>;\n",
            include_str!("../../../../shaders/triangle_intersect.wgsl"),
            "\n",
            include_str!("../../../../shaders/triangle_wide_query.wgsl")
        );
        for source in [convert, query] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
    }

    #[test]
    fn wide_bvh_layout_is_bounded_and_sorted() {
        let trees = [
            WideTree { root: 40, nodes: 7 },
            WideTree { root: 1, nodes: 3 },
            WideTree { root: 80, nodes: 1 },
        ];
        let plan = WidePlan::new(8, 100, &trees, 100).unwrap();
        assert_eq!(plan.header[0].map(f32::to_bits), [MAGIC, 8, 2, 14]);
        assert_eq!(plan.header[1].map(f32::to_bits), [1, 3, 103, 104]);
        assert_eq!(plan.header[2].map(f32::to_bits), [40, 7, 106, 108]);
        assert_eq!(plan.slots(), 14);
        assert!(WidePlan::new(4, 100, &trees, 13).is_none());
        assert!(WidePlan::new(2, 100, &trees, 100).is_none());
        assert!(WidePlan::new(8, u32::MAX - 2, &trees, 100).is_none());
    }
}
