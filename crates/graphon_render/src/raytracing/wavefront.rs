//! Bounded wavefront path tracing. Per-pixel RNG and transport state survive
//! bucket sorting; GPU indirect dispatches only visit compacted active rays.
use crate::resources::FrameResources;
use crate::stage::FrameContext;
use wgpu::util::DeviceExt;

const MAX_TILE: u32 = 262_144;
const PATH_BYTES: u64 = 80;
const HIT_BYTES: u64 = 96;
const CONTROL_BYTES: u64 = 260 * 4;
const ARGS_OFFSET: u64 = 256 * 4;
const LAST_BOUNCE: u32 = 4;
const ENTRY_POINTS: [&str; 6] = [
    "wf_generate", "wf_histogram", "wf_prefix", "wf_scatter", "wf_intersect", "wf_shade",
];

pub(crate) fn enabled() -> bool {
    std::env::var_os("GRAPHON_RT_WAVEFRONT").is_some_and(|v| v == "1")
}

pub(crate) struct WavefrontRuntime {
    device: wgpu::Device,
    state: std::sync::Mutex<Option<Result<Wavefront, String>>>,
}

impl WavefrontRuntime {
    pub fn new(device: &wgpu::Device) -> Self {
        Self { device: device.clone(), state: Default::default() }
    }

    pub fn encode(&self, ctx: &mut FrameContext) -> bool {
        if !enabled() || !ctx.snapshot.ray_backend.uses_triangles() {
            return false;
        }
        let mut state = self.state.lock().expect("wavefront state");
        let compiled = state.get_or_insert_with(|| {
            let result = Wavefront::new(&self.device, ctx.resources);
            if let Err(error) = &result {
                log::warn!("Wavefront PT unavailable: {error}; using megakernel");
            }
            result
        });
        let Ok(wavefront) = compiled else { return false; };
        let (w,h) = ctx.target_size;
        let Some(pixels) = w.checked_mul(h) else { return false; };
        if pixels == 0 || u64::from(pixels)*16 > ctx.resources.pt_sample.size() {
            return false;
        }
        ctx.note_pass("pathtrace wavefront");
        wavefront.encode(&self.device, ctx.encoder, ctx.resources, w, h, pixels);
        true
    }
}

struct Wavefront {
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<wgpu::ComputePipeline>,
    paths: wgpu::Buffer,
    hits: wgpu::Buffer,
    queue: wgpu::Buffer,
    control: wgpu::Buffer,
    indirect: wgpu::Buffer,
    capacity: u32,
}

fn tile_capacity(limits: &wgpu::Limits) -> u32 {
    let limit = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    u64::from(MAX_TILE).min(limit / HIT_BYTES)
        .min(u64::from(limits.max_compute_workgroups_per_dimension)*64) as u32
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl Wavefront {
    fn new(device: &wgpu::Device, resources: &FrameResources) -> Result<Self,String> {
        let limits=device.limits();
        let capacity=tile_capacity(&limits);
        let native=resources.native_rt.as_ref();
        if capacity < 64 || limits.max_storage_buffers_per_shader_stage < 6+u32::from(native.is_some()) {
            return Err("adapter storage/dispatch limits".into());
        }
        let guard=device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut entries=vec![storage_entry(6,false),storage_entry(9,true)];
        entries.extend((31..=34).map(|binding| storage_entry(binding,false)));
        entries.push(wgpu::BindGroupLayoutEntry {
            binding:35,
            visibility:wgpu::ShaderStages::COMPUTE,
            ty:wgpu::BindingType::Buffer {
                ty:wgpu::BufferBindingType::Uniform,
                has_dynamic_offset:false,
                min_binding_size:wgpu::BufferSize::new(32),
            },
            count:None,
        });
        let layout=device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label:Some("wavefront path state and queues"),entries:&entries,
        });
        let layouts=crate::raytracing::hardware::trace_layouts(
            &resources.bgl_frame_compute,&layout,native.map(|n| &n.layout));
        let pipeline_layout=device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label:Some("wavefront path tracer"),bind_group_layouts:&layouts,immediate_size:0,
        });
        let mut source=crate::resources::resolve_ray_source(include_str!("../../../../shaders/pathtrace.wgsl"),true);
        source.push_str(include_str!("../../../../shaders/pathtrace_wavefront.wgsl"));
        if native.is_some() {
            source=crate::resources::native_ray_source(source);
        }
        let module=device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label:Some("wavefront path tracer"),source:wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipelines=ENTRY_POINTS.iter().map(|&entry| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label:Some(entry),layout:Some(&pipeline_layout),module:&module,entry_point:Some(entry),
            compilation_options:Default::default(),cache:None,
        })).collect();
        if let Some(error)=crate::resources::captured_validation_error(device,guard) {
            return Err(error);
        }
        let buffer=|label,size,usage| device.create_buffer(&wgpu::BufferDescriptor {
            label:Some(label),size,usage,mapped_at_creation:false,
        });
        let storage=wgpu::BufferUsages::STORAGE;
        Ok(Self {
            layout,pipelines,capacity,
            paths:buffer("wavefront paths",u64::from(capacity)*PATH_BYTES,storage),
            hits:buffer("wavefront hits",u64::from(capacity)*HIT_BYTES,storage),
            queue:buffer("wavefront compact ray indices",u64::from(capacity)*4,storage),
            control:buffer("wavefront histogram and dispatch",CONTROL_BYTES,storage|wgpu::BufferUsages::COPY_SRC|wgpu::BufferUsages::COPY_DST),
            indirect:buffer("wavefront indirect args",12,wgpu::BufferUsages::INDIRECT|wgpu::BufferUsages::COPY_DST),
        })
    }

    fn group(&self,device:&wgpu::Device,resources:&FrameResources,params:[u32;8])->wgpu::BindGroup {
        let bytes:Vec<_>=params.iter().flat_map(|x|x.to_ne_bytes()).collect();
        let uniform=device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label:Some("wavefront tile/bounce"),contents:&bytes,usage:wgpu::BufferUsages::UNIFORM,
        });
        let buffers=[(6,&resources.pt_sample),(9,&resources.gi_proxy_buffer),(31,&self.paths),
            (32,&self.hits),(33,&self.queue),(34,&self.control),(35,&uniform)];
        let entries:Vec<_>=buffers.into_iter().map(|(binding,buffer)|wgpu::BindGroupEntry {
            binding,resource:buffer.as_entire_binding(),
        }).collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label:Some("wavefront tile/bounce resources"),layout:&self.layout,entries:&entries,
        })
    }

    fn dispatch(&self,encoder:&mut wgpu::CommandEncoder,resources:&FrameResources,
                group:&wgpu::BindGroup,entry:usize,groups:Option<u32>) {
        let mut pass=encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label:Some(ENTRY_POINTS[entry]),timestamp_writes:None,
        });
        pass.set_pipeline(&self.pipelines[entry]);
        pass.set_bind_group(0,resources.frame_group_compute(),&[]);
        pass.set_bind_group(1,group,&[]);
        if let Some(native)=&resources.native_rt {
            pass.set_bind_group(2,&native.group,&[]);
        }
        if let Some(groups)=groups {
            pass.dispatch_workgroups(groups,1,1);
        } else {
            pass.dispatch_workgroups_indirect(&self.indirect,0);
        }
    }

    fn encode(&self,device:&wgpu::Device,encoder:&mut wgpu::CommandEncoder,
              resources:&FrameResources,w:u32,h:u32,pixels:u32) {
        let sort=u32::from(std::env::var_os("GRAPHON_RT_RAY_SORT").as_deref()!=Some(std::ffi::OsStr::new("0")));
        let mut first=0;
        while first<pixels {
            let count=(pixels-first).min(self.capacity);
            let groups=count.div_ceil(64);
            for bounce in 0..=LAST_BOUNCE {
                let group=self.group(device,resources,[w,h,first,count,sort,bounce,LAST_BOUNCE,0]);
                if bounce==0 {self.dispatch(encoder,resources,&group,0,Some(groups));}
                encoder.clear_buffer(&self.control,0,None);
                self.dispatch(encoder,resources,&group,1,Some(groups));
                self.dispatch(encoder,resources,&group,2,Some(1));
                self.dispatch(encoder,resources,&group,3,Some(groups));
                encoder.copy_buffer_to_buffer(&self.control,ARGS_OFFSET,&self.indirect,0,12);
                self.dispatch(encoder,resources,&group,4,None);
                self.dispatch(encoder,resources,&group,5,None);
            }
            first+=count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wavefront_capacity_contract() {
        let mut limits=wgpu::Limits::default();
        limits.max_storage_buffer_binding_size=96*1000;
        assert_eq!(tile_capacity(&limits),1000);
        limits.max_compute_workgroups_per_dimension=10;
        assert_eq!(tile_capacity(&limits),640);
    }
}
