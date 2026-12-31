//! Same-thread exclusive CPU spans for the selected mesh-object inspector.
//! One sample covers all entered passes of one editor build, including discarded layout passes.
use std::{cell::RefCell, time::Instant};

#[repr(usize)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Selection,
    Draft,
    Transform,
    Lod,
    Surfaces,
    Material,
    Script,
    Physics,
    Other,
    Apply,
}
const SECTIONS: [Section; 10] = [
    Section::Selection,
    Section::Draft,
    Section::Transform,
    Section::Lod,
    Section::Surfaces,
    Section::Material,
    Section::Script,
    Section::Physics,
    Section::Other,
    Section::Apply,
];
const LABELS: [&str; 10] = [
    "Выбор / подготовка",
    "Создание ObjectEdits",
    "Transform",
    "LOD",
    "Поверхности",
    "Материал / Shader Graph",
    "Скрипт / Behavior",
    "Физика",
    "Прочее / оформление",
    "Применение / Undo",
];
pub(crate) const COLUMNS: &[&str] = &[
    "inspector_ui_build_id",
    "inspector_passes",
    "inspector_total_ms",
    "inspector_selection_ms",
    "inspector_draft_ms",
    "inspector_transform_ms",
    "inspector_lod_ms",
    "inspector_surfaces_ms",
    "inspector_material_ms",
    "inspector_script_ms",
    "inspector_physics_ms",
    "inspector_other_ms",
    "inspector_apply_ms",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Timings {
    passes: u32,
    ns: [u64; SECTIONS.len()],
    visited: u16,
}
impl Timings {
    fn add(&mut self, group: Section, nanos: u64) {
        let i = group as usize;
        self.visited |= 1 << i;
        self.ns[i] += nanos;
    }
    fn section_ms(self, group: Section) -> Option<f64> {
        (self.visited & (1 << group as usize) != 0).then(|| self.ns[group as usize] as f64 / 1e6)
    }
    fn total_ms(self) -> f64 {
        self.ns.iter().sum::<u64>() as f64 / 1e6
    }
    fn merge(&mut self, pass: Self) {
        self.passes += pass.passes;
        self.visited |= pass.visited;
        for (total, part) in self.ns.iter_mut().zip(pass.ns) {
            *total += part;
        }
    }
}

#[derive(Default)]
struct Recorder {
    enabled: bool,
    current: Option<(Section, Instant)>,
    object: bool,
    pass: Timings,
    frame: Timings,
}
impl Recorder {
    fn switch_at(&mut self, next: Option<Section>, now: Instant) -> Option<Section> {
        let previous = self.current.take().map(|(section, start)| {
            self.pass
                .add(section, now.duration_since(start).as_nanos() as u64);
            section
        });
        self.current = next.map(|section| (section, now));
        previous
    }
    fn close_panel(&mut self, now: Instant) {
        self.switch_at(None, now);
        if self.object {
            self.pass.passes = 1;
            self.frame.merge(self.pass);
        }
        self.pass = Timings::default();
        self.object = false;
    }
}
thread_local! { static LOCAL: RefCell<Recorder> = RefCell::new(Recorder::default()); }

pub(crate) fn begin_frame(capture: bool) {
    LOCAL.with_borrow_mut(|r| {
        *r = Recorder {
            enabled: capture,
            ..Default::default()
        }
    });
}
pub(crate) fn take_frame() -> Option<Timings> {
    LOCAL.with_borrow_mut(|r| {
        let frame = std::mem::take(r).frame;
        (frame.passes != 0).then_some(frame)
    })
}
pub(crate) struct Panel(bool);
pub(crate) fn panel() -> Panel {
    LOCAL.with_borrow_mut(|r| {
        if !r.enabled {
            return Panel(false);
        }
        debug_assert!(r.current.is_none());
        r.switch_at(Some(Section::Other), Instant::now());
        Panel(true)
    })
}
impl Drop for Panel {
    fn drop(&mut self) {
        if self.0 {
            LOCAL.with_borrow_mut(|r| r.close_panel(Instant::now()));
        }
    }
}
pub(crate) fn mark_object() {
    LOCAL.with_borrow_mut(|r| r.object = r.current.is_some());
}

pub(crate) struct Scope(Option<Section>);
pub(crate) fn scope(section: Section) -> Scope {
    LOCAL.with_borrow_mut(|r| match r.current {
        Some((active, _)) if active != section => Scope(r.switch_at(Some(section), Instant::now())),
        _ => Scope(None),
    })
}
impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(parent) = self.0 {
            LOCAL.with_borrow_mut(|r| {
                r.switch_at(Some(parent), Instant::now());
            });
        }
    }
}
pub(crate) fn section_ui(id: &str) -> Scope {
    let section = match id {
        "obj_transform" => Section::Transform,
        "obj_lod" => Section::Lod,
        "obj_surfaces" => Section::Surfaces,
        "obj_material" => Section::Material,
        "obj_script" | "node_script" | "obj_gameplay" => Section::Script,
        "obj_physics" | "obj_joints" | "vehicle_config_section" => Section::Physics,
        _ => return Scope(None), // Unmapped nested headers inherit their actual parent.
    };
    scope(section)
}

// The renderer only echoes the opaque ID of the actual submitted UiFrame. Build-side
// details stay in the editor; coalesced, paused, or overwritten samples are never guessed.
const PENDING: usize = 64;
#[derive(Clone, Copy, Default)]
struct Entry {
    id: u64,
    timing: Option<Timings>,
}
pub(crate) struct Sources {
    slots: [Entry; PENDING],
}
// Process-unique IDs also distinguish a rebuilt/reopened EditorUi and its old ReportSlot.
static NEXT_BUILD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
impl Default for Sources {
    fn default() -> Self {
        Self {
            slots: [Entry::default(); PENDING],
        }
    }
}
impl Sources {
    pub(crate) fn record(&mut self, timing: Option<Timings>) -> u64 {
        let id = NEXT_BUILD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.slots[id as usize % PENDING] = Entry { id, timing };
        id
    }
    pub(crate) fn get(&self, id: u64) -> Option<Timings> {
        let slot = &self.slots[id as usize % PENDING];
        (slot.id == id).then_some(slot.timing).flatten()
    }
}

pub(crate) fn csv(out: &mut String, id: Option<u64>, timing: Option<Timings>) {
    use std::fmt::Write as _;
    out.push(';');
    if let Some(id) = id {
        let _ = write!(out, "{id}");
    }
    let Some(t) = timing else {
        for _ in &COLUMNS[1..] {
            out.push(';');
        }
        return;
    };
    let _ = write!(out, ";{};{:.6}", t.passes, t.total_ms());
    for s in SECTIONS {
        out.push(';');
        if let Some(ms) = t.section_ms(s) {
            let _ = write!(out, "{ms:.6}");
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Summary {
    n: usize,
    p95: f64,
    p99: f64,
}
pub(crate) struct Percentiles {
    through: (u64, u64),
    values: [Summary; SECTIONS.len() + 1],
}
impl Percentiles {
    // User-triggered, never part of recording the inspector or every profiler repaint.
    pub(crate) fn calculate(
        through: (u64, u64),
        samples: impl Iterator<Item = Timings> + Clone,
    ) -> Self {
        let mut scratch = Vec::new();
        let values = std::array::from_fn(|i| {
            scratch.clear();
            scratch.extend(samples.clone().filter_map(|s| metric(s, i)));
            let n = scratch.len();
            if n == 0 {
                return Summary::default();
            }
            scratch.sort_unstable_by(f64::total_cmp);
            Summary {
                n,
                p95: scratch[(95 * n).div_ceil(100) - 1],
                p99: scratch[(99 * n).div_ceil(100) - 1],
            }
        });
        Self { through, values }
    }
}
fn metric(t: Timings, i: usize) -> Option<f64> {
    if i == 0 {
        Some(t.total_ms())
    } else {
        t.section_ms(SECTIONS[i - 1])
    }
}

pub(crate) fn show(ui: &mut egui::Ui, timing: Option<Timings>, p: Option<&Percentiles>) {
    if let Some(t) = timing {
        ui.label(format!("Проходы egui: {}", t.passes));
    } else {
        ui.small("Нет замера выбранного объекта в этом кадре.");
    }
    if let Some(p) = p {
        ui.small(format!(
            "Снимок p95/p99 по кадр {} (поток {})",
            p.through.1, p.through.0
        ));
    }
    for (i, label) in std::iter::once("Инспектор целиком")
        .chain(LABELS)
        .enumerate()
    {
        let current = timing.and_then(|t| metric(t, i));
        let summary = p.map(|p| p.values[i]).filter(|s| s.n > 0);
        // No dynamic rows or formatting for unvisited sections.
        if current.is_none() && summary.is_none() {
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(label);
            if let Some(ms) = current {
                ui.monospace(format!("{ms:.3} мс"));
            }
            if let Some(s) = summary {
                ui.small(format!(
                    "p95 {:.3} / p99 {:.3} мс · n={}",
                    s.p95, s.p99, s.n
                ));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn exclusive_scopes_sum_and_inactive_scopes_stay_missing() {
        let start = Instant::now();
        let at = |n| start + Duration::from_nanos(n);
        let mut r = Recorder::default();
        for _ in 0..2 {
            r.object = true;
            r.switch_at(Some(Section::Other), at(0));
            r.switch_at(Some(Section::Material), at(10));
            r.switch_at(Some(Section::Draft), at(30));
            r.switch_at(Some(Section::Material), at(50));
            r.switch_at(Some(Section::Other), at(80));
            r.close_panel(at(90));
        }
        assert_eq!(r.frame.passes, 2);
        assert_eq!(r.frame.ns[Section::Material as usize], 100);
        assert_eq!(r.frame.ns[Section::Draft as usize], 40);
        assert_eq!(r.frame.ns[Section::Other as usize], 40);
        assert_eq!(r.frame.ns.iter().sum::<u64>(), 180);
        assert_eq!(r.frame.section_ms(Section::Apply), None);
        // A non-object tab in another pass is not part of this object's measured work.
        r.switch_at(Some(Section::Other), at(0));
        r.close_panel(at(100));
        assert_eq!(r.frame.passes, 2);
    }

    #[test]
    fn hidden_or_paused_is_not_zero_and_stale_ids_never_alias() {
        begin_frame(true);
        {
            let _panel = panel();
            mark_object();
            let _scope = scope(Section::Physics);
        }
        let measured = take_frame().unwrap();
        begin_frame(true);
        assert!(take_frame().is_none());
        begin_frame(false);
        {
            let _panel = panel();
            mark_object();
            let _scope = scope(Section::Physics);
        }
        assert!(take_frame().is_none());
        let mut sources = Sources::default();
        let id = sources.record(Some(measured));
        assert_eq!(sources.get(id), Some(measured));
        while sources.get(id).is_some() {
            sources.record(Some(measured));
        }
        assert!(sources.get(id).is_none());
    }

    #[test]
    fn missing_vs_measured_zero_csv_and_conditional_percentiles() {
        let mut row = String::new();
        csv(&mut row, None, None);
        assert_eq!(row, ";".repeat(COLUMNS.len()));
        let mut t = Timings {
            passes: 1,
            ..Default::default()
        };
        t.add(Section::Apply, 0);
        row.clear();
        csv(&mut row, Some(77), Some(t));
        let fields: Vec<_> = row[1..].split(';').collect();
        assert_eq!(fields.len(), COLUMNS.len());
        assert_eq!(fields[0], "77");
        assert_eq!(fields[4], ""); // no edit draft visited
        assert_eq!(fields[fields.len() - 1], "0.000000"); // actually visited
        let mut other = Timings {
            passes: 1,
            ..Default::default()
        };
        other.add(Section::Selection, 1_000_000);
        let p = Percentiles::calculate((1, 2), [t, other].into_iter());
        assert_eq!(p.values[0].n, 2);
        assert_eq!(p.values[Section::Apply as usize + 1].n, 1);
        assert_eq!(p.values[Section::Selection as usize + 1].p99, 1.0);
    }

    // Layout guard: both ends of a densely populated section remain inside a narrow profiler.
    #[test]
    fn inspector_cpu_rows_visible_at_narrow_width() {
        let mut t = Timings {
            passes: 1,
            ..Default::default()
        };
        for s in SECTIONS {
            t.add(s, 1_200_000);
        }
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(235.0, 720.0),
            )),
            ..Default::default()
        };
        let p = Percentiles::calculate((0, 1), [t].into_iter());
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show(ui, Some(t), Some(&p));
            });
        });
        out.textures_delta.clear();
        for label in ["Инспектор целиком", "Применение / Undo"] {
            assert!(
                out.shapes.iter().any(|s| match &s.shape {
                    egui::epaint::Shape::Text(txt) if txt.galley.job.text == label => {
                        let bounds = txt.visual_bounding_rect();
                        s.clip_rect.contains_rect(bounds)
                    }
                    _ => false,
                }),
                "missing or clipped row: {label}"
            );
        }
    }
}
