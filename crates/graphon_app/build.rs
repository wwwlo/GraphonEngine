//! Ресурсы exe (Б5): иконка плеера. winres компилирует .rc в .res и линкует
//! его в бинарники пакета. Иконка берётся по факту наличия
//! `assets/player_icon.ico` — в репозитории её нет (автор подложит свою);
//! без неё ресурсы не собираются и exe живёт с иконкой по умолчанию.

#[cfg(windows)]
fn main() {
    if std::path::Path::new("assets/player_icon.ico").is_file() {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/player_icon.ico");
        if let Err(e) = res.compile() {
            // Не роняем сборку из-за ресурса: exe без иконки рабочий.
            eprintln!("cargo:warning=winres: {e} — сборка продолжится без ресурсов");
        }
    }
}

#[cfg(not(windows))]
fn main() {}
