//! `shadow_cull` — отсев кастеров теней (38c): compute-компакция инстансов
//! с cast_shadows в per-(объём, меш) списки + instanceCount indirect-
//! аргументов shadow_cull-буфера. Объёмы — каскады CSM (с 38d ещё грани
//! точечных). Теневые пассы рисуют draw_indexed_indirect по этим спискам.

use crate::stage::{FrameContext, CULL_WORKGROUP};

pub fn run(ctx: &mut FrameContext) {
    let instances = crate::procedural_scatter::total_instance_slots(ctx.snapshot) as u32;

    if instances == 0 {
        ctx.note_skip("нет инстансов");
        return;
    }

    // The multi-volume foliage pass runs independently of the editor camera:
    // region -> parent -> leaf -> canonical-Object masks for all CSM cascades
    // and point-light faces. Disabled/unsupported paths clear masks to zero,
    // preserving the exact existing per-instance six-plane fallback.
    // GPU timestamps bracket the entire hierarchy, including mask clear.
    // Two empty compute passes avoid requiring the optional encoder-level
    // timestamp feature. A zero-mask fallback gets measured identically.
    let hierarchy_stamp = ctx.gpu_stamp_compute("foliage shadow hierarchy");
    if let Some(stamp) = &hierarchy_stamp {
        let _pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("foliage shadow hierarchy begin"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: stamp.query_set,
                    beginning_of_pass_write_index: stamp.beginning_of_pass_write_index,
                    end_of_pass_write_index: None,
                }),
            });
    }
    ctx.resources
        .foliage_gpu
        .encode_shadow(ctx.encoder, instances);
    if let Some(stamp) = &hierarchy_stamp {
        let _pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("foliage shadow hierarchy end"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: stamp.query_set,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: stamp.end_of_pass_write_index,
                }),
            });
    }

    let stamp = ctx.gpu_stamp_compute("shadow cull");
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("shadow cull"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(ctx.resources.shadow_cull_pipeline());
    c.set_bind_group(0, ctx.resources.shadow_cull_group(), &[]);
    c.set_bind_group(1, ctx.resources.foliage_gpu.shadow_main_group(), &[]);
    c.dispatch_workgroups(instances.div_ceil(CULL_WORKGROUP), 1, 1);
}
