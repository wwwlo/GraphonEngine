//! Игровое взаимодействие: ближайший физический хит, фокус и грань ввода.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
pub(super) struct InteractionFocus {
    pub target: u64,
    actor: u64,
    collider: u64,
    distance: f32,
    point: Vec3,
}

impl World {
    fn interaction_actor(&self) -> u64 {
        let mut current = self
            .play_source_camera_id()
            .and_then(|id| self.parent_of_id(id));
        let mut visited = BTreeSet::new();
        while let Some(id) = current {
            if !visited.insert(id) {
                break;
            }
            if self.instances.iter().any(|object| object.id == id) {
                return id;
            }
            current = self.parent_of_id(id);
        }
        0
    }

    /// Разрешить физическое тело в ближайший компонент на нём/предке.
    fn interactable_target(&self, collider: u64, distance: f32) -> Option<u64> {
        let mut current = Some(collider);
        let mut visited = BTreeSet::new();
        while let Some(id) = current {
            if !visited.insert(id) {
                return None;
            }
            if let Some(object) = self.instances.iter().find(|object| object.id == id) {
                if !object.enabled || object.nav_source {
                    return None;
                }
                if let Some(component) = &object.interactable {
                    let reach = component.reach();
                    return (reach > 0.0 && distance <= reach).then_some(id);
                }
            }
            current = self.parent_of_id(id);
        }
        None
    }

    fn trace_interaction(&mut self) -> Option<InteractionFocus> {
        let reach = self
            .instances
            .iter()
            .filter(|object| object.enabled && !object.nav_source)
            .filter_map(|object| object.interactable.as_ref())
            .map(crate::scene::Interactable::reach)
            .fold(0.0f32, f32::max);
        if reach <= 0.0 {
            return None;
        }
        let actor = self.interaction_actor();
        let origin = self.play_cam.pos;
        let direction = camera_dir(self.play_cam.yaw, self.play_cam.pitch);
        // Стена должна закрывать кнопку независимо от матрицы слоёв.
        let (collider, distance, _) = self.play_physics.as_mut()?.cast_ray_masked_ex(
            origin,
            direction,
            reach,
            u16::MAX,
            (actor != 0).then_some(actor),
        )?;
        let target = self.interactable_target(collider, distance)?;
        Some(InteractionFocus {
            target,
            actor,
            collider,
            distance,
            point: origin + direction * distance,
        })
    }

    /// Read-only diagnostic for the Inspector; does not execute graph nodes.
    pub(crate) fn interaction_requirement_error(
        &self,
        target: u64,
        component: &crate::scene::Interactable,
    ) -> Option<&'static str> {
        let name = component.require_var.trim();
        if !name.is_empty() {
            if let Some(error) =
                self.interaction_flag_error(target, name, component.invert_requirement)
            {
                return Some(error);
            }
        }
        self.puzzle_condition_error(target)
    }

    pub(super) fn puzzle_condition_error(&self, target: u64) -> Option<&'static str> {
        use crate::scene::GameplayValue;
        let condition = self
            .instances
            .iter()
            .find(|object| object.id == target)?
            .gameplay
            .get("PuzzleCondition")?;
        let source = match condition.get("actor") {
            Some(GameplayValue::Entity(0)) | None => target,
            Some(GameplayValue::Entity(id)) if self.entity_exists(*id) => *id,
            _ => return Some("Не найден объект условия"),
        };
        let Some(GameplayValue::String(variable)) = condition.get("variable") else {
            return Some("Не задана переменная условия");
        };
        if variable.trim().is_empty() {
            return Some("Не задана переменная условия");
        }
        let invert = match condition.get("invert") {
            Some(GameplayValue::Bool(value)) => *value,
            None => false,
            _ => return Some("Неверный тип инверсии условия"),
        };
        self.interaction_flag_error(source, variable.trim(), invert)
    }

    fn interaction_flag_error(
        &self,
        source: u64,
        name: &str,
        invert: bool,
    ) -> Option<&'static str> {
        use crate::behavior_graph::{BgRuntime, BgValue};
        let mut matches = self
            .play_bg
            .iter()
            .filter(|graph| graph.entity == source)
            .filter_map(|graph| {
                let index = BgRuntime::var_index(&graph.plan, name)?;
                graph.rt.vars.get(index)
            });
        let value = matches.next();
        if matches.next().is_some() {
            return Some("Имя переменной встречается в нескольких графах");
        }
        match value {
            Some(BgValue::Bool(value)) if *value != invert => None,
            Some(BgValue::Bool(_)) => Some("Условие не выполнено"),
            _ => Some("Булева переменная Behavior Graph не найдена"),
        }
    }

    /// The hit is available in Play, so the editor can display the actual
    /// collider and distance without recasting or mutating physics.
    pub(crate) fn interaction_trace(&self, target: u64) -> Option<(f32, u64)> {
        self.interaction_focus
            .filter(|focus| focus.target == target)
            .map(|focus| (focus.distance, focus.collider))
    }

    fn emit_interaction(&mut self, name: &str, focus: InteractionFocus) {
        self.queue_play_event(GameEvent::Custom {
            name: name.into(),
            sender: focus.actor,
            target: focus.target,
            f32: focus.distance,
            flag: false,
            vec3: focus.point.to_array(),
            entity: focus.collider,
        });
    }

    pub(crate) fn update_interaction(&mut self) {
        if self.inspect_session.is_some() {
            if let Some(focus) = self.interaction_focus.take() {
                self.emit_interaction("interaction-focus-exit", focus);
            }
            // Enforce inspection view after graph and Timeline camera steps.
            self.apply_inspection_camera();
            return;
        }
        let next = if self.playing && self.player_control_enabled {
            self.trace_interaction()
        } else {
            None
        };
        let previous = self.interaction_focus;
        self.interaction_focus = next;
        if previous.map(|focus| focus.target) != next.map(|focus| focus.target) {
            if let Some(focus) = previous {
                self.emit_interaction("interaction-focus-exit", focus);
            }
            if let Some(focus) = next {
                self.emit_interaction("interaction-focus-enter", focus);
            }
        }
        let Some(focus) = next else {
            return;
        };
        let Some(component) = self
            .instances
            .iter()
            .find(|object| object.id == focus.target)
            .and_then(|object| object.interactable.as_ref())
        else {
            return;
        };
        if !self.play_input_state.pressed(&component.action) {
            return;
        }
        // Keep authoring data separate from the event transport. A condition
        // is evaluated on the target's Behavior Graph, never on a UI widget.
        let rejected = self
            .interaction_requirement_error(focus.target, component)
            .is_some();
        let kind = component.kind;
        let one_shot = component.one_shot;
        let success_event = component.success_event.clone();
        let failure_event = component.failure_event.clone();
        if rejected {
            self.emit_interaction("interaction-failed", focus);
            let name = failure_event.trim();
            if !name.is_empty() && name != "interaction-failed" {
                self.emit_interaction(name, focus);
            }
            return;
        }
        // Execute authorable Pickup/Lock actions before emitting success or
        // consuming the one-shot interaction. A failed transfer must not
        // change the interactive object or report a successful action.
        let (inventory_event, mechanism_event) = match (|| {
            let mechanism = self.prepare_mechanism_interaction(focus.target, kind)?;
            let inventory_event = if kind == crate::scene::InteractionKind::Inspect {
                self.begin_inspection(focus.actor, focus.target)
            } else {
                self.apply_inventory_interaction(focus.actor, focus.target, kind)
            }?;
            let mechanism_event = match mechanism {
                Some(activation) => self.activate_mechanism(activation)?,
                None => None,
            };
            Ok::<_, String>((inventory_event, mechanism_event))
        })() {
            Ok(events) => events,
            Err(error) => {
                log::debug!(
                    "interaction #{}, gameplay action rejected: {error}",
                    focus.target
                );
                self.emit_interaction("interaction-failed", focus);
                let name = failure_event.trim();
                if !name.is_empty() && name != "interaction-failed" {
                    self.emit_interaction(name, focus);
                }
                let denied = self
                    .instances
                    .iter()
                    .find(|object| object.id == focus.target)
                    .and_then(|object| object.gameplay.get("Lock"))
                    .and_then(|fields| fields.get("denied_event"))
                    .and_then(|value| match value {
                        crate::scene::GameplayValue::String(value) => Some(value.clone()),
                        _ => None,
                    });
                if let Some(denied) = denied {
                    let denied = denied.trim();
                    if !denied.is_empty() && denied != "interaction-failed" && denied != name {
                        self.emit_interaction(denied, focus);
                    }
                }
                return;
            }
        };
        // Сейв сохраняет одноразовость, Stop откатывает снимок Play.
        if one_shot {
            if let Some(component) = self
                .instances
                .iter_mut()
                .find(|object| object.id == focus.target)
                .and_then(|object| object.interactable.as_mut())
            {
                component.enabled = false;
            }
        }
        // Preserve the original generic event for existing .geb graphs.
        self.emit_interaction("interact", focus);
        self.emit_interaction(kind.event_name(), focus);
        let name = success_event.trim();
        if !name.is_empty() && name != "interact" && name != kind.event_name() {
            self.emit_interaction(name, focus);
        }
        for event in [inventory_event, mechanism_event].into_iter().flatten() {
            let event = event.trim();
            if !event.is_empty()
                && event != "interact"
                && event != kind.event_name()
                && event != name
            {
                self.emit_interaction(event, focus);
            }
        }
    }
}
