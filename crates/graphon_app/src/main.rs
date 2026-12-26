#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

//! graphon_app — бинарник редактора: окно и главный цикл живут в lib
//! ([`graphon_app::app`]), здесь — только логгер и вход с полным UI.

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "--blender-mesh") {
        let [_, _, action, source, dir] = args.as_slice() else {
            std::process::exit(2);
        };
        if let Err(error) = graphon_app::blend::bridge::run(
            &action.to_string_lossy(),
            source.as_ref(),
            dir.as_ref(),
        ) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    // Все обычные log-записи идут только в буфер окна «Консоль»; прямой
    // stdout/stderr перенаправляется туда же и не создаёт вторую копию.
    graphon_app::console::install_editor().expect("установка логгера консоли");
    graphon_app::console::capture_stdio();

    // Живой smoke трёх путей записи: каждая строка должна появиться однажды.
    if std::env::var("GRAPHON_STDIO_SMOKE").as_deref() == Ok("1") {
        log::info!("stdio-smoke: log");
        println!("stdio-smoke: stdout");
        eprintln!("stdio-smoke: stderr");
    }

    // Памятка фототеста теней (подробный чек-лист — по клавише T).
    log::info!(
        "фототест теней: ЛКМ+мышь — наводка, стрелки — сдвиг 0.5, N — тени вкл/выкл, Space — пауза, Shift+P — фото, T — авто-серия; PNG в artifacts/"
    );
    log::info!(
        "дебаг: Tab/Shift+Tab — режимы внутри группы, B — следующая группа, H — таблица режимов, G — непрямое (webray/SSRTGI/выкл), Y — temporal трассировщика, C — координаты точки (world/abs/object/screen/clip) в заголовке, V — диагностика теней, P — кисть vertex paint (П5b)"
    );
    log::info!("{}", graphon_render::DebugView::table());

    graphon_app::app::run(graphon_app::app::Mode::Editor);
}
