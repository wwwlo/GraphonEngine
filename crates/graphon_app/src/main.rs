//! graphon_app — бинарник редактора: окно и главный цикл живут в lib
//! ([`graphon_app::app`]), здесь — только логгер и вход с полным UI.

fn main() {
    // Композитный логгер: env_logger в stderr, как раньше, плюс кольцевой
    // буфер для окна «Консоль» (graphon_app::console). Смоук-бины на
    // чистом env_logger — им буфер не нужен.
    graphon_app::console::install().expect("установка логгера консоли");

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
