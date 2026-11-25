//! Структурная проверка `.gui` без загрузки ассетов и файлового IO.
//!
//! Ошибки описывают данные, которые ломают адресацию или воспроизведение;
//! предупреждения отмечают пустые сущности, которые можно безопасно дозаполнить.

use crate::model::{AnimValue, Component, UiDocument, UiParam, UiValue};
use crate::runtime::UiRuntime;
use crate::text::CosmicFonts;
use std::collections::{HashMap, HashSet};

/// Серьёзность замечания к UI-документу.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiIssueSeverity {
    Error,
    Warning,
}

/// Замечание валидатора с необязательными координатами для перехода в редакторе.
/// `track` — нулевой индекс трека внутри выбранной анимации.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiIssue {
    pub severity: UiIssueSeverity,
    pub element: Option<String>,
    pub animation: Option<String>,
    pub track: Option<usize>,
    pub message: String,
}

impl UiIssue {
    fn new(severity: UiIssueSeverity, message: impl Into<String>) -> Self {
        Self {
            severity,
            element: None,
            animation: None,
            track: None,
            message: message.into(),
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self::new(UiIssueSeverity::Error, message)
    }

    fn warning(message: impl Into<String>) -> Self {
        Self::new(UiIssueSeverity::Warning, message)
    }

    fn at_element(mut self, name: &str) -> Self {
        self.element = Some(name.to_string());
        self
    }

    fn at_animation(mut self, name: &str) -> Self {
        self.animation = Some(name.to_string());
        self
    }

    fn at_track(mut self, index: usize) -> Self {
        self.track = Some(index);
        self
    }
}

impl UiDocument {
    /// Проверить структуру и адресацию анимаций. Порядок замечаний
    /// детерминирован порядком полей и векторов документа. Пустой CosmicFonts
    /// достаточен: `get_property` только читает типизированную модель.
    pub fn validate(&self) -> Vec<UiIssue> {
        let mut issues = Vec::new();
        validate_params(&self.params, None, &mut issues);

        let mut first_elements = HashMap::new();
        for element in &self.elements {
            if element.name.is_empty() {
                issues.push(UiIssue::error("элемент с пустым именем"));
            }
            if first_elements
                .insert(element.name.clone(), self.find(&element.name).unwrap_or(0))
                .is_some()
            {
                issues.push(
                    UiIssue::error(format!("повторяющееся имя элемента «{}»", element.name))
                        .at_element(&element.name),
                );
            }
            for component in &element.components {
                match component {
                    Component::Tabs(tabs) if tabs.active >= tabs.labels.len() => {
                        issues.push(
                            UiIssue::error(format!(
                                "Tabs: активная вкладка {} вне диапазона (всего {})",
                                tabs.active,
                                tabs.labels.len()
                            ))
                            .at_element(&element.name),
                        );
                    }
                    Component::Dropdown(dropdown)
                        if dropdown.selected >= dropdown.options.len() =>
                    {
                        issues.push(
                            UiIssue::error(format!(
                                "Dropdown: выбранный пункт {} вне диапазона (всего {})",
                                dropdown.selected,
                                dropdown.options.len()
                            ))
                            .at_element(&element.name),
                        );
                    }
                    Component::Fragment(fragment) => {
                        validate_params(&fragment.params, Some(&element.name), &mut issues);
                    }
                    _ => {}
                }
            }
        }

        let mut parent_links = vec![None; self.elements.len()];
        for (index, element) in self.elements.iter().enumerate() {
            if let Some(parent) = &element.parent {
                if let Some(&parent_index) = first_elements.get(parent) {
                    parent_links[index] = Some(parent_index);
                } else {
                    issues.push(
                        UiIssue::error(format!("родитель «{parent}» не найден"))
                            .at_element(&element.name),
                    );
                }
            }
        }
        validate_parent_cycles(self, &parent_links, &mut issues);

        // Runtime владеет клоном: проверка не меняет исходный документ, а пустые
        // шрифты не требуют чтения assets/ при разрешении property-path.
        let runtime = UiRuntime::new(self.clone(), CosmicFonts::new());
        let mut first_animations = HashMap::new();
        for (animation_index, animation) in self.animations.iter().enumerate() {
            if animation.name.is_empty() {
                issues.push(UiIssue::error("анимация с пустым именем"));
            }
            if first_animations
                .insert(animation.name.clone(), animation_index)
                .is_some()
            {
                issues.push(
                    UiIssue::error(format!("повторяющееся имя анимации «{}»", animation.name))
                        .at_animation(&animation.name),
                );
            }
            let duration_valid = animation.duration.is_finite() && animation.duration > 0.0;
            if !duration_valid {
                issues.push(
                    UiIssue::error(format!(
                        "длительность {} должна быть конечной и больше нуля",
                        animation.duration
                    ))
                    .at_animation(&animation.name),
                );
            }
            if animation.tracks.is_empty() {
                issues.push(
                    UiIssue::warning("анимация не содержит треков").at_animation(&animation.name),
                );
            }

            let mut event_names = HashSet::new();
            for (event_index, event) in animation.events.iter().enumerate() {
                if event.name.is_empty() {
                    issues.push(
                        UiIssue::error(format!("событие {event_index} с пустым именем"))
                            .at_animation(&animation.name),
                    );
                }
                if !event_names.insert(event.name.as_str()) {
                    issues.push(
                        UiIssue::error(format!("повторяющееся имя события «{}»", event.name))
                            .at_animation(&animation.name),
                    );
                }
                if !valid_axis_time(event.t, animation.duration, duration_valid) {
                    issues.push(
                        UiIssue::error(format!(
                            "событие {event_index}: время {} вне допустимой оси анимации",
                            event.t
                        ))
                        .at_animation(&animation.name),
                    );
                }
            }

            for (track_index, track) in animation.tracks.iter().enumerate() {
                let element_name = track.path.split('.').next().unwrap_or("");
                let locate = |issue: UiIssue| {
                    let issue = issue.at_animation(&animation.name).at_track(track_index);
                    if element_name.is_empty() {
                        issue
                    } else {
                        issue.at_element(element_name)
                    }
                };
                if track.keys.is_empty() {
                    issues.push(locate(UiIssue::warning("трек не содержит ключей")));
                }

                let animatable_property = match runtime.get_property(&track.path) {
                    Ok(value @ (UiValue::F32(_) | UiValue::Color(_))) => Some(value),
                    Ok(UiValue::Bool(_) | UiValue::Str(_)) => {
                        issues.push(locate(UiIssue::error(format!(
                            "путь «{}» адресует неанимируемое свойство: допустимы число и цвет",
                            track.path
                        ))));
                        None
                    }
                    Err(error) => {
                        issues.push(locate(UiIssue::error(format!(
                            "некорректный путь «{}»: {error}",
                            track.path
                        ))));
                        None
                    }
                };

                let mut previous_t: Option<f32> = None;
                for (key_index, key) in track.keys.iter().enumerate() {
                    if !valid_axis_time(key.t, animation.duration, duration_valid) {
                        issues.push(locate(UiIssue::error(format!(
                            "ключ {key_index}: время {} вне допустимой оси анимации",
                            key.t
                        ))));
                    }
                    if previous_t.is_some_and(|previous| {
                        previous.is_finite() && key.t.is_finite() && key.t < previous
                    }) {
                        issues.push(locate(UiIssue::error(format!(
                            "ключ {key_index}: ключи трека не отсортированы по времени"
                        ))));
                    }
                    previous_t = Some(key.t);

                    let type_matches = match (&animatable_property, &key.value) {
                        (Some(UiValue::F32(_)), AnimValue::F32(_))
                        | (Some(UiValue::Color(_)), AnimValue::Color(_)) => true,
                        (Some(_), _) => false,
                        (None, _) => true,
                    };
                    if !type_matches {
                        let expected = match animatable_property {
                            Some(UiValue::F32(_)) => "число",
                            Some(UiValue::Color(_)) => "цвет",
                            _ => unreachable!("проверяются только разрешённые типы"),
                        };
                        issues.push(locate(UiIssue::error(format!(
                            "ключ {key_index}: тип значения не совпадает со свойством, ожидается {expected}"
                        ))));
                    }
                    let value_is_finite = match key.value {
                        AnimValue::F32(value) => value.is_finite(),
                        AnimValue::Color(color) => {
                            color.iter().all(|component| component.is_finite())
                        }
                    };
                    if !value_is_finite {
                        issues.push(locate(UiIssue::error(format!(
                            "ключ {key_index}: значение содержит NaN или бесконечность"
                        ))));
                    }
                }
            }
        }
        issues
    }
}

/// Имена параметров уникальны и в декларации фрагмента, и в override слота.
fn validate_params(params: &[UiParam], element: Option<&str>, issues: &mut Vec<UiIssue>) {
    let mut names = HashSet::new();
    for param in params {
        let at_element = |issue: UiIssue| match element {
            Some(name) => issue.at_element(name),
            None => issue,
        };
        if param.name.is_empty() {
            issues.push(at_element(UiIssue::error("параметр с пустым именем")));
        }
        if !names.insert(param.name.as_str()) {
            issues.push(at_element(UiIssue::error(format!(
                "повторяющееся имя параметра «{}»",
                param.name
            ))));
        }
    }
}

fn valid_axis_time(time: f32, duration: f32, duration_valid: bool) -> bool {
    time.is_finite() && time >= 0.0 && (!duration_valid || time <= duration)
}

/// Итеративный поиск циклов по уже разрешённым parent-ссылкам. Каждый цикл
/// выдаёт одно замечание; битые ссылки сюда не попадают и не зацикливают обход.
fn validate_parent_cycles(doc: &UiDocument, parents: &[Option<usize>], issues: &mut Vec<UiIssue>) {
    let mut finished = vec![false; doc.elements.len()];
    for start in 0..doc.elements.len() {
        if finished[start] {
            continue;
        }
        let mut path: Vec<usize> = Vec::new();
        let mut positions = HashMap::new();
        let mut current = start;
        loop {
            if finished[current] {
                break;
            }
            if let Some(&cycle_start) = positions.get(&current) {
                let cycle = &path[cycle_start..];
                let mut names: Vec<String> = cycle
                    .iter()
                    .map(|&index| doc.elements[index].name.clone())
                    .collect();
                names.push(doc.elements[current].name.clone());
                issues.push(
                    UiIssue::error(format!("цикл родителей: {}", names.join(" → ")))
                        .at_element(&doc.elements[current].name),
                );
                break;
            }
            positions.insert(current, path.len());
            path.push(current);
            let Some(parent) = parents[current] else {
                break;
            };
            current = parent;
        }
        for index in path {
            finished[index] = true;
        }
    }
}
