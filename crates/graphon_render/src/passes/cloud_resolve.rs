use super::*;

#[derive(Clone, Copy)]
struct History {
    air: crate::atmosphere::AtmosphereSnapshot,
    scene: u64,
    thickness: Option<(u64, u32, u32)>,
    time: f32,
    eye: Vec3,
    forward: Vec3,
    sun: Vec3,
    proj: glam::Mat4,
    vp: glam::Mat4,
    dims: [u32; 4],
}
impl History {
    fn accepts(self, old: Self) -> bool {
        let mut air = self.air;
        let c = &mut air.clouds;
        let base = old.air.clouds;
        // Reproject small continuous weather steps, reject cuts and profile edits.
        if c.weather_offset.is_some()
            && base.weather_offset.is_some()
            && (c.coverage - base.coverage).abs() < 0.02
            && (c.density - base.density).abs() < 0.02
            && (0..2).all(|i| (c.wind_mps[i] - base.wind_mps[i]).abs() < 0.5)
            && air.aurora.mode != crate::atmosphere::AuroraMode::Volumetric
        {
            c.coverage = base.coverage;
            c.density = base.density;
            c.wind_mps = base.wind_mps;
            c.weather_offset = base.weather_offset;
        }
        self.scene == old.scene
            && self.thickness == old.thickness
            && self.dims == old.dims
            && air == old.air
            && self.eye.distance(old.eye) < 100.
            && self.forward.dot(old.forward) > 0.85
            && self.proj.abs_diff_eq(old.proj, 0.001)
            && self.sun.dot(old.sun) > 0.995
            && (0.0..=0.5).contains(&(self.time - old.time))
    }
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    cam: [f32; 4],
    clip: [f32; 4],
    config: [f32; 4],
    shift: [f32; 4],
    prev: [f32; 4],
    dims: [u32; 4],
    vp: [[f32; 4]; 4],
    inv: [[f32; 4]; 4],
}

pub(crate) struct Resolve {
    pub output: TextureView,
    pub aux: TextureView,
    pub size: (u32, u32),
    pub depth: TextureView,
    pub particles: TextureView,
    pipe: ComputePipeline,
    uniform: Buffer,
    groups: [BindGroup; 2],
    pub phase: u32,
    pending: Option<History>,
    committed: Option<History>,
}
impl Resolve {
    pub fn new(
        d: &Device,
        size: (u32, u32),
        scatter: &TextureView,
        dist: &TextureView,
        depth: &TextureView,
        particles: &TextureView,
        sampler: &Sampler,
    ) -> Self {
        let pipe = compute(
            d,
            "cs_cloud_resolve",
            include_str!("../../../../shaders/cloud_resolve.wgsl"),
        );
        let uniform = uniform_buffer::<Uniform>(d, "cloud reprojection");
        let view = |format| {
            storage_tex(d, "cloud resolve", [size.0, size.1, 1], format, false)
                .create_view(&Default::default())
        };
        let color = || view(TextureFormat::Rgba16Float);
        let output = color();
        let aux = color();
        let colors = [color(), color()];
        let depths = [view(TextureFormat::R32Float), view(TextureFormat::R32Float)];
        let groups = std::array::from_fn(|i| {
            let entries = [
                uniform.as_entire_binding(),
                BindingResource::TextureView(scatter),
                BindingResource::TextureView(dist),
                BindingResource::TextureView(&colors[1 - i]),
                BindingResource::TextureView(&depths[1 - i]),
                BindingResource::Sampler(sampler),
                BindingResource::TextureView(&output),
                BindingResource::TextureView(&aux),
                BindingResource::TextureView(&colors[i]),
                BindingResource::TextureView(&depths[i]),
                BindingResource::TextureView(depth),
                BindingResource::TextureView(particles),
            ];
            bind(d, &pipe, &entries)
        });
        Self {
            output,
            aux,
            size,
            depth: depth.clone(),
            particles: particles.clone(),
            pipe,
            uniform,
            groups,
            phase: 0,
            pending: None,
            committed: None,
        }
    }
    pub fn prepare(&mut self, q: &Queue, s: &RenderSnapshot, u: &CloudTraceUniform) {
        let cam = &s.camera;
        let thickness = crate::passes::cloud_thickness::identity(s);
        let mut air = s.sky_source.atmosphere().unwrap();
        if thickness.is_none() {
            // An unassigned map has no scale and must not discard cloud history.
            air.clouds.thickness_map_scale_m = 0.;
        }
        let cur = History {
            air,
            scene: s.scene_serial,
            thickness,
            time: s.time_s,
            eye: cam.position,
            forward: cam.inv_view.z_axis.truncate(),
            sun: Vec3::from_slice(&u.sun_dir),
            proj: cam.proj,
            vp: cam.view_proj,
            dims: u.dims,
        };
        let prev = self.committed.unwrap_or(cur);
        let valid = !s.reset_history && self.committed.is_some() && cur.accepts(prev);
        let dt = if !valid {
            0.
        } else if u.aspect_ortho[2] > 0. {
            // Aurora and panorama advance together in quarter-second steps.
            ((cur.time * 4.).floor() - (prev.time * 4.).floor()) * 0.25
        } else {
            cur.time - prev.time
        };
        let wind = if u.aspect_ortho[2] > 0. {
            [cur.air.aurora.speed_mps, 0.]
        } else {
            cur.air.clouds.wind_mps
        };
        let mut motion = wind.map(|v| v * dt);
        if valid && u.aspect_ortho[2] <= 0. {
            if let (Some(a), Some(b)) = (
                cur.air.clouds.weather_offset,
                prev.air.clouds.weather_offset,
            ) {
                motion = [a[0] - b[0], a[1] - b[1]];
            }
        }
        let data = Uniform {
            cam: u.camera_pos,
            clip: [cam.near, cam.far, u.aspect_ortho[0], u.aspect_ortho[1]],
            config: [u32::from(valid) as f32, 0.84, 0.12, 35.],
            shift: [motion[0], 0., motion[1], u.jitter[3]],
            prev: prev.eye.extend(u.steps[2] as f32).to_array(),
            dims: u.dims,
            vp: prev.vp.to_cols_array_2d(),
            inv: u.inv_view,
        };
        q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&data));
        self.pending = Some(cur);
    }
    pub fn run(&self, ctx: &mut FrameContext) {
        let timestamp_writes = ctx.gpu_stamp_compute("cloud resolve");
        let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("cloud resolve"),
            timestamp_writes,
        });
        pass.set_pipeline(&self.pipe);
        pass.set_bind_group(0, &self.groups[(self.phase % 2) as usize], &[]);
        pass.dispatch_workgroups(self.size.0.div_ceil(8), self.size.1.div_ceil(8), 1);
    }
    pub fn commit(&mut self) {
        self.committed = self.pending.take();
        self.phase = self.phase.wrapping_add(1);
    }
    pub fn invalidate(&mut self) {
        self.committed = None;
        self.pending = None;
    }
}
#[test]
fn cloud_history_reset() {
    let h = History {
        air: Default::default(),
        scene: 1,
        thickness: None,
        time: 2.,
        eye: Vec3::ZERO,
        forward: Vec3::Z,
        sun: Vec3::Y,
        proj: glam::Mat4::IDENTITY,
        vp: glam::Mat4::IDENTITY,
        dims: [100, 100, 50, 50],
    };
    assert!(History {
        time: 2.016,
        eye: Vec3::X,
        ..h
    }
    .accepts(h));
    assert!(!History {
        forward: Vec3::X,
        ..h
    }
    .accepts(h));
    assert!(!History {
        dims: [200, 100, 100, 50],
        ..h
    }
    .accepts(h));
    assert!(!History { time: 5., ..h }.accepts(h));
    let mut changed = h;
    changed.air.clouds.seed ^= 1;
    assert!(!changed.accepts(h));
    changed = h;
    changed.air.clouds.wind_mps[0] += 10.;
    assert!(!changed.accepts(h));
    changed = h;
    changed.air.clouds.mode = CloudMode::Volumetric;
    assert!(!changed.accepts(h));
}
