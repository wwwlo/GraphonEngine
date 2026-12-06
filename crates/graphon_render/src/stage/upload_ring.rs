//! Кольцо staging-uploads для выровненных CPU→GPU записей живого кадра.
//! Destination-буферы не дублируются: одна GPU-очередь уже упорядочивает копии.

use std::collections::HashMap;

use wgpu::{Buffer, BufferAddress, BufferSize, CommandBuffer, CommandEncoder, Device, Queue};

pub(crate) const UPLOAD_BELT_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
const LARGE_WRITE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UploadStats {
    pub belt_writes: u32,
    pub belt_bytes: u64,
    pub direct_writes: u32,
    pub direct_bytes: u64,
    pub direct_large_writes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadRoute {
    Empty,
    Belt,
    Direct,
}

fn upload_route(enabled: bool, offset: BufferAddress, len: u64, allow_small: bool) -> UploadRoute {
    if len == 0 {
        return UploadRoute::Empty;
    }
    let aligned = offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
        && len.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
    if enabled && aligned && (allow_small || len > LARGE_WRITE_BYTES) {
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
    let route = routes.entry(key).or_insert(candidate);
    // Direct → Belt безопасен: ранние queue.write_buffer предшествуют upload CB.
    // Обратный переход поставил бы direct перед уже записанной belt-копией.
    if *route == UploadRoute::Direct && candidate == UploadRoute::Belt {
        *route = UploadRoute::Belt;
    }
    *route
}

/// Per-frame приёмник записей. Belt живёт в Renderer между кадрами, encoder
/// возвращается одним upload CB перед scene CB того же `queue.submit`.
pub(crate) struct FrameUploads<'a> {
    queue: &'a Queue,
    belt: Option<&'a mut wgpu::util::StagingBelt>,
    allow_small: bool,
    encoder: Option<CommandEncoder>,
    stats: UploadStats,
    has_compute: bool,
    /// Belt не понижается до Direct: pending direct всегда предшествуют upload CB.
    /// Direct может повышаться до Belt при поздней крупной записи того же буфера.
    routes: HashMap<usize, UploadRoute>,
}

impl<'a> FrameUploads<'a> {
    pub fn new(
        device: &Device,
        queue: &'a Queue,
        belt: Option<&'a mut wgpu::util::StagingBelt>,
        allow_small: bool,
    ) -> Self {
        let encoder = belt.as_ref().map(|_| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("graphon frame upload belt"),
            })
        });
        Self {
            queue,
            belt,
            allow_small,
            encoder,
            stats: UploadStats::default(),
            has_compute: false,
            routes: HashMap::new(),
        }
    }

    pub fn write_buffer(&mut self, target: &Buffer, offset: BufferAddress, data: &[u8]) {
        let len = data.len() as u64;
        let route = upload_route(self.belt.is_some(), offset, len, self.allow_small);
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
                self.stats.direct_large_writes += u32::from(len > LARGE_WRITE_BYTES);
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
    pub fn encode_after_upload(
        &mut self,
        device: &Device,
        encode: impl FnOnce(&mut CommandEncoder),
    ) {
        let encoder = self.encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame upload compute"),
            })
        });
        encode(encoder);
        self.has_compute = true;
    }

    pub fn finish(mut self) -> (Option<CommandBuffer>, UploadStats) {
        if self.stats.belt_writes == 0 && !self.has_compute {
            return (None, self.stats);
        }
        let encoder = self.encoder.take().expect("encoder у belt");
        if self.stats.belt_writes != 0 {
            self.belt
                .as_deref_mut()
                .expect("belt при записях")
                .finish_and_recall_on_submit(&encoder);
        }
        (Some(encoder.finish()), self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_policy_handles_alignment_and_large_writes() {
        assert_eq!(upload_route(true, 0, 0, false), UploadRoute::Empty);
        assert_eq!(upload_route(false, 0, 16, true), UploadRoute::Direct);
        assert_eq!(upload_route(true, 2, 16, true), UploadRoute::Direct);
        assert_eq!(upload_route(true, 0, 15, true), UploadRoute::Direct);
        assert_eq!(upload_route(true, 0, 16, false), UploadRoute::Direct);
        assert_eq!(upload_route(true, 0, 16, true), UploadRoute::Belt);
        assert_eq!(
            upload_route(true, 0, LARGE_WRITE_BYTES + 4, false),
            UploadRoute::Belt
        );
        assert_eq!(
            upload_route(true, 0, 4 * 1024 * 1024, false),
            UploadRoute::Belt
        );
    }

    #[test]
    fn target_route_never_reorders_writes() {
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
            UploadRoute::Belt
        );
        assert_eq!(
            target_route(&mut routes, 9, UploadRoute::Direct),
            UploadRoute::Belt
        );
    }
}
