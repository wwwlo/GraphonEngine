use crate::{
    bvh,
    field::{texture, AtlasLayout},
    gi::validate_materials,
    sparse, GiSdf, GpuSdf, SdfMesh, MESH_TO_SDF,
};
use bytemuck::{Pod, Zeroable};
use std::sync::OnceLock;
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BakeParams {
    min: [f32; 4],
    voxel: [f32; 4],
    resolution: u32,
    triangles: u32,
    signed: u32,
    atlas_bricks: u32,
}
struct Inputs {
    params: wgpu::Buffer,
    triangles: wgpu::Buffer,
    nodes: wgpu::Buffer,
    pages: wgpu::Buffer,
    layout: AtlasLayout,
}
fn upload(
    device: &wgpu::Device,
    label: &str,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage,
    })
}
fn check_storage(device: &wgpu::Device, bytes: u64) -> Result<(), String> {
    let lim = device.limits();
    if bytes == 0
        || bytes > u64::from(lim.max_storage_buffer_binding_size)
        || bytes > lim.max_buffer_size
    {
        Err(format!(
            "SDF storage allocation {bytes} exceeds device limits"
        ))
    } else {
        Ok(())
    }
}
fn inputs(device: &wgpu::Device, mesh: &SdfMesh, texel_bytes: u32) -> Result<Inputs, String> {
    mesh.check_key()?;
    let hierarchy = bvh::build(mesh)?;
    let n = mesh.resolution.size();
    let plan = sparse::plan(
        mesh,
        &hierarchy,
        device.limits().max_texture_dimension_3d,
        texel_bytes,
    );
    let physical = plan.as_ref().map_or(n, |p| p.atlas_resolution);
    if physical > device.limits().max_texture_dimension_3d
        || physical.div_ceil(4) > device.limits().max_compute_workgroups_per_dimension
    {
        return Err("SDF bake exceeds GPU dimensions".into());
    }
    let params = BakeParams {
        min: mesh.bounds.min.extend(0.).to_array(),
        voxel: ((mesh.bounds.max - mesh.bounds.min) / n as f32)
            .extend(0.)
            .to_array(),
        resolution: n,
        triangles: (mesh.triangles.len() / 3) as u32,
        signed: mesh.signed.into(),
        atlas_bricks: plan.as_ref().map_or(0, |p| p.atlas_bricks),
    };
    let tri_bytes = bytemuck::cast_slice(&hierarchy.triangles);
    let node_bytes = bytemuck::cast_slice(&hierarchy.nodes);
    check_storage(device, tri_bytes.len() as u64)?;
    check_storage(device, node_bytes.len() as u64)?;
    let page_list = plan
        .as_ref()
        .map_or(&[0u32][..], |p| &p.page_to_virtual[..]);
    let pages = upload(
        device,
        "SDF reverse page map",
        bytemuck::cast_slice(page_list),
        wgpu::BufferUsages::STORAGE,
    );
    Ok(Inputs {
        params: upload(
            device,
            "SDF bake params",
            bytemuck::bytes_of(&params),
            wgpu::BufferUsages::UNIFORM,
        ),
        triangles: upload(
            device,
            "SDF source triangles",
            tri_bytes,
            wgpu::BufferUsages::STORAGE,
        ),
        nodes: upload(device, "SDF BVH", node_bytes, wgpu::BufferUsages::STORAGE),
        pages,
        layout: AtlasLayout::from_plan(device, n, plan),
    })
}
fn bind_buffer(binding: u32, buf: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buf.as_entire_binding(),
    }
}
impl Inputs {
    fn bindings(&self) -> Vec<wgpu::BindGroupEntry<'_>> {
        vec![
            bind_buffer(0, &self.params),
            bind_buffer(1, &self.triangles),
            bind_buffer(3, &self.nodes),
            bind_buffer(4, &self.pages),
        ]
    }
}
fn encode(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipe: &wgpu::ComputePipeline,
    entries: &[wgpu::BindGroupEntry],
    groups: [u32; 3],
) {
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("local SDF bake"),
        layout: &pipe.get_bind_group_layout(0),
        entries,
    });
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, &group, &[]);
    pass.dispatch_workgroups(groups[0], groups[1], groups[2]);
}
fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}
/// Single-device baker; the optional GI paths do not raise physics' device requirements.
pub struct SdfBaker {
    shader: wgpu::ShaderModule,
    physics: wgpu::ComputePipeline,
    gi: OnceLock<wgpu::ComputePipeline>,
    gi_material: OnceLock<wgpu::ComputePipeline>,
}
impl SdfBaker {
    pub async fn new(device: &wgpu::Device) -> Result<Self, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh SDF baker"),
            source: wgpu::ShaderSource::Wgsl(MESH_TO_SDF.into()),
        });
        let physics = pipeline(device, &shader, "bake_mesh_sdf");
        if let Some(err) = scope.pop().await {
            return Err(err.to_string());
        }
        Ok(Self {
            shader,
            physics,
            gi: OnceLock::new(),
            gi_material: OnceLock::new(),
        })
    }
    pub fn bake(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
    ) -> Result<GpuSdf, String> {
        let input = inputs(device, mesh, 8)?;
        let n = input.layout.physical_resolution;
        let texture = texture(device, n, wgpu::TextureFormat::Rgba16Float, true)?;
        let view = texture.create_view(&Default::default());
        let mut entries = input.bindings();
        entries.push(wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(&view),
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encode(
            device,
            &mut encoder,
            &self.physics,
            &entries,
            [n.div_ceil(4); 3],
        );
        queue.submit([encoder.finish()]);
        Ok(GpuSdf {
            texture,
            bounds: mesh.bounds,
            resolution: mesh.resolution,
            signed: mesh.signed,
            key: mesh.key,
            layout: input.layout,
        })
    }
    /// Bakes directly into a packed pair of fp16 samples per u32. A single GPU copy
    /// fills an actual R16Float 3D texture; no rgba intermediate or CPU conversion.
    /// This path works without R16Float storage-texture or shader-f16 features.
    pub fn bake_gi(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
        materials: Option<&[u32]>,
    ) -> Result<GiSdf, String> {
        validate_materials(mesh, materials)?;
        let material_enabled = materials.is_some();
        let storage_bindings = if material_enabled { 5 } else { 4 };
        if device.limits().max_storage_buffers_per_shader_stage < storage_bindings {
            return Err("insufficient compute storage bindings for GI SDF".into());
        }
        let input = inputs(device, mesh, if material_enabled { 6 } else { 2 })?;
        let n = input.layout.physical_resolution;
        let row = (n * 2).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let bytes = u64::from(row) * u64::from(n).pow(2);
        check_storage(device, bytes)?;
        let packed = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF transient packed R16 rows"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let distance = texture(device, n, wgpu::TextureFormat::R16Float, false)?;
        let material_texture = materials
            .map(|_| texture(device, n, wgpu::TextureFormat::R32Uint, true))
            .transpose()?;
        let material_view = material_texture
            .as_ref()
            .map(|t| t.create_view(&Default::default()));
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut entries = input.bindings();
        entries.push(bind_buffer(5, &packed));
        let source_ids;
        let pipe = if let (Some(ids), Some(view)) = (materials, material_view.as_ref()) {
            check_storage(device, ids.len() as u64 * 4)?;
            source_ids = upload(
                device,
                "SDF source material IDs",
                bytemuck::cast_slice(ids),
                wgpu::BufferUsages::STORAGE,
            );
            entries.push(bind_buffer(6, &source_ids));
            entries.push(wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(view),
            });
            self.gi_material
                .get_or_init(|| pipeline(device, &self.shader, "bake_gi_material"))
        } else {
            self.gi
                .get_or_init(|| pipeline(device, &self.shader, "bake_gi"))
        };
        encode(
            device,
            &mut encoder,
            pipe,
            &entries,
            [n.div_ceil(8), n.div_ceil(4), n.div_ceil(4)],
        );
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &packed,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(n),
                },
            },
            distance.as_image_copy(),
            wgpu::Extent3d {
                width: n,
                height: n,
                depth_or_array_layers: n,
            },
        );
        queue.submit([encoder.finish()]);
        Ok(GiSdf {
            distance,
            materials: material_texture,
            bounds: mesh.bounds,
            resolution: mesh.resolution,
            signed: mesh.signed,
            geometry_key: mesh.key,
            layout: input.layout,
        })
    }
}
