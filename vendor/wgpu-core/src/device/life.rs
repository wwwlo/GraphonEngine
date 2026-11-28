use alloc::{sync::Arc, vec::Vec};

use smallvec::SmallVec;
use thiserror::Error;

use crate::{
    device::{
        queue::{EncoderInFlight, SubmittedWorkDoneClosure, TempResource},
        DeviceError,
    },
    ray_tracing::BlasCompactReadyPendingClosure,
    resource::{Blas, Buffer, QuerySet, Texture, Trackable},
    snatch::SnatchGuard,
    QueueKind, SubmissionIndex,
};

/// A command submitted to the GPU for execution.
///
/// ## Keeping resources alive while the GPU is using them
///
/// [`wgpu_hal`] requires that, when a command is submitted to a queue, all the
/// resources it uses must remain alive until it has finished executing.
///
/// [`wgpu_hal`]: hal
struct ActiveSubmission {
    /// The index of the submission we track.
    ///
    /// When the fence of the queue named by [`Self::kind`] has a value greater
    /// than or equal to this, our queue submission has completed.
    index: SubmissionIndex,

    /// The queue this submission was made on.
    ///
    /// Both queues share one monotonically increasing submission counter, so
    /// completion must be checked against the fence of this particular queue.
    kind: QueueKind,

    /// Buffers to be mapped once this submission has completed.
    mapped: Vec<Arc<Buffer>>,

    /// BLASes to have their compacted size read back once this submission has completed.
    compact_read_back: Vec<Arc<Blas>>,

    /// Command buffers used by this submission, and the encoder that owns them.
    ///
    /// [`wgpu_hal::Queue::submit`] requires the submitted command buffers to
    /// remain alive until the submission has completed execution. Command
    /// encoders double as allocation pools for command buffers, so holding them
    /// here and cleaning them up in [`LifetimeTracker::triage_submissions`]
    /// satisfies that requirement.
    ///
    /// Once this submission has completed, the command buffers are reset and
    /// the command encoder is recycled.
    ///
    /// [`wgpu_hal::Queue::submit`]: hal::Queue::submit
    encoders: Vec<EncoderInFlight>,

    /// List of queue "on_submitted_work_done" closures to be called once this
    /// submission has completed.
    work_done_closures: SmallVec<[SubmittedWorkDoneClosure; 1]>,
}

impl ActiveSubmission {
    /// Returns true if this submission contains the given buffer.
    ///
    /// This only uses constant-time operations.
    pub fn contains_buffer(&self, buffer: &Buffer) -> bool {
        for encoder in &self.encoders {
            // The ownership location of buffers depends on where the command encoder
            // came from. If it is the staging command encoder on the queue, it is
            // in the pending buffer list. If it came from a user command encoder,
            // it is in the tracker.

            if encoder.trackers.buffers.contains(buffer) {
                return true;
            }

            if encoder
                .pending_buffers
                .contains_key(&buffer.tracker_index())
            {
                return true;
            }
        }

        false
    }

    /// Returns true if this submission contains the given texture.
    ///
    /// This only uses constant-time operations.
    pub fn contains_texture(&self, texture: &Texture) -> bool {
        for encoder in &self.encoders {
            // The ownership location of textures depends on where the command encoder
            // came from. If it is the staging command encoder on the queue, it is
            // in the pending buffer list. If it came from a user command encoder,
            // it is in the tracker.

            if encoder.trackers.textures.contains(texture) {
                return true;
            }

            if encoder
                .pending_textures
                .contains_key(&texture.tracker_index())
            {
                return true;
            }
        }

        false
    }

    /// Returns true if this submission contains the given blas.
    ///
    /// This only uses constant-time operations.
    pub fn contains_blas(&self, blas: &Blas) -> bool {
        for encoder in &self.encoders {
            if encoder.trackers.blas_s.contains(blas) {
                return true;
            }

            if encoder.pending_blas_s.contains_key(&blas.tracker_index()) {
                return true;
            }
        }

        false
    }

    pub fn contains_query_set(&self, query_set: &QuerySet) -> bool {
        for encoder in &self.encoders {
            if encoder.trackers.query_sets.contains(query_set) {
                return true;
            }
        }

        false
    }
}

#[derive(Clone, Debug, Error)]
#[non_exhaustive]
pub enum WaitIdleError {
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error("Tried to wait using a submission index ({0}) that has not been returned by a successful submission (last successful submission: {1})")]
    WrongSubmissionIndex(SubmissionIndex, SubmissionIndex),
    #[error("Timed out trying to wait for the given submission index.")]
    Timeout,
}

impl WaitIdleError {
    pub fn to_poll_error(&self) -> Option<wgt::PollError> {
        match self {
            WaitIdleError::Timeout => Some(wgt::PollError::Timeout),
            &WaitIdleError::WrongSubmissionIndex(a, b) => {
                Some(wgt::PollError::WrongSubmissionIndex(a, b))
            }
            _ => None,
        }
    }
}

/// Resource tracking for a device.
///
/// ## Host mapping buffers
///
/// A buffer cannot be mapped until all active queue submissions that use it
/// have completed. To that end:
///
/// -   Each buffer's `ResourceInfo::submission_index` records the index of the
///     most recent queue submission that uses that buffer.
///
/// -   When the device is polled, the following `LifetimeTracker` methods decide
///     what should happen next:
///
///     1)  `triage_submissions` moves entries in `self.active[i]` for completed
///         submissions to `self.ready_to_map`.  At this point, both
///         `self.active` and `self.ready_to_map` are up to date with the given
///         submission index.
///
///     2)  `handle_mapping` drains `self.ready_to_map` and actually maps the
///         buffers, collecting a list of notification closures to call.
///
/// Only calling `Global::buffer_map_async` clones a new `Arc` for the
/// buffer. This new `Arc` is only dropped by `handle_mapping`.
pub(crate) struct LifetimeTracker {
    /// Resources used by queue submissions still in flight. One entry per
    /// submission, with older submissions appearing before younger.
    ///
    /// Entries are added by `track_submission` and drained by
    /// `LifetimeTracker::triage_submissions`. Lots of methods contribute data
    /// to particular entries.
    active: Vec<ActiveSubmission>,

    /// Buffers the user has asked us to map, and which are not used by any
    /// queue submission still in flight.
    ready_to_map: Vec<Arc<Buffer>>,

    /// BLASes the user has asked us to prepare to compact, and which are not used by any
    /// queue submission still in flight.
    ready_to_compact: Vec<Arc<Blas>>,

    /// Queue "on_submitted_work_done" closures that were initiated for while there is no
    /// currently pending submissions. These cannot be immediately invoked as they
    /// must happen _after_ all mapped buffer callbacks are mapped, so we defer them
    /// here until the next time the device is maintained.
    work_done_closures: SmallVec<[SubmittedWorkDoneClosure; 1]>,

    /// Resources whose last uses are still in flight.
    ///
    /// A resource may be used by submissions on both queues, and those
    /// submissions can finish out of order. Waiting for a single submission
    /// index is therefore not enough: the resource is only destroyed once
    /// *every* tracked submission that used it has finished.
    pending_destruction: Vec<PendingDestruction>,

    /// Buffers whose mapping waits for every tracked submission that uses
    /// them, on either queue.
    pending_maps: Vec<PendingMap>,
}

struct PendingMap {
    buffer: Arc<Buffer>,
    /// Submission indices that still use the buffer (possibly on both queues).
    indices: SmallVec<[SubmissionIndex; 2]>,
}

struct PendingDestruction {
    temp: TempResource,
    /// Submission indices (on possibly different queues) that still use the
    /// resource. Empty means it can be destroyed.
    indices: SmallVec<[SubmissionIndex; 2]>,
}

impl LifetimeTracker {
    pub fn new() -> Self {
        Self {
            active: Vec::new(),
            ready_to_map: Vec::new(),
            ready_to_compact: Vec::new(),
            work_done_closures: SmallVec::new(),
            pending_destruction: Vec::new(),
            pending_maps: Vec::new(),
        }
    }

    /// Return true if there are no queue submissions still in flight and no
    /// resource is waiting for a submission to finish before destruction.
    pub fn queue_empty(&self) -> bool {
        self.active.is_empty()
            && self.pending_destruction.is_empty()
            && self.pending_maps.is_empty()
    }

    /// The highest submission index tracked for `kind`, if any.
    ///
    /// Used to wait for the *other* queue after a `PollType::Wait` on one
    /// queue, so a wait can never leave the other queue with active work.
    pub fn latest_submission_index(&self, kind: QueueKind) -> Option<SubmissionIndex> {
        self.active
            .iter()
            .rev()
            .find(|a| a.kind == kind)
            .map(|a| a.index)
    }

    /// Start tracking resources associated with a new queue submission.
    pub fn track_submission(
        &mut self,
        index: SubmissionIndex,
        kind: QueueKind,
        encoders: Vec<EncoderInFlight>,
    ) {
        self.active.push(ActiveSubmission {
            index,
            kind,
            mapped: Vec::new(),
            compact_read_back: Vec::new(),
            encoders,
            work_done_closures: SmallVec::new(),
        });
    }

    /// Schedule a buffer for mapping.
    ///
    /// The buffer will be added either to a pending submission, or to `self.ready_to_map`.
    /// If it is added to a pending submission, returns the index of that submission.
    pub(crate) fn map(&mut self, buffer: &Arc<Buffer>) -> Option<SubmissionIndex> {
        // A buffer can be used by submissions on both queues, which may
        // finish out of order, so the mapping has to wait for all of them.
        let indices: SmallVec<[SubmissionIndex; 2]> = self
            .active
            .iter()
            .filter(|a| a.contains_buffer(buffer))
            .map(|a| a.index)
            .collect();

        let latest = indices.iter().copied().max();
        if indices.is_empty() {
            self.ready_to_map.push(buffer.clone());
        } else {
            self.pending_maps.push(PendingMap {
                buffer: buffer.clone(),
                indices,
            });
        }
        latest
    }

    pub(crate) fn prepare_compact(&mut self, blas: &Arc<Blas>) -> Option<SubmissionIndex> {
        // Determine which BLASes are ready to map, and which must wait for the GPU.
        let submission = self.active.iter_mut().rev().find(|a| a.contains_blas(blas));

        let maybe_submission_index = submission.as_ref().map(|s| s.index);

        submission
            .map_or(&mut self.ready_to_compact, |a| &mut a.compact_read_back)
            .push(blas.clone());

        maybe_submission_index
    }

    /// Sort out the consequences of completed submissions.
    ///
    /// `is_done` is asked whether a submission on the given queue has
    /// completed; both queues have independent fences and submissions can
    /// finish out of order across queues, so this cannot be a simple prefix
    /// check.
    ///
    /// -   Buffers used by those submissions are now ready to map, if requested.
    ///     Add any buffers in the submission's [`mapped`] list to
    ///     [`self.ready_to_map`], where [`LifetimeTracker::handle_mapping`]
    ///     will find them.
    ///
    /// Return a list of [`SubmittedWorkDoneClosure`]s to run.
    ///
    /// [`mapped`]: ActiveSubmission::mapped
    /// [`self.ready_to_map`]: LifetimeTracker::ready_to_map
    /// [`SubmittedWorkDoneClosure`]: crate::device::queue::SubmittedWorkDoneClosure
    #[must_use]
    pub fn triage_submissions(
        &mut self,
        mut is_done: impl FnMut(QueueKind, SubmissionIndex) -> bool,
    ) -> SmallVec<[SubmittedWorkDoneClosure; 1]> {
        profiling::scope!("triage_submissions");

        debug_assert!(self.active.is_sorted_by_key(|a| a.index));

        let mut work_done_closures: SmallVec<_> = self.work_done_closures.drain(..).collect();
        let mut done_indices: SmallVec<[SubmissionIndex; 4]> = SmallVec::new();
        let mut index = 0;
        while index < self.active.len() {
            if !is_done(self.active[index].kind, self.active[index].index) {
                index += 1;
                continue;
            }
            let a = self.active.remove(index);
            done_indices.push(a.index);
            self.ready_to_map.extend(a.mapped);
            self.ready_to_compact.extend(a.compact_read_back);
            for encoder in a.encoders {
                // This involves actually decrementing the ref count of all command buffer
                // resources, so can be _very_ expensive.
                profiling::scope!("drop command buffer trackers");
                drop(encoder);
            }
            work_done_closures.extend(a.work_done_closures);
        }

        // Release buffer mappings that were waiting for *all* their uses.
        if !done_indices.is_empty() && !self.pending_maps.is_empty() {
            let mut index = 0;
            while index < self.pending_maps.len() {
                self.pending_maps[index]
                    .indices
                    .retain(|pending| !done_indices.contains(pending));
                if self.pending_maps[index].indices.is_empty() {
                    let pending = self.pending_maps.swap_remove(index);
                    self.ready_to_map.push(pending.buffer);
                } else {
                    index += 1;
                }
            }
        }

        // Release resources that were waiting for *all* their users.
        if !done_indices.is_empty() && !self.pending_destruction.is_empty() {
            let mut index = 0;
            while index < self.pending_destruction.len() {
                self.pending_destruction[index]
                    .indices
                    .retain(|pending| !done_indices.contains(pending));
                if self.pending_destruction[index].indices.is_empty() {
                    let pending = self.pending_destruction.swap_remove(index);
                    drop(pending.temp);
                } else {
                    index += 1;
                }
            }
        }
        work_done_closures
    }

    /// The queue a tracked submission index was submitted on.
    pub fn submission_kind(&self, index: SubmissionIndex) -> Option<QueueKind> {
        self.active
            .iter()
            .find(|a| a.index == index)
            .map(|a| a.kind)
    }

    /// Schedule `temp_resource` for destruction once every submission in
    /// `indices` has finished.
    ///
    /// `indices` must contain every active submission that uses the resource;
    /// submissions on the two queues can finish out of order, so a single
    /// index (for example, the global maximum) is not sufficient.
    pub fn schedule_resource_destruction(
        &mut self,
        temp_resource: TempResource,
        indices: SmallVec<[SubmissionIndex; 2]>,
    ) {
        if indices.is_empty() {
            // Not used by any in-flight submission.
            drop(temp_resource);
            return;
        }
        self.pending_destruction.push(PendingDestruction {
            temp: temp_resource,
            indices,
        });
    }

    /// Every active submission index that contains `buffer`, on any queue.
    pub fn submission_indices_containing_buffer(
        &self,
        buffer: &Buffer,
    ) -> SmallVec<[SubmissionIndex; 2]> {
        self.active
            .iter()
            .filter(|submission| submission.contains_buffer(buffer))
            .map(|submission| submission.index)
            .collect()
    }

    /// Every active submission index that contains `texture`, on any queue.
    pub fn submission_indices_containing_texture(
        &self,
        texture: &Texture,
    ) -> SmallVec<[SubmissionIndex; 2]> {
        self.active
            .iter()
            .filter(|submission| submission.contains_texture(texture))
            .map(|submission| submission.index)
            .collect()
    }

    /// Every active submission index that contains `query_set`, on any queue.
    pub fn submission_indices_containing_query_set(
        &self,
        query_set: &QuerySet,
    ) -> SmallVec<[SubmissionIndex; 2]> {
        self.active
            .iter()
            .filter(|submission| submission.contains_query_set(query_set))
            .map(|submission| submission.index)
            .collect()
    }

    pub fn add_work_done_closure(
        &mut self,
        closure: SubmittedWorkDoneClosure,
    ) -> Option<SubmissionIndex> {
        match self.active.last_mut() {
            Some(active) => {
                active.work_done_closures.push(closure);
                Some(active.index)
            }
            // We must defer the closure until all previously occurring map_async closures
            // have fired. This is required by the spec.
            None => {
                self.work_done_closures.push(closure);
                None
            }
        }
    }

    /// Map the buffers in `self.ready_to_map`.
    ///
    /// Return a list of mapping notifications to send.
    ///
    /// See the documentation for [`LifetimeTracker`] for details.
    #[must_use]
    pub(crate) fn handle_mapping(
        &mut self,
        snatch_guard: &SnatchGuard,
    ) -> Vec<super::BufferMapPendingClosure> {
        if self.ready_to_map.is_empty() {
            return Vec::new();
        }
        let mut pending_callbacks: Vec<super::BufferMapPendingClosure> =
            Vec::with_capacity(self.ready_to_map.len());

        for buffer in self.ready_to_map.drain(..) {
            match buffer.map(snatch_guard) {
                Some(cb) => pending_callbacks.push(cb),
                None => continue,
            }
        }
        pending_callbacks
    }
    /// Read back compact sizes from the BLASes in `self.ready_to_compact`.
    ///
    /// Return a list of mapping notifications to send.
    ///
    /// See the documentation for [`LifetimeTracker`] for details.
    #[must_use]
    pub(crate) fn handle_compact_read_back(&mut self) -> Vec<BlasCompactReadyPendingClosure> {
        if self.ready_to_compact.is_empty() {
            return Vec::new();
        }
        let mut pending_callbacks: Vec<BlasCompactReadyPendingClosure> =
            Vec::with_capacity(self.ready_to_compact.len());

        for blas in self.ready_to_compact.drain(..) {
            match blas.read_back_compact_size() {
                Some(cb) => pending_callbacks.push(cb),
                None => continue,
            }
        }
        pending_callbacks
    }
}

#[cfg(test)]
mod two_queue_tests {
    use super::*;

    fn empty_encoders() -> Vec<EncoderInFlight> {
        Vec::new()
    }

    #[test]
    fn triage_is_per_queue_and_queue_empty_requires_both() {
        let mut tracker = LifetimeTracker::new();
        tracker.track_submission(1, QueueKind::Graphics, empty_encoders());
        tracker.track_submission(2, QueueKind::Compute, empty_encoders());
        tracker.track_submission(3, QueueKind::Graphics, empty_encoders());

        // Only the first graphics submission has finished.
        let closures =
            tracker.triage_submissions(|kind, index| kind == QueueKind::Graphics && index <= 1);
        assert!(closures.is_empty());
        assert!(!tracker.queue_empty(), "compute work is still in flight");

        // The compute submission can finish before the later graphics one; it
        // must be removed without draining the not-yet-finished graphics
        // submission.
        let _ = tracker.triage_submissions(|kind, index| kind == QueueKind::Compute && index == 2);
        assert!(!tracker.queue_empty());
        assert_eq!(tracker.active.len(), 1);
        assert_eq!(tracker.active[0].index, 3);
        assert_eq!(tracker.active[0].kind, QueueKind::Graphics);

        let _ = tracker.triage_submissions(|kind, index| kind == QueueKind::Graphics && index == 3);
        assert!(tracker.queue_empty());
    }

    #[test]
    fn latest_submission_index_is_tracked_per_queue() {
        let mut tracker = LifetimeTracker::new();
        tracker.track_submission(1, QueueKind::Graphics, empty_encoders());
        tracker.track_submission(2, QueueKind::Compute, empty_encoders());
        tracker.track_submission(3, QueueKind::Graphics, empty_encoders());

        assert_eq!(
            tracker.latest_submission_index(QueueKind::Graphics),
            Some(3)
        );
        assert_eq!(tracker.latest_submission_index(QueueKind::Compute), Some(2));
        assert_eq!(tracker.submission_kind(2), Some(QueueKind::Compute));

        // After the compute queue drains, waiting on the other queue has no
        // extra work to do.
        let _ = tracker.triage_submissions(|kind, index| kind == QueueKind::Compute && index == 2);
        assert_eq!(tracker.latest_submission_index(QueueKind::Compute), None);
    }
}
