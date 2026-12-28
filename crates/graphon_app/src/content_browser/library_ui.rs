use super::*;

pub(super) fn library_menu(ui: &mut egui::Ui, session: &mut EditorSession) {
    let cwd = session.browser.cwd.clone();
    ui.menu_button("Библиотека", |ui| {
        for (rel, label) in [
            (ON_LEVEL_REL, "На сцене"),
            (RECENT_REL, "Недавние"),
            (RECENTLY_ADDED_REL, "Недавно добавленные"),
            (SPAWN_REL, "Spawn"),
        ] {
            if ui.selectable_label(cwd == rel, label).clicked() {
                session.browser.navigate(rel);
                ui.close();
            }
        }
        ui.separator();
        ui.menu_button("Коллекции", |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut session.browser.new_collection_name)
                        .desired_width(88.0)
                        .hint_text("Название"),
                );
                if ui
                    .small_button("+")
                    .on_hover_text("Создать коллекцию")
                    .clicked()
                {
                    let name = session.browser.new_collection_name.trim().to_string();
                    if session.browser.settings.create_asset_collection(&name) {
                        session.browser.settings.save();
                        session.browser.new_collection_name.clear();
                        session.browser.invalidate_listing();
                    }
                }
                if ui
                    .small_button("A-Z")
                    .on_hover_text("Сортировать коллекции")
                    .clicked()
                {
                    session.browser.settings.sort_asset_collections();
                    session.browser.settings.save();
                }
            });
            let names = session.browser.settings.asset_collection_names();
            for name in names {
                let rel = format!("{COLLECTION_PREFIX}{name}");
                let editing = session.browser.collection_editing.as_deref() == Some(name.as_str());
                ui.horizontal(|ui| {
                    if editing {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut session.browser.collection_edit_buffer)
                                .desired_width(105.0),
                        );
                        let accept = edit.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if accept || ui.small_button("✓").clicked() {
                            let new_name =
                                session.browser.collection_edit_buffer.trim().to_string();
                            if session
                                .browser
                                .settings
                                .rename_asset_collection(&name, &new_name)
                            {
                                if session.browser.cwd == rel {
                                    session
                                        .browser
                                        .navigate(&format!("{COLLECTION_PREFIX}{new_name}"));
                                }
                                session.browser.settings.save();
                                session.browser.invalidate_listing();
                            }
                            session.browser.collection_editing = None;
                        }
                        if ui.small_button("×").on_hover_text("Отменить").clicked() {
                            session.browser.collection_editing = None;
                        }
                        return;
                    }
                    if ui.selectable_label(cwd == rel, &name).clicked() {
                        session.browser.navigate(&rel);
                    }
                    if ui
                        .small_button("✎")
                        .on_hover_text("Переименовать")
                        .clicked()
                    {
                        session.browser.collection_editing = Some(name.clone());
                        session.browser.collection_edit_buffer = name.clone();
                    }
                    if ui.small_button("⧉").on_hover_text("Дублировать").clicked() {
                        let existing = session.browser.settings.asset_collection_names();
                        let base = format!("{name} Copy");
                        let mut duplicate = base.clone();
                        let mut suffix = 2usize;
                        while existing
                            .iter()
                            .any(|value| value.eq_ignore_ascii_case(&duplicate))
                        {
                            duplicate = format!("{base} {suffix}");
                            suffix += 1;
                        }
                        if session
                            .browser
                            .settings
                            .duplicate_asset_collection(&name, &duplicate)
                        {
                            session.browser.settings.save();
                        }
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Удалить коллекцию, сохранив ассеты")
                        .clicked()
                    {
                        if session.browser.settings.remove_asset_collection(&name) {
                            session.browser.settings.save();
                        }
                        if session.browser.cwd == rel {
                            session.browser.navigate("");
                        }
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_locations_have_crumbs_and_cannot_be_filesystem_destinations() {
        let root = Path::new("not-on-disk");
        let mut browser = Browser::default();
        for rel in [
            ON_LEVEL_REL,
            RECENT_REL,
            RECENTLY_ADDED_REL,
            SPAWN_REL,
            ":collection/Тест",
        ] {
            assert!(browser.navigate_in(root, rel));
            assert_eq!(navigation::breadcrumb_parts(rel).last().unwrap().1, rel);
            assert_eq!(browser.current_destination(), None);
            assert_eq!(browser.explorer_target(), None);
        }
        assert!(!browser.navigate_in(root, ":unknown"));
    }

    #[test]
    fn today_is_a_utc_calendar_day_not_rolling_twenty_four_hours() {
        let now = 15 * 86_400 + 60;
        let previous_day = now - 120;
        assert!(!RecentlyAddedRange::Today.accepts(previous_day, now));
        assert!(RecentlyAddedRange::Last24Hours.accepts(previous_day, now));
        assert!(RecentlyAddedRange::Today.accepts(now - 20, now));
    }
}
