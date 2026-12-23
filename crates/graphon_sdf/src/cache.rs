use crate::{gi::validate_materials, GiSdf, GpuSdf, SdfBaker, SdfMesh};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};
type GeometryKey = [u8; 32];
type GiKey = (GeometryKey, Option<[u8; 32]>);
/// One cache per device. A geometry's physics and GI encodings never alias.
#[derive(Default)]
pub struct SdfCache {
    physics: HashMap<GeometryKey, Arc<GpuSdf>>,
    gi: HashMap<GiKey, Arc<GiSdf>>,
}
impl SdfCache {
    pub fn get_or_bake(
        &mut self,
        baker: &SdfBaker,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
    ) -> Result<Arc<GpuSdf>, String> {
        if let Some(v) = self.physics.get(&mesh.key) {
            mesh.check_key()?;
            return Ok(v.clone());
        }
        let field = Arc::new(baker.bake(device, queue, mesh)?);
        self.physics.insert(mesh.key, field.clone());
        Ok(field)
    }
    pub fn get_or_bake_gi(
        &mut self,
        baker: &SdfBaker,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
        materials: Option<&[u32]>,
    ) -> Result<Arc<GiSdf>, String> {
        validate_materials(mesh, materials)?;
        let key = (
            mesh.key,
            materials.map(|ids| Sha256::digest(bytemuck::cast_slice(ids)).into()),
        );
        if let Some(v) = self.gi.get(&key) {
            mesh.check_key()?;
            return Ok(v.clone());
        }
        let field = Arc::new(baker.bake_gi(device, queue, mesh, materials)?);
        self.gi.insert(key, field.clone());
        Ok(field)
    }
    pub fn clear(&mut self) {
        self.physics.clear();
        self.gi.clear();
    }
    pub fn bytes(&self) -> u64 {
        self.physics
            .values()
            .map(|f| f.resident_bytes())
            .sum::<u64>()
            + self.gi.values().map(|f| f.resident_bytes()).sum::<u64>()
    }
}
