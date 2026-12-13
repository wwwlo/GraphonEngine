//! GPU expansion of authored animation targets across the current fracture lineage.
use crate::animation::AnimationSample;

pub(crate) struct ResidentAnimation {
    material: wgpu::Buffer,
    visual: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
    authored: usize,
    groups: u32,
}
impl ResidentAnimation {
    pub async fn new(
        device: &wgpu::Device,
        state: &wgpu::Buffer,
        pins: &wgpu::Buffer,
        authored: usize,
        capacity: u32,
    ) -> Result<Self, String> {
        let groups = capacity.div_ceil(64);
        if authored == 0
            || authored > capacity as usize
            || groups > device.limits().max_compute_workgroups_per_dimension
            || pins.size() < u64::from(capacity) * 16
        {
            return Err("invalid resident animation capacity".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let create = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let material = create("resident material animation targets", authored as u64 * 16);
        let visual = create(
            "resident expanded visual animation targets",
            u64::from(capacity) * 16,
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU lineage animation expansion"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/resident_animation.wgsl").into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU lineage animation expansion"),
            layout: None,
            module: &module,
            entry_point: Some("expand_targets"),
            compilation_options: Default::default(),
            cache: None,
        });
        let entries: Vec<_> = [state, &material, pins, &visual]
            .into_iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self {
            material,
            visual,
            pipeline,
            bind,
            authored,
            groups,
        })
    }
    pub fn validate(&self, sample: &AnimationSample) -> Result<(), String> {
        if sample.targets.len() != self.authored
            || !sample.directors.is_empty()
            || sample.capsules.len() > crate::solver::uniforms::LEGACY_CAPSULE_SET_CAPACITY
            || sample
                .targets
                .iter()
                .any(|v| v.iter().any(|x| !x.is_finite()) || !(0.0..=2.0).contains(&v[3]))
        {
            return Err("resident cloth animation target mapping mismatch".into());
        }
        Ok(())
    }
    pub fn upload(
        &self,
        sample: &AnimationSample,
        mut write: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(), String> {
        self.validate(sample)?;
        write(&self.material, 0, bytemuck::cast_slice(&sample.targets));
        Ok(())
    }
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.dispatch_workgroups(self.groups, 1, 1);
    }
    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.material, 0, None);
        self.encode(encoder);
    }
    pub fn visual(&self) -> &wgpu::Buffer {
        &self.visual
    }
}
