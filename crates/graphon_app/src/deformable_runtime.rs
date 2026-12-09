//! Persistent Stage 11 cloth runtime owned by the render thread.
//!
//! The main thread sends immutable Play inputs. The render thread owns every
//! wgpu object, advances tinyNeDO on the renderer device/queue, reconstructs the
//! visual cage on GPU and publishes the resulting stream directly to
//! graphon_render::DeformableGpuBridge. No simulation vertex readback occurs.

use std::{collections::{BTreeMap, BTreeSet}, path::Path, sync::Arc};

use glam::{Mat4, Vec3};
use graphon_deform::{
    animation::{AnimationCursor, AnimationFrame},
    cloth::ClothComponent,
    gpu::{
        allocator::BufferPool,
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
        weights::GpuWeights,
    },
    preprocess::PreparedMesh,
    render_mesh::{RenderMeshAsset, SimulationCageComponent},
    soft_body::{SoftBodyComponent, TetrahedralMeshAsset},
    topology::DeformableTopology,
    solver::{
        gpu_schedule::GpuSolverScheduler,
        schedule::{FrameClock, DEFAULT_MAX_STEPS_PER_FRAME},
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    mesh::DeformableMesh,
    DeformableAsset, DeformableBackend, DeformableSolverConfig,
};
use graphon_render::{
    deformable_gpu::GpuDeformableStream,
    mesh::{MeshAsset, MeshId},
    RenderSnapshot, Renderer,
};

use crate::world::World;

/// CPU-side inputs for one cloth object. All referenced simulation/animation
/// data is immutable after the frame is sent to the render thread.
#[derive(Clone)]
pub struct ClothPlayFrame {
    pub object_id: u64,
    pub mesh: MeshId,
    pub asset: Arc<DeformableAsset>,
    pub component: ClothComponent,
    /// World transform at the latest main-thread simulation point. The GPU
    /// cloth itself runs in world space; this transform is used for rebuilds
    /// and local WindVolume directions.
    pub model: Mat4,
    pub wind: [f64; 3],
    pub animation: Option<AnimationFrame>,
    pub reset_epoch: u64,
}

/// Snapshot live Stage 11 inputs after animation/Behavior Graph updates.
/// Material overrides were already resolved by DeformablePlayState.
pub fn collect_cloth_frames(world: &World) -> Vec<ClothPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let (Some(component), Some(asset)) = (active.components.cloth, active.asset.as_ref()) else {
            continue;
        };
        let Some(object) = world.instances.iter().find(|object| object.id == object_id) else {
            continue;
        };
        let component = component.with_material(*asset.material());
        let wind = effective_wind(object.instance.transform, &active.components.wind_volumes);
        frames.push(ClothPlayFrame {
            object_id,
            mesh: object.instance.mesh,
            asset: Arc::clone(asset),
            component,
            model: object.instance.transform,
            wind,
            animation: state.animation_frames.get(&object_id).cloned(),
            reset_epoch: state.animation_epochs.get(&object_id).copied().unwrap_or(0),
        });
    }
    frames
}


#[derive(Clone)]
pub struct SoftBodyPlayFrame {
    pub object_id: u64,
    pub mesh: MeshId,
    pub asset: Arc<DeformableAsset>,
    pub component: SoftBodyComponent,
    /// World transform at the latest main-thread simulation point.
    pub model: Mat4,
    pub animation: Option<AnimationFrame>,
    pub reset_epoch: u64,
}

/// Snapshot live Stage 12 inputs after animation/Behavior Graph updates.
pub fn collect_soft_body_frames(world: &World) -> Vec<SoftBodyPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let (Some(component), Some(asset)) =
            (active.components.soft_body.clone(), active.asset.as_ref())
        else {
            continue;
        };
        let Some(object) = world.instances.iter().find(|object| object.id == object_id) else {
            continue;
        };
        frames.push(SoftBodyPlayFrame {
            object_id,
            mesh: object.instance.mesh,
            asset: Arc::clone(asset),
            component,
            model: object.instance.transform,
            animation: state.animation_frames.get(&object_id).cloned(),
            reset_epoch: state.animation_epochs.get(&object_id).copied().unwrap_or(0),
        });
    }
    frames
}

fn effective_wind(model: Mat4, volumes: &[crate::deformable_assets::WindVolume]) -> [f64; 3] {
    if volumes.is_empty() {
        return [0.0; 3];
    }
    let sum = volumes.iter().fold(Vec3::ZERO, |sum, volume| {
        sum + model.transform_vector3(Vec3::from_array(volume.velocity))
    });
    let average = sum / volumes.len() as f32;
    [f64::from(average.x), f64::from(average.y), f64::from(average.z)]
}

struct ClothGpuContext {
    pipelines: ComputePipelines,
    weights: Arc<GpuWeights>,
    fp16: bool,
}

impl ClothGpuContext {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let tier = ShaderTier::preferred(device);
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights = GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self {
            pipelines,
            weights,
            fp16: tier.fp16(),
        })
    }
}

struct ClothGpuInstance {
    mesh: MeshId,
    source_generation: u64,
    component: ClothComponent,
    reset_epoch: u64,
    prepared: PreparedMesh,
    buffers: SimulationBuffers,
    clock: FrameClock,
    config: graphon_deform::DeformableSolverConfig,
    animation_cursor: AnimationCursor,
    topology_generation: u64,
}

/// Render-thread owner for all Stage 11 cloth solvers.
#[derive(Default)]
pub struct ClothGpuRuntime {
    context: Option<ClothGpuContext>,
    instances: BTreeMap<u64, ClothGpuInstance>,
    last_time_s: Option<f32>,
}

impl ClothGpuRuntime {
    pub fn update_and_publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[ClothPlayFrame],
    ) -> Result<(), String> {
        if frames.is_empty() {
            for object_id in self.instances.keys().copied().collect::<Vec<_>>() {
                renderer.remove_gpu_deformable(object_id);
            }
            self.instances.clear();
            self.last_time_s = None;
            return Ok(());
        }

        if self.context.is_none() {
            self.context = Some(ClothGpuContext::new(device)?);
        }
        let context = self.context.as_ref().expect("cloth context initialized");

        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self.instances.keys()
            .copied().filter(|id| !active.contains(id)).collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh)
                .ok_or_else(|| format!("cloth {} references absent render mesh", frame.object_id))?;
            let source_generation = source.generation;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source_generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });

            if rebuild {
                let topology_generation = self.instances.get(&frame.object_id)
                    .map_or(1, |instance| instance.topology_generation.wrapping_add(1).max(1));
                renderer.remove_gpu_deformable(frame.object_id);
                let instance = build_instance(
                    device,
                    queue,
                    context,
                    source,
                    frame,
                    topology_generation,
                )?;
                self.instances.insert(frame.object_id, instance);
            }

            let instance = self.instances.get_mut(&frame.object_id)
                .expect("cloth instance built above");
            let scheduler = pollster::block_on(GpuSolverScheduler::new(
                device,
                queue,
                &context.pipelines,
                &instance.buffers,
                Arc::clone(&context.weights),
            ))?;

            let mut options = StepOptions::default();
            instance.component.configure_step(&mut options, frame.wind);
            options.rest_excl_r2 = instance.prepared.rest_excl_r2;

            if let Some(animation) = frame.animation.as_ref() {
                if animation.current.targets.len() != instance.prepared.positions.len() {
                    return Err(format!(
                        "cloth {} animation target count differs from simulation vertices",
                        frame.object_id
                    ));
                }
                scheduler.advance_animated_frame(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    animation,
                    &mut instance.animation_cursor,
                    Some(&instance.prepared),
                    &[],
                    |_| options,
                    &mut (),
                )?;
            } else {
                scheduler.advance_frame(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    |_| (options, CapsuleSet::default()),
                    &mut (),
                )?;
            }

            let render = scheduler.reconstruct_render_mesh()?;
            if render.vertices as usize != source.cpu.vertices.len() {
                return Err(format!(
                    "cloth {} cage reconstruction produced {} vertices for {}-vertex render mesh",
                    frame.object_id,
                    render.vertices,
                    source.cpu.vertices.len()
                ));
            }

            // The solver and animation targets are world-space. Make the
            // renderer consume that final stream without applying the scene
            // transform a second time.
            for draw in snapshot.instances.iter_mut().filter(|draw| {
                draw.object_id == frame.object_id && draw.mesh == frame.mesh
            }) {
                draw.model = Mat4::IDENTITY;
                draw.prev_model = Mat4::IDENTITY;
            }

            renderer.publish_gpu_deformable(GpuDeformableStream {
                object_id: frame.object_id,
                mesh: frame.mesh,
                current: render.positions.clone(),
                // DeformableGpuBridge keeps its own last-rendered history.
                // The field remains a valid solver-produced storage stream for
                // consumers that inspect the contract directly.
                previous: render.positions.clone(),
                normals: render.normals.clone(),
                tangents: render.tangents.clone(),
                vertices: render.vertices,
                topology_generation: instance.topology_generation,
                reset_history: rebuild,
            })?;
        }

        Ok(())
    }
}

fn build_instance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    context: &ClothGpuContext,
    source: &MeshAsset,
    frame: &ClothPlayFrame,
    topology_generation: u64,
) -> Result<ClothGpuInstance, String> {
    let simulation = world_simulation_mesh(frame.asset.mesh(), frame.model)?;
    let visual = world_render_mesh(source, frame.model)?;

    let simulation_uvs = (visual.positions.len() == simulation.rest_positions.len())
        .then_some(visual.uvs.as_slice());
    let pins = frame.animation.as_ref().map_or_else(Vec::new, |animation| {
        animation.current.targets.iter().map(|target| target[3] == 1.0).collect()
    });
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("cloth hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared = frame.component.prepare(
        &simulation,
        &pins,
        simulation_uvs,
    )?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared.positions.len() {
            return Err(
                "animated cloth cannot weld simulation vertices without a target remap".into()
            );
        }
    }
    let render = SimulationCageComponent::default().bind(&prepared, &visual)?;
    let config = frame.component.solver_config(1.0 / 60.0).map_err(str::to_owned)?;
    let buffer_config = BufferConfig::for_mesh(&prepared).map_err(str::to_owned)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut pool,
        &prepared,
        buffer_config,
        context.fp16,
        &render,
    ).map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME)
        .map_err(str::to_owned)?;

    Ok(ClothGpuInstance {
        mesh: frame.mesh,
        source_generation: source.generation,
        component: frame.component,
        reset_epoch: frame.reset_epoch,
        prepared,
        buffers,
        clock,
        config,
        animation_cursor: AnimationCursor::default(),
        topology_generation,
    })
}



struct SoftBodyGpuContext {
    pipelines: ComputePipelines,
    weights: Arc<GpuWeights>,
    fp16: bool,
}

impl SoftBodyGpuContext {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let tier = ShaderTier::preferred(device);
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights = GpuWeights::load(device, &root, precision)
            .map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self {
            pipelines,
            weights,
            fp16: tier.fp16(),
        })
    }
}

struct SoftBodyGpuInstance {
    mesh: MeshId,
    source_generation: u64,
    component: SoftBodyComponent,
    reset_epoch: u64,
    prepared: PreparedMesh,
    buffers: SimulationBuffers,
    clock: FrameClock,
    config: DeformableSolverConfig,
    animation_cursor: AnimationCursor,
    topology_generation: u64,
}

/// Render-thread owner for all Stage 12 tetrahedral soft-body solvers.
#[derive(Default)]
pub struct SoftBodyGpuRuntime {
    context: Option<SoftBodyGpuContext>,
    instances: BTreeMap<u64, SoftBodyGpuInstance>,
    last_time_s: Option<f32>,
}

impl SoftBodyGpuRuntime {
    pub fn update_and_publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[SoftBodyPlayFrame],
    ) -> Result<(), String> {
        if frames.is_empty() {
            for object_id in self.instances.keys().copied().collect::<Vec<_>>() {
                renderer.remove_gpu_deformable(object_id);
            }
            self.instances.clear();
            self.last_time_s = None;
            return Ok(());
        }

        if self.context.is_none() {
            self.context = Some(SoftBodyGpuContext::new(device)?);
        }
        let context = self.context.as_ref().expect("soft body context initialized");

        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self.instances.keys()
            .copied().filter(|id| !active.contains(id)).collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh)
                .ok_or_else(|| format!("soft body {} references absent render mesh", frame.object_id))?;
            let source_generation = source.generation;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source_generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });

            if rebuild {
                let topology_generation = self.instances.get(&frame.object_id)
                    .map_or(1, |instance| instance.topology_generation.wrapping_add(1).max(1));
                renderer.remove_gpu_deformable(frame.object_id);
                let instance = build_soft_body_instance(
                    device,
                    queue,
                    context,
                    source,
                    frame,
                    topology_generation,
                )?;
                self.instances.insert(frame.object_id, instance);
            }

            let instance = self.instances.get_mut(&frame.object_id)
                .expect("soft body instance built above");
            let scheduler = pollster::block_on(GpuSolverScheduler::new(
                device,
                queue,
                &context.pipelines,
                &instance.buffers,
                Arc::clone(&context.weights),
            ))?;

            let mut options = StepOptions::default();
            options.rest_excl_r2 = instance.prepared.rest_excl_r2;

            if let Some(animation) = frame.animation.as_ref() {
                if animation.current.targets.len() != instance.prepared.positions.len() {
                    return Err(format!(
                        "soft body {} animation target count differs from simulation vertices",
                        frame.object_id
                    ));
                }
                scheduler.advance_animated_frame(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    animation,
                    &mut instance.animation_cursor,
                    Some(&instance.prepared),
                    &[],
                    |_| options,
                    &mut (),
                )?;
            } else {
                scheduler.advance_frame(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    |_| (options, CapsuleSet::default()),
                    &mut (),
                )?;
            }

            let render = scheduler.reconstruct_render_mesh()?;
            if render.vertices as usize != source.cpu.vertices.len() {
                return Err(format!(
                    "soft body {} reconstruction produced {} vertices for {}-vertex render mesh",
                    frame.object_id,
                    render.vertices,
                    source.cpu.vertices.len()
                ));
            }

            // Simulation and visual binding are world-space. The renderer must
            // not apply the scene transform a second time.
            for draw in snapshot.instances.iter_mut().filter(|draw| {
                draw.object_id == frame.object_id && draw.mesh == frame.mesh
            }) {
                draw.model = Mat4::IDENTITY;
                draw.prev_model = Mat4::IDENTITY;
            }

            renderer.publish_gpu_deformable(GpuDeformableStream {
                object_id: frame.object_id,
                mesh: frame.mesh,
                current: render.positions.clone(),
                previous: render.positions.clone(),
                normals: render.normals.clone(),
                tangents: render.tangents.clone(),
                vertices: render.vertices,
                topology_generation: instance.topology_generation,
                reset_history: rebuild,
            })?;
        }

        Ok(())
    }
}

fn build_soft_body_instance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    context: &SoftBodyGpuContext,
    source: &MeshAsset,
    frame: &SoftBodyPlayFrame,
    topology_generation: u64,
) -> Result<SoftBodyGpuInstance, String> {
    let simulation = world_simulation_mesh(frame.asset.mesh(), frame.model)?;
    let DeformableTopology::Tetrahedra(tetrahedra) = &simulation.topology else {
        return Err("soft body requires tetrahedral simulation topology".into());
    };
    let tet_asset = TetrahedralMeshAsset::new(
        simulation.rest_positions.clone(),
        tetrahedra.clone(),
    )?;
    let visual = world_render_mesh(source, frame.model)?;

    let pins = frame.animation.as_ref().map_or_else(Vec::new, |animation| {
        animation.current.targets.iter().map(|target| target[3] == 1.0).collect()
    });
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("soft body hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared_soft = frame.component.prepare(
        &tet_asset,
        &pins,
        Some(&visual.positions),
    )?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared_soft.mesh.positions.len() {
            return Err(
                "animated soft body cannot weld simulation vertices without a target remap".into()
            );
        }
    }

    let render = prepared_soft.bind_render_mesh(&visual)?;
    let config = DeformableSolverConfig {
        fixed_dt: 1.0 / 60.0,
        substeps: 2,
        iterations: 8,
        backend: DeformableBackend::Gpu,
    };
    config.validate().map_err(str::to_owned)?;
    let buffer_config = BufferConfig::for_mesh(&prepared_soft.mesh).map_err(str::to_owned)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut pool,
        &prepared_soft.mesh,
        buffer_config,
        context.fp16,
        &render,
    ).map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME)
        .map_err(str::to_owned)?;

    Ok(SoftBodyGpuInstance {
        mesh: frame.mesh,
        source_generation: source.generation,
        component: frame.component.clone(),
        reset_epoch: frame.reset_epoch,
        prepared: prepared_soft.mesh,
        buffers,
        clock,
        config,
        animation_cursor: AnimationCursor::default(),
        topology_generation,
    })
}

fn world_simulation_mesh(source: &DeformableMesh, model: Mat4) -> Result<DeformableMesh, String> {
    if !model.is_finite() {
        return Err("deformable world transform is non-finite".into());
    }
    let mut mesh = source.clone();
    for position in &mut mesh.rest_positions {
        *position = model.transform_point3(Vec3::from_array(*position)).to_array();
    }
    mesh.validate().map_err(str::to_owned)?;
    Ok(mesh)
}

fn world_render_mesh(source: &MeshAsset, model: Mat4) -> Result<RenderMeshAsset, String> {
    if source.cpu.indices.len() % 3 != 0 {
        return Err("deformable render mesh is not a triangle list".into());
    }
    let positions = source.cpu.vertices.iter()
        .map(|vertex| model.transform_point3(Vec3::new(vertex[0], vertex[1], vertex[2])).to_array())
        .collect();
    let uvs = source.cpu.vertices.iter().map(|vertex| [vertex[6], vertex[7]]).collect();
    let triangles = source.cpu.indices.chunks_exact(3)
        .map(|tri| [tri[0], tri[1], tri[2]])
        .collect();
    let render = RenderMeshAsset { positions, triangles, uvs };
    render.validate().map_err(str::to_owned)?;
    Ok(render)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deformable_assets::WindVolume;

    #[test]
    fn wind_volumes_are_transformed_and_averaged() {
        let model = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let wind = effective_wind(model, &[
            WindVolume {
                half_extents: [1.0; 3],
                velocity: [1.0, 0.0, 0.0],
                turbulence: 0.0,
            },
            WindVolume {
                half_extents: [1.0; 3],
                velocity: [3.0, 0.0, 0.0],
                turbulence: 0.0,
            },
        ]);
        assert!(wind[0].abs() < 1e-5);
        assert!((wind[2] + 2.0).abs() < 1e-5);
    }
}
