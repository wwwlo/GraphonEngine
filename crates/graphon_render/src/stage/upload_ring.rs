//! Кольцо staging-uploads для мелких CPU→GPU записей живого кадра.
//! Destination-буферы не дублируются: одна GPU-очередь уже упорядочивает копии.

use std::collections::HashMap;

use wgpu::{Buffer, BufferAddress, BufferSize, CommandBuffer, CommandEncoder, Device, Queue};

pub(crate) const UPLOAD_BELT_CHUNK_BYTES: u64 = 64 * 1024;
const MAX_BELT_WRITE_BYTES: u64 = 64 * 1024;
const MAX_FRAME_BELT_BYTES: u64 = 256 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UploadStats {
    pub belt_writes: u32,
    pub belt_bytes: u64,
    pub direct_writes: u32,
    pub direct_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadRoute {
    Empty,
    Belt,
    Direct,
}

fn upload_route(enabled: bool, offset: BufferAddress, len: u64, used: u64) -> UploadRoute {
    if len == 0 {
        return UploadRoute::Empty;
    }
    let aligned = offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
        && len.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
    if enabled
        && aligned
        && len <= MAX_BELT_WRITE_BYTES
        && used.saturating_add(len) <= MAX_FRAME_BELT_BYTES
    {
        UploadRoute::Belt
    } else {
        UploadRoute::Direct
    }
}

fn target_route(
    routes: &mut HashMap<usize, UploadRoute>,
    key: usize,
    candidate: UploadRoute,
) -> UploadRoute {
    *routes.entry(key).or_insert(candidate)
}

/// Per-frame приёмник записей. Belt живёт в Renderer между кадрами, encoder
/// возвращается одним upload CB перед scene CB того же `queue.submit`.
pub(crate) struct FrameUploads<'a> {
    queue: &'a Queue,
    belt: Option<&'a mut wgpu::util::StagingBelt>,
    encoder: Option<CommandEncoder>,
    stats: UploadStats,
    /// Первый маршрут destination сохраняется на весь кадр: pending direct
    /// writes всегда предшествуют upload CB, смешение меняло бы порядок записей.
    routes: HashMap<usize, UploadRoute>,
}

impl<'a> FrameUploads<'a> {
    pub fn new(
        device: &Device,
        queue: &'a Queue,
        belt: Option<&'a mut wgpu::util::StagingBelt>,
    ) -> Self {
        let encoder = belt.as_ref().map(|_| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("graphon frame upload belt"),
            })
        });
        Self {
            queue,
            belt,
            encoder,
            stats: UploadStats::default(),
            routes: HashMap::new(),
        }
    }

    pub fn write_buffer(&mut self, target: &Buffer, offset: BufferAddress, data: &[u8]) {
        let len = data.len() as u64;
        let route = upload_route(self.belt.is_some(), offset, len, self.stats.belt_bytes);
        if route == UploadRoute::Empty {
            return;
        }
        let key = std::ptr::from_ref(target) as usize;
        let route = target_route(&mut self.routes, key, route);
        match route {
            UploadRoute::Empty => {}
            UploadRoute::Direct => {
                self.queue.write_buffer(target, offset, data);
                self.stats.direct_writes += 1;
                self.stats.direct_bytes += len;
            }
            UploadRoute::Belt => {
                let size = BufferSize::new(len).expect("непустая belt-запись");
                let belt = self.belt.as_deref_mut().expect("belt выбран");
                let encoder = self.encoder.as_mut().expect("encoder у belt");
                let mut view = belt.write_buffer(encoder, target, offset, size);
                view.copy_from_slice(data);
                self.stats.belt_writes += 1;
                self.stats.belt_bytes += len;
            }
        }
    }

    /// `finish_and_recall_on_submit` обязан идти до `encoder.finish`, а CB —
    /// реально отправиться в queue. Иначе chunks не возвращаются в кольцо.
    pub fn finish(mut self) -> (Option<CommandBuffer>, UploadStats) {
        if self.stats.belt_writes == 0 {
            return (None, self.stats);
        }
        let encoder = self.encoder.take().expect("encoder у belt");
        self.belt
            .as_deref_mut()
            .expect("belt при записях")
            .finish_and_recall_on_submit(&encoder);
        (Some(encoder.finish()), self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_policy_handles_alignment_limits_and_budget() {
        assert_eq!(upload_route(true, 0, 0, 0), UploadRoute::Empty);
        assert_eq!(upload_route(false, 0, 16, 0), UploadRoute::Direct);
        assert_eq!(upload_route(true, 2, 16, 0), UploadRoute::Direct);
        assert_eq!(upload_route(true, 0, 15, 0), UploadRoute::Direct);
        assert_eq!(upload_route(true, 0, 16, 0), UploadRoute::Belt);
        assert_eq!(
            upload_route(true, 0, MAX_BELT_WRITE_BYTES + 4, 0),
            UploadRoute::Direct
        );
        assert_eq!(
            upload_route(true, 0, 16, MAX_FRAME_BELT_BYTES - 8),
            UploadRoute::Direct
        );
        assert_eq!(
            upload_route(true, 0, 16, MAX_FRAME_BELT_BYTES - 16),
            UploadRoute::Belt
        );
    }

    #[test]
    fn target_route_is_stable_within_frame() {
        let mut routes = HashMap::new();
        assert_eq!(
            target_route(&mut routes, 7, UploadRoute::Belt),
            UploadRoute::Belt
        );
        assert_eq!(
            target_route(&mut routes, 7, UploadRoute::Direct),
            UploadRoute::Belt
        );
        assert_eq!(
            target_route(&mut routes, 9, UploadRoute::Direct),
            UploadRoute::Direct
        );
        assert_eq!(
            target_route(&mut routes, 9, UploadRoute::Belt),
            UploadRoute::Direct
        );
    }
}
