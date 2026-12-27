use wgpu::*;

const COUNT: usize = 64;
const RANGES: [(f64, f64); 3] = [(0.125, 500.0), (1.0, 100000.0), (8.0, 8.25)];
const RAYS: [f64; 3] = [1.0, 1.75, 4.0];

#[test]
#[ignore = "hardware Vulkan GPU readback"]
fn fog_slice_depth_gpu_oracle() {
    // Shared production mapping and sphere law; independent f64 bounds,
    // transmittance and numerical sphere integration below.
    let src = concat!(
        include_str!("../../../../../shaders/fog_slice_depth.wgsl"),
        include_str!("../../../../../shaders/fog_sphere_profile.wgsl"),
        r#"
struct Result { a: vec4f, b: vec4f }
@group(0) @binding(0) var<storage, read_write> dst: array<Result>;
@compute @workgroup_size(64)
fn probe(@builtin(global_invocation_id) id: vec3u) {
    let n=64.;
    let range=array<vec2f,3>(vec2f(.125,500.),vec2f(1.,100000.),vec2f(8.,8.25))[id.y];
    let cosine_scale=array<f32,3>(1.,1.75,4.)[id.z];
    let f=array<f32,3>(.125,.5,.875)[id.z];
    let depth=fog_slice_bounds(f32(id.x),n,range.x,range.y);
    let z=mix(depth.x,depth.y,f);
    let uv=fog_slice_texcoord(z,n,range.x,range.y);
    let range_m=range.y-range.x;
    let clip=vec2f(range.x+range_m*.25/(n*n),range.y-range_m*.52*(2.*n-1.)/(n*n));
    let cut=fog_slice_overlap(depth,clip);
    let ds=max(cut.y-cut.x,0.)*cosine_scale;
    // Keep the sphere radius above the production minimum of 0.1 mm.
    let width=max(1.,(depth.y-depth.x)*cosine_scale);
    let rad=.024*width;
    let along=array<f32,3>(.27,-.01,.71)[id.z]*width;
    let lateral=array<f32,3>(0.,.20,.95)[id.z]*rad;
    let sphere=vec4f(lateral,0.,along,rad);
    let avg=fog_sphere_coverage(sphere,vec3f(0.),vec3f(0.,0.,1.),width);
    let missed=fog_sphere_coverage(vec4f(1.01*rad,0.,along,rad),vec3f(0.),vec3f(0.,0.,1.),width);
    let idx=id.x+64u*(id.y+3u*id.z);
    // 1.1-m internal strip in a distant 27-m Baked box. Eight taps in the
    // unconditionally widened quadratic cell miss the entire strip.
    let slab = fog_slice_overlap(depth,vec2f(472.,499.));
    var strip_integral = 0.;
    if id.y == 0u && slab.y > slab.x {
        let w = depth.y-depth.x;
        let taps = fog_baked_taps(w*n/range_m,(slab.y-slab.x)/w);
        for(var s=0u;s<taps;s++) {
            let zsample = mix(slab.x,slab.y,(f32(s)+0.5)/f32(taps));
            let density = clamp((0.55-abs(zsample-481.4))/0.1,0.,1.);
            strip_integral += density*(slab.y-slab.x)/f32(taps);
        }
    }
    dst[idx]=Result(vec4f(depth,uv,ds),vec4f(exp(-2.*ds/range_m),avg,missed,strip_integral));
}
"#
    );
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let adapter_info = adapter.get_info();
    assert!(matches!(
        adapter_info.device_type,
        DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
    ));
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("fog depth oracle"),
        source: ShaderSource::Wgsl(src.into()),
    });
    let pipe = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("probe"),
        cache: None,
        compilation_options: Default::default(),
    });
    let bytes = (COUNT * RANGES.len() * RAYS.len() * 32) as u64;
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: bytes,
            mapped_at_creation: false,
            usage,
        })
    };
    let out = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let read = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: out.as_entire_binding(),
        }],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, RANGES.len() as u32, RAYS.len() as u32);
    }
    enc.copy_buffer_to_buffer(&out, 0, &read, 0, Some(bytes));
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |v| tx.send(v).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    let data: Vec<f64> = mapped
        .chunks_exact(4)
        .map(|p| f32::from_le_bytes(p.try_into().unwrap()) as f64)
        .collect();
    check_fog_readback(&data);
    println!(
        "{}: {} nonlinear cells/partial intervals, 9 Beer-Lambert rays",
        adapter_info.name,
        data.len() / 8
    );
}

fn check_fog_readback(data: &[f64]) {
    let n = COUNT as f64;
    for (j, scale) in RAYS.into_iter().enumerate() {
        // Independent midpoint quadrature of the truncated quadratic density.
        // Relative distances are normalized to the ray segment length.
        let rad = 0.024;
        let lateral = [0., 0.20, 0.95][j] * rad;
        let center = [0.27, -0.01, 0.71][j];
        let sphere_ref = (0..16384)
            .map(|k| {
                let t = (k as f64 + 0.5) / 16384.0;
                (1.0 - (lateral * lateral + (t - center).powi(2)) / (rad * rad)).max(0.)
            })
            .sum::<f64>()
            / 16384.;
        for (k, (near, far)) in RANGES.into_iter().enumerate() {
            let edge = |i: usize| near + (far - near) * (i as f64 / n).powi(2);
            let clipped = (
                near + 0.25 * (edge(1) - near),
                far - 0.52 * (far - edge(COUNT - 1)),
            );
            let mut transmission = 1.;
            let mut strip_integral = 0.;
            for i in 0..COUNT {
                let offset = 8 * (i + COUNT * (k + RANGES.len() * j));
                let x = &data[offset..offset + 8];
                let lo = edge(i);
                let hi = edge(i + 1);
                let width = hi - lo;
                let range_eps = 4. * (f32::EPSILON as f64) * far.max(1.);
                assert!(
                    x[0] < x[1] && (x[0] - lo).abs() <= range_eps && (x[1] - hi).abs() <= range_eps,
                    "edges {i}/{k}/{j}: {x:?}"
                );
                // Allow the unavoidable ULP of the reconstructed z at large
                // base depth/tiny span, but never a half-texel offset.
                let frac = [0.125, 0.5, 0.875][j];
                let eps_texels = 2. * (f32::EPSILON as f64) * hi / width + 0.0001;
                assert!(
                    (x[2] * n - (i as f64 + frac)).abs() <= eps_texels,
                    "inverse {i}/{k}/{j}: {x:?}"
                );
                let length = (hi.min(clipped.1) - lo.max(clipped.0)).max(0.) * scale;
                assert!(
                    (x[3] - length).abs() <= range_eps * scale,
                    "metric {i}/{k}/{j}: {x:?}"
                );
                transmission *= x[4];
                strip_integral += x[7];
                assert!(
                    (x[5] - sphere_ref).abs() < 3e-6 && x[6] == 0.,
                    "sphere {i}/{k}/{j}: {x:?}, expected {sphere_ref}"
                );
            }
            let beer = (-2. * (clipped.1 - clipped.0) * scale / (far - near)).exp();
            if k == 0 {
                // Analytic trapezoid area: 0.9 m flat plus two 0.1 m ramps.
                assert!(
                    (strip_integral - 1.).abs() < 0.25,
                    "missing far baked strip: {strip_integral}"
                );
            }
            assert!(
                (transmission - beer).abs() < 2e-6,
                "Beer {k}/{j}: {transmission} vs {beer}"
            );
        }
    }
}
