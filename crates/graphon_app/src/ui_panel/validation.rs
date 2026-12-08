//! Файловые проверки `.gui`, выполняемые только после правки/по запросу.

use graphon_ui::{Component, UiDocument, UiIssue, UiIssueSeverity};

fn issue(element: &str, message: impl Into<String>) -> UiIssue {
    UiIssue {
        severity: UiIssueSeverity::Error,
        element: Some(element.to_string()),
        animation: None,
        track: None,
        message: message.into(),
    }
}

fn disk_path(rel: &str) -> std::path::PathBuf {
    crate::world::ui::on_disk(rel)
}

fn check_file(element: &str, kind: &str, rel: &str, out: &mut Vec<UiIssue>) {
    if rel.is_empty() {
        return;
    }
    if kind == "текстура"
        && !std::path::Path::new(rel)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        out.push(issue(
            element,
            format!("{kind}: игровой UI поддерживает PNG: {rel}"),
        ));
        return;
    }
    if !disk_path(rel).is_file() {
        out.push(issue(element, format!("{kind} не найден: {rel}")));
    }
}

fn check_font(element: &str, font: &str, out: &mut Vec<UiIssue>) {
    if font.is_empty() {
        return;
    }
    let file = if font == "default" {
        "roboto-regular.ttf".to_string()
    } else {
        format!("{font}.ttf")
    };
    let path = crate::world::ui::ui_assets_root().join("fonts").join(&file);
    if !path.is_file() {
        out.push(issue(element, format!("шрифт не найден: fonts/{file}")));
    }
}

pub(super) fn validate_assets(doc: &UiDocument) -> Vec<UiIssue> {
    let mut out = Vec::new();
    for element in &doc.elements {
        let name = element.name.as_str();
        for component in &element.components {
            match component {
                Component::Text(v) => check_font(name, &v.font, &mut out),
                Component::Button(v) => {
                    check_font(name, &v.font, &mut out);
                    for path in [&v.image, &v.hover_image, &v.pressed_image] {
                        check_file(name, "текстура", path, &mut out);
                    }
                }
                Component::CheckBox(v) => check_font(name, &v.font, &mut out),
                Component::RadioButton(v) => check_font(name, &v.font, &mut out),
                Component::Tabs(v) => check_font(name, &v.font, &mut out),
                Component::TextInput(v) => check_font(name, &v.font, &mut out),
                Component::Dropdown(v) => check_font(name, &v.font, &mut out),
                Component::Tooltip(v) => check_font(name, &v.font, &mut out),
                Component::RichText(v) => check_font(name, &v.font, &mut out),
                Component::Image(v) => check_file(name, "текстура", &v.texture, &mut out),
                Component::NineSlice(v) => check_file(name, "текстура", &v.texture, &mut out),
                Component::Fragment(fragment) => {
                    if fragment.path.is_empty() {
                        out.push(issue(name, "фрагмент: путь .gui не задан"));
                        continue;
                    }
                    check_file(name, "фрагмент", &fragment.path, &mut out);
                    let Ok(text) = std::fs::read_to_string(disk_path(&fragment.path)) else {
                        continue;
                    };
                    let Ok(def) = serde_yaml_ng::from_str::<UiDocument>(&text) else {
                        out.push(issue(
                            name,
                            format!("фрагмент не разбирается: {}", fragment.path),
                        ));
                        continue;
                    };
                    for value in &fragment.params {
                        let Some(param) = def.params.iter().find(|p| p.name == value.name) else {
                            out.push(issue(
                                name,
                                format!("фрагмент: неизвестный параметр «{}»", value.name),
                            ));
                            continue;
                        };
                        if std::mem::discriminant(&param.value)
                            != std::mem::discriminant(&value.value)
                        {
                            out.push(issue(
                                name,
                                format!("фрагмент: неверный тип параметра «{}»", value.name),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // Style diagnostics are computed on a copy: the editor never bakes
    // resolved RGBA values into the authoring .gui document.
    let mut resolved = doc.clone();
    let style_issues = graphon_ui::resolve_ui_styles(&mut resolved, &mut |rel| {
        let path = disk_path(rel);
        let source =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        graphon_ui::UiStyleSheet::from_yaml(&source)
    });
    for style_issue in style_issues {
        out.push(issue(
            &style_issue.element,
            format!("UI style: {}", style_issue.message),
        ));
    }
    for animation in &doc.animations {
        for (track_index, track) in animation.tracks.iter().enumerate() {
            for key in &track.keys {
                if let graphon_ui::AnimEase::Curve { asset } = &key.ease {
                    if !asset.is_empty() && !disk_path(asset).is_file() {
                        out.push(UiIssue {
                            severity: UiIssueSeverity::Error,
                            element: None,
                            animation: Some(animation.name.clone()),
                            track: Some(track_index),
                            message: format!("кривая easing не найдена: {asset}"),
                        });
                    }
                }
            }
        }
    }
    out
}
