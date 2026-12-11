//! Explicit import-time sidecar API. Loading never rebuilds topology.
use super::{build_cloth, build_tets, MeshOptions, PreparedMesh};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
pub const VERSION: u32 = 4;
#[derive(Serialize, Deserialize)]
struct Baked {
    version: u32,
    source_hash: [u8; 32],
    data_hash: [u8; 32],
    data: PreparedMesh,
}
fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
pub fn source_key<T: Serialize>(source: &T) -> Result<[u8; 32], String> {
    serde_json::to_vec(source)
        .map(|b| hash(&b))
        .map_err(|e| e.to_string())
}
fn save(path: &Path, key: [u8; 32], data: PreparedMesh) -> Result<(), String> {
    let bytes = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
    let baked = Baked {
        version: VERSION,
        source_hash: key,
        data_hash: hash(&bytes),
        data,
    };
    let bytes = serde_json::to_vec(&baked).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}
pub fn load(path: &Path, key: [u8; 32]) -> Result<PreparedMesh, String> {
    let b: Baked = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if b.version != VERSION
        || b.source_hash != key
        || b.data_hash != hash(&serde_json::to_vec(&b.data).map_err(|e| e.to_string())?)
    {
        return Err("stale or corrupt deformable cache".into());
    }
    Ok(b.data)
}
pub fn import_cloth(
    path: &Path,
    p: &[[f32; 3]],
    f: &[[u32; 3]],
    pins: &[bool],
    opts: MeshOptions,
) -> Result<[u8; 32], String> {
    let key = source_key(&("cloth", p, f, pins, opts))?;
    save(path, key, build_cloth(p, f, pins, opts)?)?;
    Ok(key)
}
pub fn import_tets(
    path: &Path,
    p: &[[f32; 3]],
    t: &[[u32; 4]],
    pins: &[bool],
    opts: MeshOptions,
) -> Result<[u8; 32], String> {
    let key = source_key(&("tet", p, t, pins, opts))?;
    save(path, key, build_tets(p, t, pins, opts)?)?;
    Ok(key)
}
