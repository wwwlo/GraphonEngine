//! Плеер (Б1, «Сборка/публикация игры»): тот же главный цикл, что у
//! редактора, но без EditorUi — проект грузится из data/ рядом с exe,
//! вход в Play сразу после создания окна. Выход — нода quit-app («Выход»
//! в меню) или крестик окна; Esc — ключ игры (при захвате отпускает
//! курсор), app не выходит.
//!
//! Раскладка data/: рядом с exe папка data/ с project.gproj и assets/
//! (только рантайм-форматы: .gem/.gtex в .runtimes + .meta-сайдкары,
//! сцены билда, звуки). Смоук-режим: GRAPHON_PROJECT/GRAPHON_SCENE
//! подменяют файлы, CWD не меняется (запуск из корня репозитория).

use std::path::PathBuf;

fn main() {
    // Путь к exe — до смены CWD: лог пишется рядом с exe, а не с data/.
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    // data/ рядом с exe; без неё — только смоук-режим с явными путями.
    let smoke = std::env::var("GRAPHON_PROJECT").is_ok() || std::env::var("GRAPHON_SCENE").is_ok();
    match graphon_app::app::resolve_data_root(&exe_dir) {
        Some(data) => {
            if let Err(e) = std::env::set_current_dir(&data) {
                eprintln!("плеер: не удалось войти в {}: {e}", data.display());
                std::process::exit(1);
            }
        }
        None if smoke => eprintln!("плеер: data/ нет — смоук-режим (пути из env)"),
        None => {
            eprintln!(
                "плеер: рядом с exe нет папки data/ (project.gproj + assets) — \
                 положите данные игры рядом с exe или задайте GRAPHON_PROJECT"
            );
            std::process::exit(1);
        }
    }

    // Лог в файл рядом с exe + stderr. Не удалось создать — только stderr.
    match std::fs::File::create(exe_dir.join("player.log")) {
        Ok(file) => {
            if let Err(e) = graphon_app::console::install_with_file(file) {
                eprintln!("плеер: логгер: {e}");
            }
        }
        Err(e) => {
            eprintln!("плеер: player.log не создаётся ({e}) — лог только в stderr");
            let _ = graphon_app::console::install();
        }
    }

    // Паника игры не должна молчать: строка уходит в player.log через
    // логгер, штатный хук дублирует её в stderr (окна с текстом у игрока
    // нет — диагностика только файлом).
    let default_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_panic(info);
    }));

    log::info!(
        "плеер: старт (data = {})",
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    // Loose-моды: до World::new, чтобы uid-реестр и mounts уже были готовы.
    let mod_report = graphon_app::mods::init_player(&exe_dir);
    mod_report.log();
    graphon_app::app::run(graphon_app::app::Mode::Player);
}
