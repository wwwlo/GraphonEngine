use super::{schedule, sparse, upload, ClipmapSource, SparseStats};
use wgpu::{Buffer, CommandEncoder, Device};

/// One compact publication scatter for all logical jobs. Homogeneous pages and
/// failed reservations receive a descriptor/tag, but no 512-voxel build or texture copy.
pub(super) struct SparseGpu {
    atlas: sparse::Atlas,
    publish: wgpu::ComputePipeline,
}
impl SparseGpu {
    pub fn new(device: &Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("SDF sparse page publication"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/clipmap_sparse_publish.wgsl").into(),
            ),
        });
        Self {
            atlas: Default::default(),
            publish: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("SDF compact sparse page publication"),
                layout: None,
                module: &module,
                entry_point: Some("publish"),
                compilation_options: Default::default(),
                cache: None,
            }),
        }
    }
    pub fn invalidate(&mut self, slot: usize) {
        self.atlas.invalidate(slot);
    }
    pub fn can_retry(&self) -> bool {
        self.atlas.can_retry()
    }
    pub fn retries(&self, limit: u32) -> Vec<usize> {
        self.atlas.retries(limit as usize)
    }
    pub fn stats(&self) -> SparseStats {
        self.atlas.stats()
    }
    pub fn publish(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        source: &ClipmapSource,
        jobs: &[[i32; 4]],
        epochs: &[u32],
        tags: &Buffer,
        expected: &Buffer,
    ) -> (Vec<[i32; 4]>, Vec<[u32; 3]>, SparseStats) {
        let mut writes = Vec::with_capacity(jobs.len());
        let mut build = Vec::with_capacity(jobs.len());
        let mut origins = Vec::with_capacity(jobs.len());
        for &j in jobs {
            let l = j[3] as usize;
            let i = schedule::slot(l, glam::IVec3::new(j[0], j[1], j[2]));
            let empty = source.bounds.classify(source.width, source.band, j);
            let d = self.atlas.assign(i, l, empty);
            writes.push([
                i as u32,
                d,
                0,
                0,
                j[0] as u32,
                j[1] as u32,
                j[2] as u32,
                epochs[i],
            ]);
            if let Some(origin) = sparse::Atlas::texture_origin(d) {
                build.push(j);
                origins.push(origin);
            }
        }
        let mut stats = self.atlas.stats();
        stats.voxel_jobs = build.len() as u32;
        stats.skipped_jobs = (jobs.len() - build.len()) as u32;
        if !writes.is_empty() {
            let records = upload(
                device,
                "SDF sparse page records",
                bytemuck::cast_slice(&writes),
                wgpu::BufferUsages::STORAGE,
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SDF sparse page publication"),
                layout: &self.publish.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: records.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: tags.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: expected.as_entire_binding(),
                    },
                ],
            });
            let mut p = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("SDF sparse page publication"),
                timestamp_writes: None,
            });
            p.set_pipeline(&self.publish);
            p.set_bind_group(0, &group, &[]);
            p.dispatch_workgroups((writes.len() as u32).div_ceil(64), 1, 1);
        }
        (build, origins, stats)
    }
}
