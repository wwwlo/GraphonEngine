//! Headless A-Life replay and performance runner. No renderer or scene mutation.
//! Usage:
//! cargo run -p graphon_app --bin alife_headless -- --fixture . --seed 42 --ticks 300
//! cargo run -p graphon_app --bin alife_headless -- --agents 1000 --ticks 300 --csv artifacts/alife/1000.csv
use graphon_alife::*;
use graphon_app::simulation_config_files::SimulationConfigFile;
use graphon_app::world::alife::{
    AlifeCognitionDefinition, AlifeQuestDefinition, AlifeWorldDefinition,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Options {
    fixture: Option<PathBuf>,
    csv: Option<PathBuf>,
    seed: u64,
    agents: usize,
    ticks: u64,
    roundtrip: bool,
    max_work: u32,
    workers: usize,
    adaptive: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            fixture: None,
            csv: None,
            seed: 42,
            agents: 1000,
            ticks: 300,
            roundtrip: false,
            max_work: 4096,
            workers: 1,
            adaptive: false,
        }
    }
}
fn options() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut opt = Options::default();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--fixture" => {
                opt.fixture = Some(PathBuf::from(args.next().ok_or("missing --fixture")?))
            }
            "--csv" => opt.csv = Some(PathBuf::from(args.next().ok_or("missing --csv")?)),
            "--seed" => {
                opt.seed = args
                    .next()
                    .ok_or("missing seed")?
                    .parse()
                    .map_err(|_| "invalid seed")?
            }
            "--agents" => {
                opt.agents = args
                    .next()
                    .ok_or("missing agents")?
                    .parse()
                    .map_err(|_| "invalid agents")?
            }
            "--ticks" => {
                opt.ticks = args
                    .next()
                    .ok_or("missing ticks")?
                    .parse()
                    .map_err(|_| "invalid ticks")?
            }
            "--max-work" => {
                opt.max_work = args
                    .next()
                    .ok_or("missing work budget")?
                    .parse()
                    .map_err(|_| "invalid work")?
            }
            "--workers" => {
                opt.workers = args
                    .next()
                    .ok_or("missing --workers")?
                    .parse()
                    .map_err(|_| "invalid worker count")?;
                if !matches!(opt.workers, 1 | 2 | 4) {
                    return Err("workers must be 1, 2 or 4".into());
                }
            }
            "--adaptive" => opt.adaptive = true,
            "--roundtrip" => opt.roundtrip = true,
            "--help" => {
                println!("--fixture PATH | --agents 100|1000|10000|100000 --seed N --ticks N --max-work N --workers 1|2|4 [--adaptive] --roundtrip --csv OUTPUT");
                std::process::exit(0)
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if opt.agents == 0 || opt.agents > 100_000 || opt.ticks == 0 || opt.max_work == 0 {
        return Err("agent count 1..100000, tick count > 0, work budget > 0".into());
    }
    Ok(opt)
}
fn read_yaml<T: serde::de::DeserializeOwned>(
    root: &std::path::Path,
    name: &str,
) -> Result<T, String> {
    let path = root.join(name);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_yaml_ng::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}
fn read_simulation<T: serde::de::DeserializeOwned>(
    root: &std::path::Path,
    file: SimulationConfigFile,
) -> Result<T, String> {
    let path = file.path(root);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_yaml_ng::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}
fn build(opt: &Options) -> Result<LivingWorld, String> {
    let settings = SimulationSettings {
        enabled: true,
        seed: opt.seed,
        max_work_per_tick: opt.max_work,
        max_catch_up_ticks: 16,
        ..Default::default()
    };
    let config = SimulationConfig::try_new(settings).map_err(|e| format!("{e:?}"))?;
    let mut registry = NpcDomain::default();
    let mut world_def = None;
    if let Some(dir) = &opt.fixture {
        let def: AlifeWorldDefinition = read_simulation(dir, SimulationConfigFile::World)?;
        for agent in &def.agents {
            let mut r = AgentRecord::new(agent.id, agent.prefab, agent.region, agent.max_health);
            r.position = agent.position;
            r.inventory = agent.inventory.clone();
            r.intent = agent.intent;
            r.simulation_profile = agent.simulation_profile;
            r.channel_preferences = agent.channel_preferences.clone();
            registry
                .register(r)
                .map_err(|e| format!("register demo agent: {e:?}"))?;
        }
        world_def = Some(def);
    } else {
        let archetype = AssetUid::new(7000201).map_err(|e| format!("{e:?}"))?;
        let region = RegionId::new(1).map_err(|e| format!("{e:?}"))?;
        for _ in 0..opt.agents {
            registry
                .spawn(archetype, region, 100.0)
                .map_err(|e| format!("spawn: {e:?}"))?;
        }
    }
    let mut world = LivingWorld::new(SimulationRuntime::new(config, registry));
    if let Some(def) = world_def {
        world.system.navigation =
            NavigationSystem::from_definitions(def.regions.clone(), def.portals)
                .map_err(|e| format!("navigation: {e:?}"))?;
        for region in &def.regions {
            world
                .system
                .residency
                .register(region.id, region.scene)
                .map_err(|e| format!("residency: {e:?}"))?;
        }
        world
            .configure_channel_lod(def.channel_lod)
            .map_err(|e| format!("channels: {e:?}"))?;
        for bake in def.local_bakes {
            world
                .system
                .navigation
                .set_bake(bake)
                .map_err(|e| format!("bake: {e:?}"))?;
        }
        for (portal, capacity) in def.portal_capacity {
            world
                .set_portal_capacity(portal, capacity)
                .map_err(|e| format!("capacity: {e:?}"))?;
        }
        for agent in def.agents {
            if let Some(destination) = agent.destination {
                world
                    .set_destination(agent.id, destination, agent.class, 1, 0)
                    .map_err(|e| format!("route: {e:?}"))?;
            }
        }
        let root = opt.fixture.as_ref().unwrap();
        let cognition: AlifeCognitionDefinition =
            read_simulation(root, SimulationConfigFile::Cognition)?;
        for terrain in cognition.terrains {
            world
                .cognition
                .terrains
                .define(terrain)
                .map_err(|e| format!("terrain: {e:?}"))?;
        }
        for (archetype, profile) in cognition.needs {
            world
                .cognition
                .needs
                .profile(archetype, profile)
                .map_err(|e| format!("needs: {e:?}"))?;
        }
        for (archetype, goals) in cognition.goals {
            world
                .cognition
                .configure(archetype, goals)
                .map_err(|e| format!("goals: {e:?}"))?;
        }
        for (archetype, rel) in cognition.logical_graphs {
            let graph: graphon_behavior::BehaviorGraph = read_yaml(&root.join("assets"), &rel)?;
            world
                .cognition
                .configure_logical_graph(archetype, graph)
                .map_err(|e| format!("logical graph: {e:?}"))?;
        }
        for (agent, facts) in cognition.facts {
            if world.runtime().registry().get(agent).is_none() {
                return Err("unknown A-Life fact owner".into());
            }
            world.cognition.set_facts(agent, facts);
        }
        for observation in cognition.knowledge {
            if world
                .runtime()
                .registry()
                .get(observation.observer)
                .is_none()
                || !world
                    .cognition
                    .knowledge
                    .observe(observation.observer, observation.observation)
            {
                return Err("invalid headless knowledge seed".into());
            }
        }
        let strategic: StrategicDefinition = read_simulation(root, SimulationConfigFile::Strategy)?;
        world
            .configure_strategy(strategic)
            .map_err(|e| format!("strategy: {e:?}"))?;
        let quests: AlifeQuestDefinition = read_simulation(root, SimulationConfigFile::Quests)?;
        world
            .configure_quests(&quests.leases)
            .map_err(|e| format!("quests: {e:?}"))?;
        for player in quests.authorized_players {
            world.quests.authorize_player(player, true);
        }
    } else {
        let region = RegionId::new(1).unwrap();
        world
            .system
            .navigation
            .add_region(RegionDefinition {
                id: region,
                scene: AssetUid::new(7000101).unwrap(),
            })
            .map_err(|e| format!("{e:?}"))?;
        world
            .system
            .residency
            .register(region, AssetUid::new(7000101).unwrap())
            .map_err(|e| format!("{e:?}"))?;
    }
    world.initialize_decisions();
    Ok(world)
}
fn canonical(world: &LivingWorld) -> String {
    format!("{:?}", world.checkpoint())
}
fn fingerprint(state: &str) -> u64 {
    state.bytes().fold(0xcbf29ce484222325u64, |acc, b| {
        acc.wrapping_mul(0x100000001b3) ^ u64::from(b)
    })
}
type TickSample = (u64, u64, u64, usize, usize, u64);

fn run(world: LivingWorld, opt: &Options) -> Result<(String, Vec<TickSample>), String> {
    if opt.workers == 1 {
        return run_with_executor(world, opt, &mut SerialExecutor);
    }
    let pool = graphon_app::background::BatchExecutor::new(opt.workers);
    let mut executor = graphon_app::alife_executor::AlifeBatchExecutor::new(&pool, 8);
    executor.force_workers(!opt.adaptive);
    run_with_executor(world, opt, &mut executor)
}

fn run_with_executor(
    mut world: LivingWorld,
    opt: &Options,
    executor: &mut impl JobExecutor,
) -> Result<(String, Vec<TickSample>), String> {
    let mut reports = Vec::new();
    let mut samples = Vec::new();
    let quantum = world.runtime().clock().tick_micros();
    for index in 0..opt.ticks {
        let started = Instant::now();
        world
            .advance(
                Duration::from_micros(quantum),
                executor,
                |_| Action::None,
                &mut reports,
            )
            .map_err(|e| format!("tick {}: {e:?}", index + 1))?;
        let elapsed = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        if opt.roundtrip && index == (opt.ticks - 1) / 2 {
            let yaml = serde_yaml_ng::to_string(&world.checkpoint())
                .map_err(|e| format!("checkpoint YAML encode: {e}"))?;
            let saved: LivingWorldCheckpoint = serde_yaml_ng::from_str(&yaml)
                .map_err(|e| format!("checkpoint YAML decode: {e}"))?;
            world =
                LivingWorld::restore(saved).map_err(|e| format!("checkpoint roundtrip: {e:?}"))?;
            println!(
                "ALIFE_YAML_ROUNDTRIP tick={} bytes={}",
                index + 1,
                yaml.len()
            );
        }
        let metric = world.runtime().metrics();
        samples.push((
            world.runtime().clock().tick().get(),
            elapsed,
            (metric.selection_nanos
                + metric.snapshot_nanos
                + metric.evaluate_nanos
                + metric.commit_nanos)
                .min(u64::MAX as u128) as u64
                / 1000,
            metric.due_jobs,
            metric.deferred_jobs,
            metric.oldest_due_age,
        ));
    }
    Ok((canonical(&world), samples))
}
fn write_csv(path: &std::path::Path, records: &[TickSample]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut text = String::from("tick,wall_us,core_us,due,deferred,oldest_due_age\n");
    for &(tick, wall, core, due, deferred, age) in records {
        text.push_str(&format!("{tick},{wall},{core},{due},{deferred},{age}\n"));
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}
fn main() {
    let result = (|| -> Result<(), String> {
        let options = options()?;
        let total = Instant::now();
        let world = build(&options)?;
        let agents = world.runtime().registry().len();
        let (state, records) = run(world, &options)?;
        let elapsed_ms = total.elapsed().as_millis();
        let digest = fingerprint(&state);
        println!(
            "ALIFE_EXECUTOR workers={} adaptive={}",
            options.workers,
            options.adaptive && options.workers > 1
        );
        if options.roundtrip {
            let mut uninterrupted = options.clone();
            uninterrupted.roundtrip = false;
            uninterrupted.workers = 1;
            let (baseline, _) = run(build(&uninterrupted)?, &uninterrupted)?;
            if state != baseline {
                return Err(format!(
                    "checkpoint replay diverged: restored={digest:016x} uninterrupted={:016x}",
                    fingerprint(&baseline)
                ));
            }
            println!("ALIFE_YAML_PARITY PASS fingerprint={digest:016x}");
        }
        if let Some(path) = &options.csv {
            write_csv(path, &records)?;
        }
        let mut wall = records.iter().map(|s| s.1).collect::<Vec<_>>();
        let mut core = records.iter().map(|s| s.2).collect::<Vec<_>>();
        wall.sort_unstable();
        core.sort_unstable();
        let p = |samples: &Vec<u64>, pct: usize| samples[(samples.len() - 1) * pct / 100];
        let max_deferred = records.iter().map(|r| r.4).max().unwrap_or(0);
        let max_age = records.iter().map(|r| r.5).max().unwrap_or(0);
        println!("ALIFE_RESULT seed={} agents={} ticks={} fingerprint={:016x} wall_p50_us={} wall_p95_us={} wall_p99_us={} core_p50_us={} core_p95_us={} core_p99_us={} max_deferred={} max_due_age={} elapsed_ms={} roundtrip={}",
            options.seed,agents,options.ticks,digest,
            p(&wall,50),p(&wall,95),p(&wall,99),
            p(&core,50),p(&core,95),p(&core,99),
            max_deferred,max_age,elapsed_ms,options.roundtrip);
        if options.fixture.is_none() && agents == 1000 {
            println!("ALIFE_GATE status=NOT_MEASURED reason=synthetic fixture has no materialized Play agents; core_us excludes strategic and rendering/physics costs");
        }
        Ok(())
    })();
    if let Err(message) = result {
        eprintln!("ALIFE_ERROR {message}");
        std::process::exit(1);
    }
}
