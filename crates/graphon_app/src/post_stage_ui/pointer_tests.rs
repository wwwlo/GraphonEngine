//! Real egui input, shared by the docked/floating post stack fixtures.
pub(crate) fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(crate) fn drag<T>(
    from: egui::Pos2,
    to: egui::Pos2,
    mut frame: impl FnMut(Vec<egui::Event>) -> T,
) {
    frame(vec![egui::Event::PointerMoved(from)]);
    frame(vec![button(from, true)]);
    // Cross the threshold while still over the grip, then cross the remaining rows.
    frame(vec![egui::Event::PointerMoved(from + egui::vec2(0., 2.))]);
    for step in 1..=12 {
        frame(vec![egui::Event::PointerMoved(
            from.lerp(to, step as f32 / 12.),
        )]);
    }
    frame(vec![button(to, false)]);
}

/// Find both row bounds in one paint pass: revealing them independently can
/// move the scroll offset underneath the first point, especially at 200%.
pub(crate) fn points(
    source: &str,
    target: &str,
    copies: usize,
    below: bool,
    mut frame: impl FnMut(Vec<egui::Event>) -> Vec<(String, egui::Rect)>,
) -> (egui::Pos2, egui::Pos2) {
    let scroll = egui::pos2(135., 210.);
    for direction in [-1., 1.] {
        for _ in 0..110 {
            let mut labels = frame(vec![]);
            for _ in 0..3 {
                labels = frame(vec![]);
            }
            let point = |name: &str| {
                let (_, r) = labels.iter().find(|(t, _)| t == name)?;
                labels
                    .iter()
                    .find(|(t, g)| t == "⠿" && (g.center().y - r.center().y).abs() < 4.)
                    .map(|(_, g)| g.center())
            };
            if labels.iter().filter(|(t, _)| t == source).count() >= copies {
                if let (Some(a), Some(b)) = (point(source), point(target)) {
                    return (a, b + egui::vec2(0., if below { 6. } else { -6. }));
                }
            }
            frame(vec![
                egui::Event::PointerMoved(scroll),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., direction * 42.),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ]);
        }
    }
    panic!("simultaneous sortable rows unavailable: {source:?} -> {target:?}");
}
