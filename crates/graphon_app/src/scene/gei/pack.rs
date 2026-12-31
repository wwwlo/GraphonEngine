//! Little-endian append-only revisions. The last footer permits O(1) lookup
//! of the last candidate for deduplication. No scan is needed to load a scene.
use super::{GesInstanceFile, MAX_POINTS, RECORD};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
const MAGIC: &[u8; 8] = b"GEI\0\x01\0LE";
const HEADER: u64 = 16;
const REV: u64 = 16;
const TAIL: u64 = 12;
pub(super) fn checksum(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, &v| {
        (h ^ u64::from(v)).wrapping_mul(0x100000001b3)
    })
}
fn header(f: &mut File) -> io::Result<u64> {
    let mut b = [0; 16];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut b)?;
    if &b[..8] != MAGIC {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "неизвестный формат или версия GEI",
        ));
    }
    Ok(u64::from_le_bytes(b[8..].try_into().unwrap()))
}
pub(super) fn identity(path: &Path) -> Result<Option<u64>, String> {
    match File::open(path) {
        Ok(mut f) => header(&mut f)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
fn rev_header(count: u32, hash: u64) -> [u8; 16] {
    let mut b = [0; 16];
    b[..4].copy_from_slice(b"REV1");
    b[4..8].copy_from_slice(&count.to_le_bytes());
    b[8..].copy_from_slice(&hash.to_le_bytes());
    b
}
fn tail(offset: u64) -> [u8; 12] {
    let mut b = [0; 12];
    b[..4].copy_from_slice(b"END1");
    b[4..].copy_from_slice(&offset.to_le_bytes());
    b
}

fn checked_extent(f: &mut File, r: &GesInstanceFile) -> io::Result<usize> {
    let invalid = || {
        io::Error::new(
            ErrorKind::InvalidData,
            "неверное смещение, длина или ревизия GEI",
        )
    };
    if r.count == 0 || r.count as usize > MAX_POINTS || r.offset < HEADER {
        return Err(invalid());
    }
    let bytes = (r.count as usize).checked_mul(RECORD).ok_or_else(invalid)?;
    let end = r
        .offset
        .checked_add(REV + bytes as u64 + TAIL)
        .ok_or_else(invalid)?;
    if end > f.metadata()?.len() {
        return Err(invalid());
    }
    let mut b = [0; 16];
    f.seek(SeekFrom::Start(r.offset))?;
    f.read_exact(&mut b)?;
    if b != rev_header(r.count, r.checksum) {
        return Err(invalid());
    }
    let mut footer = [0; 12];
    f.seek(SeekFrom::Start(end - TAIL))?;
    f.read_exact(&mut footer)?;
    if footer != tail(r.offset) {
        return Err(invalid());
    }
    f.seek(SeekFrom::Start(r.offset + REV))?;
    Ok(bytes)
}
pub(super) fn read(path: &Path, r: &GesInstanceFile) -> Result<Vec<u8>, String> {
    (|| -> io::Result<Vec<u8>> {
        let mut f = File::open(path)?;
        if header(&mut f)? != r.mesh_key {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "GEI принадлежит другому мешу",
            ));
        }
        let len = checked_extent(&mut f, r)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(io::Error::other)?;
        bytes.resize(len, 0);
        f.read_exact(&mut bytes)?;
        if checksum(&bytes) != r.checksum {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "контрольная сумма GEI не совпадает",
            ));
        }
        Ok(bytes)
    })()
    .map_err(|e| format!("{}: {e}", path.display()))
}
fn matches_stream(f: &mut File, expected: &[u8]) -> io::Result<bool> {
    let mut buf = [0; 8192];
    for chunk in expected.chunks(buf.len()) {
        f.read_exact(&mut buf[..chunk.len()])?;
        if &buf[..chunk.len()] != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(super) fn publish(
    path: &Path,
    key: u64,
    bytes: &[u8],
    stage: bool,
) -> Result<Option<GesInstanceFile>, String> {
    (|| -> io::Result<_> {
        let (mut f, fresh) = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(f) => (f, true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                (OpenOptions::new().read(true).write(true).open(path)?, false)
            }
            Err(e) => return Err(e),
        };
        // Disjoint mesh files may update concurrently, never interleave revisions in one.
        f.try_lock()
            .map_err(|e| io::Error::other(format!("GEI занят: {e}")))?;
        if fresh {
            f.write_all(MAGIC)?;
            f.write_all(&key.to_le_bytes())?;
        } else if header(&mut f)? != key {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "GEI принадлежит другому мешу",
            ));
        } else if stage {
            return Ok(None);
        }
        let mut r = GesInstanceFile {
            path: String::new(),
            mesh_key: key,
            offset: 0,
            count: (bytes.len() / RECORD) as u32,
            checksum: checksum(bytes),
        };
        if !fresh && f.metadata()?.len() >= HEADER + REV + TAIL {
            let mut last = [0; 12];
            f.seek(SeekFrom::End(-(TAIL as i64)))?;
            f.read_exact(&mut last)?;
            if &last[..4] == b"END1" {
                r.offset = u64::from_le_bytes(last[4..].try_into().unwrap());
                if checked_extent(&mut f, &r).is_ok() && matches_stream(&mut f, bytes)? {
                    return Ok(Some(r));
                }
            }
        }
        r.offset = f.seek(SeekFrom::End(0))?;
        f.write_all(&rev_header(r.count, r.checksum))?;
        f.write_all(bytes)?;
        f.write_all(&tail(r.offset))?;
        f.sync_all()?;
        Ok(Some(r))
    })()
    .map_err(|e| format!("{}: {e}", path.display()))
}
pub(super) fn replace_atomic(path: &Path, b: &[u8]) -> Result<(), String> {
    write_atomic_if(path, b, || Ok(()))
}

/// Optimistic revision check is performed after staging, immediately before publication.
pub(crate) fn replace_checked(path: &Path, expected: &[u8], updated: &[u8]) -> Result<(), String> {
    write_atomic_if(path, updated, || {
        if std::fs::read(path)? != expected {
            return Err(std::io::Error::other("исходный файл изменён другой операцией"));
        }
        Ok(())
    })
}

fn write_atomic_if(path: &Path, b: &[u8], check: impl FnOnce() -> std::io::Result<()>) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".gei-save-{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = File::create_new(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = f.write_all(b).and_then(|()| f.sync_all());
    drop(f);
    let result = result.and_then(|()| check()).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("запись {}: {e}", path.display()))
}
