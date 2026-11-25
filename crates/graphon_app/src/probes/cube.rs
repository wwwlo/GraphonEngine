//! Запечённая кубмапа reflection-пробы — `.gecube` (этап В плана
//! «отражения объектами сцены», Unity Baked/Custom Reflection Probe):
//! бинарный контейнер 6 граней × 8 мипов RGBA16F 128² (паритет слоя
//! куб-кэша рендера). Бинарь, не hex-YAML (как .gepv): ~1 МБ пикселей
//! в тексте раздувался бы втрое и диффам не читаемся.
//!
//! Раскладка: заголовок (magic/версия/размер/мипы), затем тело — грани
//! подряд (в порядке слоёв cube-array: +X −X +Y −Y +Z −Z), в грани мипы
//! подряд от mip0; строка каждого мипа дополнена нулями до кратности
//! 256 Б (ровно layout GPU-readback бейка — файл пишется без перепаковки).

/// Магия и версия контейнера.
pub const GECUBE_MAGIC: [u8; 8] = *b"GECUBE\x00\x01";
/// Сторона грани mip0 (паритет PROBE_CUBE_SIZE рендера).
pub const GECUBE_SIZE: u32 = 128;
/// Число мипов (паритет PROBE_CUBE_MIPS рендера).
pub const GECUBE_MIPS: u32 = 8;

const HEADER_BYTES: usize = 8 + 4 * 3;

/// Байт блока одной грани (мипы подряд, строки по 256 Б).
fn face_bytes(size: u32, mips: u32) -> u64 {
    let mut total = 0u64;
    for m in 0..mips {
        let w = (size >> m).max(1) as u64;
        let row = w * 8;
        let row = row.div_ceil(256) * 256;
        total += row * w;
    }
    total
}

/// Ожидаемый размер тела (6 граней).
pub fn gecube_body_bytes() -> usize {
    (face_bytes(GECUBE_SIZE, GECUBE_MIPS) * 6) as usize
}

/// Сборка .gecube из тела (длина проверяется).
pub fn write_gecube(body: &[u8]) -> Result<Vec<u8>, String> {
    let want = gecube_body_bytes();
    if body.len() != want {
        return Err(format!(
            "gecube: тело {} байт, ожидалось {want} (128², 6 граней, 8 мипов RGBA16F)",
            body.len()
        ));
    }
    let mut out = Vec::with_capacity(HEADER_BYTES + want);
    out.extend_from_slice(&GECUBE_MAGIC);
    for v in [GECUBE_SIZE, GECUBE_MIPS, 6u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(body);
    Ok(out)
}

/// Разбор .gecube: тело пикселей (вид на буфер `data`).
pub fn read_gecube(data: &[u8]) -> Result<&[u8], String> {
    if data.len() < HEADER_BYTES {
        return Err(format!("gecube: короткий файл ({} байт)", data.len()));
    }
    if data[..8] != GECUBE_MAGIC {
        return Err("gecube: не тот magic (не запечённая проба?)".into());
    }
    let u32at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().expect("4 байта"));
    let (size, mips, faces) = (u32at(8), u32at(12), u32at(16));
    if size != GECUBE_SIZE || mips != GECUBE_MIPS || faces != 6 {
        return Err(format!(
            "gecube: {size}²×{mips} мипов×{faces} граней — ожидалось {GECUBE_SIZE}²×{GECUBE_MIPS}×6"
        ));
    }
    let body = &data[HEADER_BYTES..];
    let want = gecube_body_bytes();
    if body.len() != want {
        return Err(format!(
            "gecube: тело {} байт, ожидалось {want}",
            body.len()
        ));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gecube_round_trip() {
        let body: Vec<u8> = (0..gecube_body_bytes()).map(|i| (i % 251) as u8).collect();
        let file = write_gecube(&body).expect("write");
        assert_eq!(&file[..8], &GECUBE_MAGIC);
        let back = read_gecube(&file).expect("read");
        assert_eq!(back, body.as_slice(), "бит-в-бит");
    }

    #[test]
    fn gecube_rejects_bad_inputs() {
        assert!(read_gecube(b"").is_err(), "пустой");
        assert!(read_gecube(b"not a cube at all....").is_err(), "magic");
        let body = vec![0u8; gecube_body_bytes()];
        let mut file = write_gecube(&body).expect("write");
        file.truncate(file.len() - 8);
        assert!(read_gecube(&file).is_err(), "обрезанное тело");
        assert!(
            write_gecube(&body[..body.len() - 1]).is_err(),
            "короткое тело"
        );
    }
}
