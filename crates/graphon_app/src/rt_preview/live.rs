//! Latest-only readback for the selected resource. The render and UI threads
//! share one mailbox, not an image cache per label or a queue of frame requests.
use super::{RtPreview, THROTTLE};
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Ticket {
    pub label: &'static str,
    pub scene: u64,
    epoch: u64,
}

#[derive(Default)]
pub(super) struct Mailbox {
    selected: Option<Ticket>,
    epoch: u64,
    pending: bool,
    last_copy: Option<Instant>,
    result: Option<Result<(u64, Arc<ColorImage>), &'static str>>,
}

impl Mailbox {
    fn select(&mut self, label: Option<&'static str>, scene: u64) {
        let target = label.map(|name| (name, scene));
        if self.selected.map(|t| (t.label, t.scene)) != target {
            self.epoch = self.epoch.wrapping_add(1);
            self.selected = label.map(|label| Ticket {
                label,
                scene,
                epoch: self.epoch,
            });
            self.result = None;
        }
        // All UI requests since the previous readback collapse into one.
        self.pending = self.selected.is_some();
    }

    pub(super) fn take_due(&mut self, now: Instant, rendered_scene: u64) -> Option<Ticket> {
        let ticket = self.selected?;
        if !self.pending
            || ticket.scene != rendered_scene
            || self
                .last_copy
                .is_some_and(|last| now.duration_since(last) < THROTTLE)
        {
            return None;
        }
        self.pending = false;
        self.last_copy = Some(now);
        Some(ticket)
    }

    pub(super) fn accepts(&self, ticket: Ticket) -> bool {
        self.selected == Some(ticket)
    }

    pub(super) fn publish(
        &mut self,
        ticket: Ticket,
        frame: u64,
        outcome: Result<ColorImage, &'static str>,
    ) {
        if self.accepts(ticket) {
            self.result = Some(outcome.map(|img| (frame, Arc::new(img))));
        }
    }

    fn image(&self, label: &str) -> Option<(u64, Arc<ColorImage>)> {
        self.selected.filter(|t| t.label == label)?;
        self.result.as_ref()?.as_ref().ok().cloned()
    }
}

impl RtPreview {
    /// Call while visible, or with None on deselection/close. Scene serials
    /// prevent a new selection from displaying an earlier scene's submission.
    pub fn select(&self, label: Option<&'static str>, scene: u64) {
        self.mailbox.lock().unwrap().select(label, scene);
    }

    pub fn status_text(&self, label: &str) -> &'static str {
        let state = self.mailbox.lock().unwrap();
        if state.selected.is_some_and(|t| t.label == label) {
            if let Some(Err(message)) = state.result.as_ref() {
                return message;
            }
        }
        "Миниатюра запрашивается…"
    }
}

/// One egui texture per panel; compare publication identity, not dimensions.
/// Arc identity stays unique while either side retains the old publication.
#[derive(Clone, Default)]
pub struct LivePreviewTexture {
    uploaded: Option<Arc<ColorImage>>,
    handle: Option<TextureHandle>,
    source_frame: Option<u64>,
}

impl LivePreviewTexture {
    /// Frame of the most recently displayed image. Only meaningful with a valid texture.
    pub fn source_frame(&self) -> Option<u64> {
        self.source_frame
    }

    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        rt: &RtPreview,
        label: &str,
    ) -> Option<&TextureHandle> {
        let (frame, current) = rt.mailbox.lock().unwrap().image(label)?;
        self.source_frame = Some(frame);
        if !self
            .uploaded
            .as_ref()
            .is_some_and(|last| Arc::ptr_eq(last, &current))
        {
            if let Some(handle) = &mut self.handle {
                handle.set(current.clone(), TextureOptions::NEAREST);
            } else {
                self.handle =
                    Some(ctx.load_texture("rt_preview", current.clone(), TextureOptions::NEAREST));
            }
            self.uploaded = Some(current);
        }
        self.handle.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn selection_discards_stale_results_on_aba_scene_and_close() {
        let mut state = Mailbox::default();
        let now = Instant::now();
        state.select(Some("depth"), 1);
        let old = state.take_due(now, 1).unwrap();
        state.select(Some("velocity"), 1);
        state.select(Some("depth"), 1);
        state.publish(old, 1, Ok(ColorImage::filled([1, 1], Color32::RED)));
        assert!(state.image("depth").is_none());
        let next = state.take_due(now + THROTTLE, 1).unwrap();
        state.publish(next, 2, Ok(ColorImage::filled([1, 1], Color32::BLUE)));
        assert_eq!(state.image("depth").unwrap().1.pixels[0], Color32::BLUE);
        assert!(state.image("velocity").is_none());
        state.select(Some("depth"), 2);
        // A new-scene UI may arrive before the first matching render frame.
        assert!(state.take_due(now + THROTTLE * 2, 1).is_none());
        assert!(state.take_due(now + THROTTLE * 2, 2).is_some());
        state.publish(next, 4, Err("obsolete"));
        assert!(state.result.is_none());
        state.select(None, 2);
        assert!(!state.pending);
        assert!(state.take_due(now + THROTTLE * 3, 2).is_none());
    }

    #[test]
    fn visible_requests_coalesce_and_are_globally_throttled() {
        let mut state = Mailbox::default();
        let now = Instant::now();
        for _ in 0..100 {
            state.select(Some("first"), 1);
        }
        assert!(state.take_due(now, 1).is_some());
        assert!(state.take_due(now + THROTTLE, 1).is_none());
        state.select(Some("B"), 1);
        state.select(Some("A"), 1);
        assert!(state.take_due(now, 1).is_none());
        assert_eq!(state.take_due(now + THROTTLE, 1).unwrap().label, "A");
    }

    #[test]
    fn texture_uploads_same_size_new_pixels_without_reallocating_or_idle_uploads() {
        let ctx = egui::Context::default();
        let rt = RtPreview::new();
        let mut live = LivePreviewTexture::default();
        rt.select(Some("depth"), 11);
        let mut texture_id = None;
        let now = Instant::now();
        for (i, (size, colour)) in [
            ([3, 3], Color32::RED),
            ([3, 3], Color32::BLUE),
            ([3, 2], Color32::GREEN),
        ]
        .into_iter()
        .enumerate()
        {
            rt.select(Some("depth"), 11);
            let mut mailbox = rt.mailbox.lock().unwrap();
            let ticket = mailbox.take_due(now + THROTTLE * i as u32, 11).unwrap();
            mailbox.publish(ticket, i as u64, Ok(ColorImage::filled(size, colour)));
            drop(mailbox);
            let texture = live.texture(&ctx, &rt, "depth").unwrap();
            let id = texture.id();
            assert_eq!(texture.size(), size);
            assert_eq!(*texture_id.get_or_insert(id), id);
            let mut delta = ctx.tex_manager().write().take_delta();
            let uploaded = delta.set.iter().any(|(key, changes)| {
                *key == id
                    && changes.iter().any(|delta| match &delta.image {
                        egui::ImageData::Color(c) => c.size == size && c.pixels[0] == colour,
                    })
            });
            delta.clear();
            assert!(uploaded, "new pixels must reach the texture manager");
            assert!(live.texture(&ctx, &rt, "velocity").is_none());
            assert!(live.texture(&ctx, &rt, "depth").is_some());
            let mut idle = ctx.tex_manager().write().take_delta();
            let uploaded_again = idle.set.iter().any(|(key, _)| *key == id);
            idle.clear();
            assert!(!uploaded_again);
            // An error must clear the thumbnail, not leave the previous result on screen.
            rt.mailbox
                .lock()
                .unwrap()
                .publish(ticket, i as u64, Err("unavailable"));
            assert!(live.texture(&ctx, &rt, "depth").is_none());
            assert_eq!(rt.status_text("depth"), "unavailable");
        }
    }
}
