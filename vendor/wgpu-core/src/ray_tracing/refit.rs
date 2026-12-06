use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};

use super::{ArcBlasGeometries, AsAction, ValidateAsActionsError};
use crate::{
    resource::{Blas, Buffer, Labeled, Tlas},
    FastHashMap, QueueKind,
};

/// Indexed geometry may only be refitted with immutable index data. Keeping a
/// weak reference prevents address reuse from making a new buffer look equal.
#[derive(Clone, Debug)]
struct IndexBuffer(Weak<Buffer>);

impl PartialEq for IndexBuffer {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for IndexBuffer {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GeometryKey {
    Triangles {
        vertex_format: wgt::VertexFormat,
        vertex_count: u32,
        first_vertex: u32,
        vertex_stride: u64,
        index_format: Option<wgt::IndexFormat>,
        index_count: Option<u32>,
        first_index: Option<u32>,
        index_buffer: Option<IndexBuffer>,
        transform: bool,
        flags: wgt::AccelerationStructureGeometryFlags,
    },
    Aabbs {
        primitive_count: u32,
        stride: u64,
        flags: wgt::AccelerationStructureGeometryFlags,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Signature {
    Blas(Vec<GeometryKey>),
    Tlas(Vec<u64>),
}

fn blas_signature(geometries: &ArcBlasGeometries) -> Option<Signature> {
    let keys = match geometries {
        ArcBlasGeometries::TriangleGeometries(entries) => entries
            .iter()
            .map(|mesh| {
                let index_buffer = match &mesh.index_buffer {
                    Some(buffer) if buffer.usage == wgt::BufferUsages::BLAS_INPUT => {
                        Some(IndexBuffer(Arc::downgrade(buffer)))
                    }
                    Some(_) => return None,
                    None => None,
                };
                Some(GeometryKey::Triangles {
                    vertex_format: mesh.size.vertex_format,
                    vertex_count: mesh.size.vertex_count,
                    first_vertex: mesh.first_vertex,
                    vertex_stride: mesh.vertex_stride,
                    index_format: mesh.size.index_format,
                    index_count: mesh.size.index_count,
                    first_index: mesh.first_index,
                    index_buffer,
                    transform: mesh.transform_buffer.is_some(),
                    flags: mesh.size.flags,
                })
            })
            .collect::<Option<Vec<_>>>()?,
        ArcBlasGeometries::AabbGeometries(entries) => entries
            .iter()
            .map(|entry| GeometryKey::Aabbs {
                primitive_count: entry.size.primitive_count,
                stride: entry.stride,
                flags: entry.size.flags,
            })
            .collect(),
    };
    Some(Signature::Blas(keys))
}

#[derive(Clone, Debug)]
struct Stamp {
    signature: Signature,
    queue: QueueKind,
    updates: u32,
}

impl Stamp {
    fn compatible(&self, signature: &Signature, queue: QueueKind) -> bool {
        self.queue == queue && &self.signature == signature
    }
}

/// Only successful submissions publish this history. A rejected or discarded
/// command buffer cannot make an unbuilt acceleration structure refittable.
#[derive(Debug, Default)]
pub(crate) struct RefitHistory(parking_lot::Mutex<Option<Stamp>>);

#[derive(Clone, Debug)]
enum Target {
    Blas(Arc<Blas>),
    Tlas(Arc<Tlas>),
}

impl Target {
    fn history(&self) -> &RefitHistory {
        match self {
            Self::Blas(blas) => &blas.refit_history,
            Self::Tlas(tlas) => &tlas.refit_history,
        }
    }

    fn key(&self) -> (bool, usize) {
        match self {
            Self::Blas(blas) => (false, Arc::as_ptr(blas) as usize),
            Self::Tlas(tlas) => (true, Arc::as_ptr(tlas) as usize),
        }
    }

    fn eligible(&self) -> bool {
        let (flags, mode) = match self {
            Self::Blas(blas) => (blas.flags, blas.update_mode),
            Self::Tlas(tlas) => (tlas.flags, tlas.update_mode),
        };
        mode == wgt::AccelerationStructureUpdateMode::PreferUpdate
            && flags.contains(wgt::AccelerationStructureFlags::ALLOW_UPDATE)
            && !flags.contains(wgt::AccelerationStructureFlags::ALLOW_COMPACTION)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RefitRecord {
    target: Target,
    stamp: Option<Stamp>,
    pub(crate) update: bool,
}

impl RefitRecord {
    fn previous(target: &Target, records: &RefitRecords) -> Option<Stamp> {
        match records.0.get(&target.key()) {
            Some(record) => record.stamp.clone(),
            None => target.history().0.lock().clone(),
        }
    }

    fn choose(
        target: Target,
        signature: Option<Signature>,
        queue: QueueKind,
        actions: &[AsAction],
    ) -> Self {
        let signature = signature.filter(|_| target.eligible());
        let previous = match actions.iter().rev().find_map(|action| match action {
            AsAction::Build(build) => build.refits.0.get(&target.key()),
            AsAction::UseTlas(_) => None,
        }) {
            Some(record) => record.stamp.clone(),
            None => target.history().0.lock().clone(),
        };
        // Periodic rebuild bounds the degradation of a repeatedly refitted BVH.
        const MAX_CONSECUTIVE_UPDATES: u32 = 32;
        let update = signature.as_ref().is_some_and(|signature| {
            previous.as_ref().is_some_and(|old| {
                old.compatible(signature, queue) && old.updates < MAX_CONSECUTIVE_UPDATES
            })
        });
        let stamp = signature.map(|signature| Stamp {
            signature,
            queue,
            updates: if update {
                previous.unwrap().updates + 1
            } else {
                0
            },
        });
        Self {
            target,
            stamp,
            update,
        }
    }

    pub(crate) fn blas(
        blas: Arc<Blas>,
        geometries: &ArcBlasGeometries,
        queue: QueueKind,
        actions: &[AsAction],
    ) -> Self {
        Self::choose(
            Target::Blas(blas),
            blas_signature(geometries),
            queue,
            actions,
        )
    }

    pub(crate) fn tlas(
        tlas: Arc<Tlas>,
        dependencies: &[Arc<Blas>],
        queue: QueueKind,
        actions: &[AsAction],
    ) -> Self {
        // Restrict refits to the same active instances in the same order.
        // Changes to transforms, custom indices, and masks are fine.
        let signature = (!dependencies.is_empty()
            && dependencies.iter().all(|blas| blas.handle != 0))
        .then(|| Signature::Tlas(dependencies.iter().map(|blas| blas.handle).collect()));
        Self::choose(Target::Tlas(tlas), signature, queue, actions)
    }

    pub(crate) fn raw_blas(blas: Arc<Blas>) -> Self {
        Self {
            target: Target::Blas(blas),
            stamp: None,
            update: false,
        }
    }

    pub(crate) fn raw_tlas(tlas: Arc<Tlas>) -> Self {
        Self {
            target: Target::Tlas(tlas),
            stamp: None,
            update: false,
        }
    }

    /// Check again in actual submit order (encoders may be finished out of order).
    /// Commit only after HAL submission succeeds.
    pub(crate) fn validate(
        &self,
        pending: &mut RefitRecords,
    ) -> Result<(), ValidateAsActionsError> {
        let mut record = self.clone();
        if self.update {
            let stamp = self.stamp.as_ref().unwrap();
            let previous = Self::previous(&self.target, pending);
            let Some(previous) =
                previous.filter(|old| old.compatible(&stamp.signature, stamp.queue))
            else {
                let ident = match &self.target {
                    Target::Blas(blas) => blas.error_ident(),
                    Target::Tlas(tlas) => tlas.error_ident(),
                };
                return Err(ValidateAsActionsError::IncompatibleRefit(ident));
            };
            record.stamp.as_mut().unwrap().updates = previous.updates.saturating_add(1);
        }
        pending.insert(record);
        Ok(())
    }

    fn commit(self) {
        if self.update {
            log::debug!(target: "wgpu_core::rt_refit", "{} update submitted",
                match &self.target { Target::Blas(_) => "BLAS", Target::Tlas(_) => "TLAS" });
        }
        *self.target.history().0.lock() = self.stamp;
    }
}
/// A submission-local overlay. The GPU history is published only after the
/// queue accepts the complete submission. Lookups are O(1) per structure.
#[derive(Clone, Debug, Default)]
pub(crate) struct RefitRecords(FastHashMap<(bool, usize), RefitRecord>);

impl RefitRecords {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        let mut records = Self::default();
        records.0.reserve(capacity);
        records
    }

    /// Returns true if this is the first build of the target in this batch.
    pub(crate) fn insert(&mut self, record: RefitRecord) -> bool {
        self.0.insert(record.target.key(), record).is_none()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &RefitRecord> {
        self.0.values()
    }

    pub(crate) fn commit(self) {
        for record in self.0.into_values() {
            record.commit();
        }
    }
}
