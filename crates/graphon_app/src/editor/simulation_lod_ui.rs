use crate::world::alife::{SimulationEntityChannel, SimulationLodOverview};
use graphon_simulation::SimulationChannel;
fn channel_name(c: SimulationChannel) -> &'static str {
    match c {
        SimulationChannel::Behavior => "Поведение",
        SimulationChannel::Navigation => "Навигация",
        SimulationChannel::Physics => "Физика",
        SimulationChannel::Animation => "Анимация",
        SimulationChannel::Rendering => "Рендеринг",
        SimulationChannel::Perception => "Восприятие",
        SimulationChannel::Audio => "Аудио",
    }
}
pub(super) fn overview(ui: &mut egui::Ui, s: &SimulationLodOverview) {
    ui.strong("Simulation LOD — фактические уровни");
    ui.label(format!(
        "Такт {} · представлений {}",
        s.tick.get(),
        s.materialized
    ));
    egui::Grid::new("simulation_lod_counts")
        .striped(true)
        .show(ui, |ui| {
            for title in [
                "Канал",
                "Full",
                "Reduced",
                "Abstract",
                "Strategic",
                "Бюджет",
            ] {
                ui.strong(title);
            }
            ui.end_row();
            ui.label("Представление");
            for n in s.representation {
                ui.label(n.to_string());
            }
            ui.label("—");
            ui.end_row();
            for row in &s.channels {
                ui.label(channel_name(row.channel));
                if let Some(counts) = row.counts {
                    for n in counts {
                        ui.label(n.to_string());
                    }
                } else {
                    for _ in 0..4 {
                        ui.weak("—");
                    }
                }
                ui.label(if !row.adapter {
                    "нет адаптера".into()
                } else {
                    row.high_budget.map_or("—".into(), |n| n.to_string())
                })
                .on_hover_text(format!(
                    "Запрошено {}, разрешено {} (последний план)",
                    row.requested, row.allowed
                ));
                ui.end_row();
            }
        });
    let m = &s.metrics;
    ui.label(format!(
        "CPU: очередь {} · готово {} · отложено {} · возраст {} тактов",
        m.queue_depth, m.due_jobs, m.deferred_jobs, m.oldest_due_age
    ));
    ui.label(format!(
        "CPU: выбор {:.2} мс · снимок {:.2} мс · вычисления {:.2} мс · commit {:.2} мс",
        m.selection_nanos as f64 / 1e6,
        m.snapshot_nanos as f64 / 1e6,
        m.evaluate_nanos as f64 / 1e6,
        m.commit_nanos as f64 / 1e6
    ));
    let (b, pending, ready) = s.streaming;
    ui.label(format!("Streaming: в очереди {pending}/{} · готовы к присоединению {ready} · загрузка/attach/выгрузка за кадр {}/{}/{}",
        b.max_in_flight,b.max_loads_per_frame,b.max_attaches_per_frame,b.max_unloads_per_frame));
    ui.weak(format!("Пропущено записей журнала: {}", s.dropped_trace));
}
pub(super) fn entity_channels(ui: &mut egui::Ui, rows: &[SimulationEntityChannel]) {
    if rows.is_empty() {
        return;
    }
    ui.strong("Каналы выбранной сущности");
    egui::Grid::new("simulation_entity_channels")
        .striped(true)
        .show(ui, |ui| {
            for name in ["Канал", "Фактически", "Запрошено", "Причина"]
            {
                ui.strong(name);
            }
            ui.end_row();
            for row in rows {
                ui.label(channel_name(row.channel));
                ui.label(
                    row.actual
                        .map_or("не настроен".into(), |l| format!("{l:?}")),
                );
                ui.label(
                    row.decision
                        .map_or("—".into(), |d| format!("{:?}", d.desired)),
                );
                ui.label(if !row.adapter {
                    "нет адаптера".into()
                } else {
                    row.decision.map_or("—".into(), |d| {
                        format!(
                            "{:?}{}",
                            d.reason,
                            if d.allowed { "" } else { " (отложено)" }
                        )
                    })
                });
                ui.end_row();
            }
        });
}
