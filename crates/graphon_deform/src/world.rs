use crate::{DeformableAsset, DeformableSolverConfig};
use glam::{Mat4, Vec3};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeformableHandle(u64);

pub struct DeformableInstance {
    asset: Arc<DeformableAsset>,
    positions: Vec<[f32; 3]>,
    velocities: Vec<[f32; 3]>,
}

impl DeformableInstance {
    pub fn asset(&self) -> &DeformableAsset {
        &self.asset
    }
    pub fn positions(&self) -> &[[f32; 3]] {
        &self.positions
    }
    pub fn velocities(&self) -> &[[f32; 3]] {
        &self.velocities
    }
}

#[derive(Default)]
pub struct DeformableWorld {
    config: DeformableSolverConfig,
    next_handle: u64,
    instances: BTreeMap<DeformableHandle, DeformableInstance>,
}

impl DeformableWorld {
    pub fn new(config: DeformableSolverConfig) -> Result<Self, &'static str> {
        config.validate()?;
        Ok(Self {
            config,
            ..Self::default()
        })
    }

    pub fn config(&self) -> &DeformableSolverConfig {
        &self.config
    }
    pub fn set_config(&mut self, config: DeformableSolverConfig) -> Result<(), &'static str> {
        config.validate()?;
        self.config = config;
        Ok(())
    }

    pub fn spawn(&mut self, asset: Arc<DeformableAsset>) -> Result<DeformableHandle, &'static str> {
        self.spawn_transformed(asset, Mat4::IDENTITY)
    }

    /// Convert local asset rest positions to independent world-space Play state.
    /// The shared source mesh remains immutable and can be used by other nodes.
    pub fn spawn_transformed(
        &mut self,
        asset: Arc<DeformableAsset>,
        transform: Mat4,
    ) -> Result<DeformableHandle, &'static str> {
        if !transform.is_finite() {
            return Err("invalid deformable entity transform");
        }
        let handle = DeformableHandle(self.next_handle);
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .ok_or("handle space exhausted")?;
        let positions: Vec<[f32; 3]> = asset
            .mesh()
            .rest_positions
            .iter()
            .map(|&p| transform.transform_point3(Vec3::from_array(p)).to_array())
            .collect();
        if positions.iter().flatten().any(|v| !v.is_finite()) {
            return Err("non-finite transformed deformable position");
        }
        let velocities = vec![[0.0; 3]; positions.len()];
        self.instances.insert(
            handle,
            DeformableInstance {
                asset,
                positions,
                velocities,
            },
        );
        Ok(handle)
    }

    pub fn get(&self, handle: DeformableHandle) -> Option<&DeformableInstance> {
        self.instances.get(&handle)
    }

    pub fn remove(&mut self, handle: DeformableHandle) -> Option<DeformableInstance> {
        self.instances.remove(&handle)
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (DeformableHandle, &DeformableInstance)> {
        self.instances
            .iter()
            .map(|(handle, instance)| (*handle, instance))
    }
}
