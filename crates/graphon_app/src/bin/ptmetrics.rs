//! Численные метрики для A/B-проверки temporal-накопителя path tracer'а
//! (артефакты screenshot-бина): `cargo run -p graphon_app --bin ptmetrics -- img1.png img2.png ...`
//!
//! Для каждого файла — высокочастотный шум (средний модуль лапласиана яркости,
//! края в 1 px исключены), для каждой соседней пары — RMSE и доля изменившихся
//! пикселей. `--crop x:y:w:h:out.png` перед списком — вырезать фрагмент из
//! предыдущего изображения (ghosting-кропы силуэтов).

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut crops: Vec<(u32, u32, u32, u32, String)> = Vec::new();
    while let Some(a) = args.first() {
        if let Some(rest) = a.strip_prefix("--crop") {
            let rest = rest
                .strip_prefix('=')
                .unwrap_or(if rest == "--crop" { "" } else { rest });
            let spec = if rest.is_empty() {
                args.remove(1)
            } else {
                rest.to_string()
            };
            args.remove(0);
            let p: Vec<&str> = spec.split(':').collect();
            assert_eq!(p.len(), 5, "формат --crop x:y:w:h:out.png");
            crops.push((
                p[0].parse().expect("x"),
                p[1].parse().expect("y"),
                p[2].parse().expect("w"),
                p[3].parse().expect("h"),
                p[4].to_string(),
            ));
        } else {
            break;
        }
    }

    let mut images: Vec<(String, Img)> = Vec::new();
    for path in &args {
        let img = load(path);
        println!(
            "{:>44}  шум(hf)={:6.3}  сред.ярк={:6.2}",
            path,
            highfreq_noise(&img),
            mean_luma(&img)
        );
        for &(x, y, w, h, ref out) in &crops {
            save_crop(&img, x, y, w, h, out);
            println!("    кроп {x},{y} {w}x{h} → {out}");
        }
        if let Some((_, prev)) = images.last() {
            let (rmse, frac) = diff(prev, &img);
            println!(
                "{:>44}  RMSE к предыдущему = {:7.4}  |Δ|>8: {:5.2}%",
                path,
                rmse,
                frac * 100.0
            );
        }
        images.push((path.clone(), img));
    }
}

struct Img {
    w: u32,
    h: u32,
    /// RGB, 3 байта на пиксель (после свапа B↔R screenshot-бина уже RGB).
    rgb: Vec<u8>,
}

fn load(path: &str) -> Img {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("открыть {path}: {e}"));
    let dec = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = dec.read_info().expect("png header");
    let (w, h) = (reader.info().width, reader.info().height);
    let mut buf = vec![0; reader.output_buffer_size().expect("buf size")];
    let info = reader.next_frame(&mut buf).expect("кадр");
    let bytes = &buf[..info.buffer_size()];
    let rgb = match info.color_type {
        png::ColorType::Rgba => bytes
            .chunks_exact(4)
            .flat_map(|px| [px[0], px[1], px[2]])
            .collect(),
        png::ColorType::Rgb => bytes.to_vec(),
        other => panic!("{path}: цветовой формат {other:?} не поддержан"),
    };
    Img { w, h, rgb }
}

fn luma(img: &Img) -> Vec<f32> {
    img.rgb
        .chunks_exact(3)
        .map(|c| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32)
        .collect()
}

fn mean_luma(img: &Img) -> f32 {
    let l = luma(img);
    l.iter().sum::<f32>() / l.len() as f32
}

/// Высокочастотный шум: средний |лапласиан| по яркости, рамка в 1 px снята.
/// Сошедшийся гладкий кадр даёт малое значение, 1-spp шум — большое.
fn highfreq_noise(img: &Img) -> f32 {
    let l = luma(img);
    let (w, h) = (img.w as usize, img.h as usize);
    let mut acc = 0.0;
    let mut n = 0usize;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let lap = 4.0 * l[i] - l[i - 1] - l[i + 1] - l[i - w] - l[i + w];
            acc += lap.abs();
            n += 1;
        }
    }
    acc / n.max(1) as f32
}

fn diff(a: &Img, b: &Img) -> (f32, f32) {
    assert_eq!((a.w, a.h), (b.w, b.h), "размер не совпал");
    let mut sq = 0.0f64;
    let mut changed = 0usize;
    for (pa, pb) in a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)) {
        for k in 0..3 {
            let d = pa[k] as f64 - pb[k] as f64;
            sq += d * d;
            if d.abs() > 8.0 {
                changed += 1;
            }
        }
    }
    let n = a.rgb.len() as f64;
    ((sq / n).sqrt() as f32, changed as f32 / n as f32)
}

fn save_crop(img: &Img, cx: u32, cy: u32, cw: u32, ch: u32, out: &str) {
    assert!(cx + cw <= img.w && cy + ch <= img.h, "кроп вне кадра");
    let file = std::fs::File::create(out).unwrap_or_else(|e| panic!("создать {out}: {e}"));
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), cw, ch);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    let mut data = Vec::with_capacity((cw * ch * 3) as usize);
    for y in cy..cy + ch {
        let row = (y * img.w + cx) as usize * 3;
        data.extend_from_slice(&img.rgb[row..row + cw as usize * 3]);
    }
    writer.write_image_data(&data).expect("png данные");
}
