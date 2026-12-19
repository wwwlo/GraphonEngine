//! Driver pipeline cache. Only local, application-generated cache bytes are
//! accepted; never load cache files from projects, downloads or assets.
use graphon_runtime_config::Key as RuntimeKey;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};
use wgpu::{Device, PipelineCache, PipelineCacheDescriptor};

const MAGIC: &[u8; 8] = b"GERTPC01";
const HEADER_SIZE: usize = 32;
const MAX_DATA: usize = 32 * 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(super) struct PersistentRayCache {
    pub cache: PipelineCache,
    path: PathBuf,
    key: u64,
    saved: Mutex<Option<u64>>,
}

fn unpack(bytes: &[u8], key: u64) -> Option<&[u8]> {
    if bytes.len() < HEADER_SIZE || &bytes[..8] != MAGIC {
        return None;
    }
    let field = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let data = &bytes[HEADER_SIZE..];
    if field(8) != key
        || field(16) != data.len() as u64
        || data.is_empty()
        || data.len() > MAX_DATA
        || field(24) != crate::hash::fnv1a(data)
    {
        return None;
    }
    Some(data)
}

fn pack(data: &[u8], key: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_SIZE + data.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&crate::hash::fnv1a(data).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

fn read_cache(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take((MAX_DATA + HEADER_SIZE + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_DATA + HEADER_SIZE).then_some(bytes)
}

fn cache_dir() -> Option<PathBuf> {
    // Do not fall back to the project directory (untrusted assets).
    #[cfg(target_os = "windows")]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    #[cfg(not(target_os = "windows"))]
    let root = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(root.join("GraphonEngine").join("rt-cache-v1"))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

impl PersistentRayCache {
    pub(super) fn open(device: &Device, shader_hash: u64) -> Option<Self> {
        if !RuntimeKey::RtCache.enabled()
            || !device.features().contains(wgpu::Features::PIPELINE_CACHE)
        {
            return None;
        }
        let adapter = device.adapter_info();
        let adapter_key = wgpu::util::pipeline_cache_key(&adapter)?;
        let identity = format!(
            "{}|{}|{}|{:?}|{}|{shader_hash:016x}",
            adapter_key,
            adapter.driver,
            adapter.driver_info,
            device.features(),
            env!("CARGO_PKG_VERSION")
        );
        let key = crate::hash::fnv1a(identity.as_bytes());
        let dir = cache_dir()?;
        if let Err(error) = std::fs::create_dir_all(&dir) {
            log::warn!("RT pipeline cache unavailable: {error}");
            return None;
        }
        let path = dir.join(format!("{adapter_key}_{key:016x}.bin"));
        let bytes = read_cache(&path);
        let data = bytes.as_deref().and_then(|bytes| unpack(bytes, key));
        log::info!(
            "RT cache {} shader={shader_hash:016x}, {} bytes",
            if data.is_some() { "load" } else { "miss" },
            data.map_or(0, |data| data.len())
        );
        // SAFETY: this is the application's own per-user cache directory,
        // never the project or a distributable input. The envelope rejects
        // truncation, corruption and mismatched source/adapter/driver keys.
        // As with wgpu's documented disk-cache example, the directory must
        // remain trusted; a checksum is not an authentication mechanism.
        let cache = unsafe {
            device.create_pipeline_cache(&PipelineCacheDescriptor {
                label: Some("Graphon RT pipeline cache"),
                data,
                fallback: true,
            })
        };
        Some(Self {
            cache,
            path,
            key,
            saved: Mutex::new(data.map(crate::hash::fnv1a)),
        })
    }

    pub(super) fn save(&self) {
        let mut saved = self.saved.lock().unwrap_or_else(|error| error.into_inner());
        let Some(data) = self.cache.get_data() else {
            return;
        };
        if data.is_empty() || data.len() > MAX_DATA {
            return;
        }
        let hash = crate::hash::fnv1a(&data);
        if *saved == Some(hash) {
            return;
        }
        match write_atomic(&self.path, &pack(&data, self.key)) {
            Ok(()) => {
                *saved = Some(hash);
                log::info!("RT cache saved {} bytes", data.len());
            }
            Err(error) => log::warn!("RT cache write failed: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rt_cache_rejects_wrong_keys_and_corruption() {
        let mut bytes = pack(b"driver cache", 42);
        assert_eq!(unpack(&bytes, 42), Some(&b"driver cache"[..]));
        assert!(unpack(&bytes, 43).is_none());
        assert!(unpack(&bytes[..bytes.len() - 1], 42).is_none());
        bytes[HEADER_SIZE] ^= 1;
        assert!(unpack(&bytes, 42).is_none());
        assert!(unpack(&[], 42).is_none());
        assert!(unpack(&pack(&[], 42), 42).is_none());
    }
}
