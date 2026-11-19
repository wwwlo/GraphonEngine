//! Бин-обёртка [`graphon_app::font_bake`]: `font_bake <font.ttf> <out.gtex>
//! [--plate N] [--range F] [--chars строка]`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(graphon_app::font_bake::main_cli(&args));
}
