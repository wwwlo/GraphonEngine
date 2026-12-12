use std::path::{Path, PathBuf};
#[derive(Clone, Copy, Debug)]
pub enum SimulationConfigFile {
    World,
    Cognition,
    Strategy,
    Quests,
    Names,
}
impl SimulationConfigFile {
    pub fn path(self, root: &Path) -> PathBuf {
        let suffix = match self {
            Self::World => "world",
            Self::Cognition => "cognition",
            Self::Strategy => "strategic",
            Self::Quests => "quests",
            Self::Names => "names",
        };
        let new = root.join(format!("simulation_{suffix}.yaml"));
        match new.try_exists() {
            Ok(false) => root.join(format!("alife_{suffix}.yaml")),
            _ => new,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_canonical_uses_legacy() {
        let root = Path::new("__nonexistent_simulation_config_fixture__");
        assert_eq!(
            SimulationConfigFile::World.path(root),
            root.join("alife_world.yaml")
        );
    }
}
