//! Генерация сцены .ges: пишет встроенную демо-сцену в файл. Дефолт —
//! assets/scenes/demo.ges (запускать из корня репозитория), путь можно
//! передать аргументом. Формат меняется — перегенерировать и заодно
//! смотреть живой пример авторской записи.

use graphon_app::scene::{SceneData, DEFAULT_SCENE_PATH};

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_SCENE_PATH.to_string());
    let scene = SceneData::demo();
    match scene.save_ges(&path, None) {
        Ok(()) => println!(
            "Сцена «{}» записана в {path}: {} объектов, {} огней, {} декалей.",
            scene.name,
            scene.objects.len(),
            scene.lights.len(),
            scene.decals.len()
        ),
        Err(e) => {
            eprintln!("Ошибка записи {path}: {e}");
            std::process::exit(1);
        }
    }
}
