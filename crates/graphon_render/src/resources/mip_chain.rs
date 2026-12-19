use wgpu::{
    BindGroup, CommandEncoder, ComputePass, ComputePassDescriptor, ComputePassTimestampWrites,
    ComputePipeline,
};

use crate::gpu_timer::GpuTimerFrame;

/// Mip chains use one bind group per dispatch. In wgpu compute passes the
/// usage scope (and transition for the next sampled mip) is per dispatch.
pub(crate) struct DepthMipChain<'a> {
    pub size: (u32, u32),
    pub seed: (&'a ComputePipeline, &'a BindGroup),
    pub down: (&'a ComputePipeline, &'a [BindGroup]),
}

pub(crate) struct MipLabels {
    pub chain: &'static str,
    pub seed: &'static str,
    pub down: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MipPassLayout {
    Separate,
    Batched,
}

impl MipPassLayout {
    pub fn for_timer(timer: Option<GpuTimerFrame<'_>>) -> Self {
        Self::choose(
            timer.is_some(),
            timer.is_some_and(|t| t.supports_inside_passes),
        )
    }

    fn choose(timed: bool, supports_inside_passes: bool) -> Self {
        if timed && !supports_inside_passes {
            Self::Separate
        } else {
            Self::Batched
        }
    }
}

impl DepthMipChain<'_> {
    pub fn encode<'stamp>(
        &self,
        encoder: &mut CommandEncoder,
        labels: MipLabels,
        stamps: impl IntoIterator<Item = Option<ComputePassTimestampWrites<'stamp>>>,
        layout: MipPassLayout,
    ) {
        let groups = std::iter::once(self.seed.1).chain(self.down.1);
        let mut stamps = stamps.into_iter();
        match layout {
            MipPassLayout::Separate => {
                for (level, group) in groups.enumerate() {
                    let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                        label: Some(if level == 0 { labels.seed } else { labels.down }),
                        timestamp_writes: stamps.next().flatten(),
                    });
                    pass.set_pipeline(if level == 0 { self.seed.0 } else { self.down.0 });
                    self.dispatch(&mut pass, group, level);
                }
            }
            MipPassLayout::Batched => {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some(labels.chain),
                    timestamp_writes: None,
                });
                for (level, group) in groups.enumerate() {
                    let stamp = stamps.next().flatten();
                    if let Some(stamp) = &stamp {
                        if let Some(begin) = stamp.beginning_of_pass_write_index {
                            pass.write_timestamp(stamp.query_set, begin);
                        }
                    }
                    match level {
                        0 => pass.set_pipeline(self.seed.0),
                        1 => pass.set_pipeline(self.down.0),
                        _ => {}
                    }
                    self.dispatch(&mut pass, group, level);
                    if let Some(stamp) = &stamp {
                        if let Some(end) = stamp.end_of_pass_write_index {
                            pass.write_timestamp(stamp.query_set, end);
                        }
                    }
                }
            }
        }
    }

    fn dispatch(&self, pass: &mut ComputePass<'_>, group: &BindGroup, level: usize) {
        let (width, height) = if level == 0 {
            self.size
        } else {
            ((self.size.0 >> level).max(1), (self.size.1 >> level).max(1))
        };
        pass.set_bind_group(0, group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::MipPassLayout::*;

    #[test]
    fn mip_batching_preserves_timestamps_on_devices_without_inside_pass_queries() {
        let choose = super::MipPassLayout::choose;
        assert_eq!(choose(true, false), Separate);
        assert_eq!(choose(false, false), Batched);
        assert_eq!(choose(true, true), Batched);
    }
}

// The parity test reads all mips, including the ones downstream shaders might
// not sample in the acceptance scene. Production textures need no COPY_SRC.
pub(super) const fn gpu_test_copy_usage() -> wgpu::TextureUsages {
    if cfg!(test) {
        wgpu::TextureUsages::COPY_SRC
    } else {
        wgpu::TextureUsages::empty()
    }
}

#[cfg(test)]
#[path = "mip_chain_gpu_tests.rs"]
mod gpu_tests;
