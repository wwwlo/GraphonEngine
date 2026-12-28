//! GPU-owned local segment and flat-face radiance cache for RGB Proxy fallback.
use wgpu::*;

const CELL_BYTES: u64 = 96;
const HEADER_BYTES: u64 = 16;
struct Update {
    terrain: bool,
    pipeline: ComputePipeline,
    frame: BindGroup,
    scene: BindGroup,
    proxy: Buffer,
}
pub(crate) struct WorldCascade {
    pub(crate) terrain_program: bool,
    pub(crate) table: Buffer,
    pub(crate) header: [u32; 4],
    key: Option<u64>,
    update: Option<Update>,
}

fn table(device: &Device, cells: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("SSRTGI world cells"),
        size: HEADER_BYTES + CELL_BYTES * cells,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(super) fn bind(
    device: &Device,
    pipeline: &ComputePipeline,
    group: u32,
    buffers: &[(u32, &Buffer)],
) -> BindGroup {
    let entries: Vec<_> = buffers
        .iter()
        .map(|(binding, buf)| BindGroupEntry {
            binding: *binding,
            resource: buf.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("SSRTGI world update"),
        layout: &pipeline.get_bind_group_layout(group),
        entries: &entries,
    })
}

impl WorldCascade {
    /// Force the next enabled frame to rebuild its legacy visibility epoch.
    pub(crate) fn invalidate_scene(&mut self) {
        self.key = None;
    }

    pub(crate) fn new(device: &Device) -> Self {
        Self {
            terrain_program: false,
            table: table(device, 1),
            header: [0; 4],
            key: None,
            update: None,
        }
    }

    /// Returns true only if the read-only GI bind groups need a replacement buffer.
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        key: u64,
        frame: u64,
        proxy: &Buffer,
        uniform: &Buffer,
    ) -> bool {
        let rollover = self.key != Some(key) && self.header[0] == u32::MAX;
        let allocate = self
            .update
            .as_ref()
            .is_none_or(|u| u.terrain != self.terrain_program)
            || rollover;
        if allocate {
            self.table = table(device, 4096);
            let shader = super::shader_for_terrain(
                device,
                "SSRTGI world update",
                include_str!("../../../../shaders/world_cascade_update.wgsl"),
                self.terrain_program,
            );
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("SSRTGI world update"),
                layout: None,
                module: &shader,
                entry_point: Some("update_ws"),
                compilation_options: Default::default(),
                cache: None,
            });
            let frame = bind(device, &pipeline, 0, &[(0, uniform)]);
            let scene = bind(device, &pipeline, 1, &[(9, proxy), (13, &self.table)]);
            self.update = Some(Update {
                terrain: self.terrain_program,
                pipeline,
                frame,
                scene,
                proxy: proxy.clone(),
            });
        } else if let Some(update) = self.update.as_mut().filter(|u| &u.proxy != proxy) {
            update.scene = bind(
                device,
                &update.pipeline,
                1,
                &[(9, proxy), (13, &self.table)],
            );
            update.proxy = proxy.clone();
        }
        if self.key != Some(key) {
            self.header[0] = self.header[0].wrapping_add(1).max(1);
            self.key = Some(key);
        }
        self.header[1] = frame as u32 & 15;
        allocate
    }

    pub(crate) fn update(
        &self,
        encoder: &mut CommandEncoder,
        timestamp_writes: Option<ComputePassTimestampWrites<'_>>,
    ) {
        if let Some(update) = &self.update {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi world cascade update"),
                timestamp_writes,
                ..Default::default()
            });
            pass.set_pipeline(&update.pipeline);
            pass.set_bind_group(0, &update.frame, &[]);
            pass.set_bind_group(1, &update.scene, &[]);
            pass.dispatch_workgroups(4, 1, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn world_cascade_storage_layout_matches_shader() {
        let src = super::super::resolve_imports(include_str!(
            "../../../../shaders/world_cascade_update.wgsl"
        ));
        let module = naga::front::wgsl::parse_str(&src).expect("world update module");
        let table = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("WsTable"))
            .unwrap()
            .1;
        let naga::TypeInner::Struct { members, .. } = &table.inner else {
            panic!("expected table");
        };
        assert_eq!(u64::from(members[1].offset), HEADER_BYTES);
        let naga::TypeInner::Array { stride, .. } = module.types[members[1].ty].inner else {
            panic!("expected cells");
        };
        assert_eq!(u64::from(stride), CELL_BYTES);
    }
}
