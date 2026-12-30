//! Offline gameplay validation. Print a Mermaid dependency graph even on failure.
use graphon_app::{
    asset_ids::AssetRegistry,
    behavior_graph::{bg_registry, load_geb_str, BgParamValue},
    input_map::InputMapAsset,
    project::ProjectSettings,
    scene::{GameplaySchemaRegistry, GameplayValue, GesDocument, GesNode, GesRef, SceneData},
};
use std::{collections::BTreeMap, fs, path::Path};

fn flatten<'a>(nodes: &'a [GesNode], all: &mut Vec<&'a GesNode>) {
    for node in nodes {
        all.push(node);
        flatten(&node.children, all);
    }
}

#[derive(Default)]
struct Audit {
    labels: BTreeMap<String, usize>,
    errors: Vec<String>,
}

impl Audit {
    fn vertex(&mut self, label: &str) -> usize {
        let next = self.labels.len();
        *self.labels.entry(label.to_owned()).or_insert_with(|| {
            let safe: String = label
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || " ./_-".contains(c) {
                        c
                    } else {
                        ' '
                    }
                })
                .collect();
            println!("  n{next}[\"{safe}\"]");
            next
        })
    }

    fn edge(&mut self, from: &str, to: &str) {
        let a = self.vertex(from);
        let b = self.vertex(to);
        println!("  n{a} --> n{b}");
    }

    fn file(&mut self, owner: &str, path: &str) {
        let path = path
            .trim_start_matches("file:")
            .trim_start_matches("assets/")
            .split('#')
            .next()
            .unwrap();
        if path.is_empty() || path.starts_with("procedural:") {
            return;
        }
        self.edge(owner, path);
        if !Path::new("assets").join(path).is_file() {
            self.errors.push(format!("{owner}: missing asset {path}"));
        }
    }

    fn asset(&mut self, owner: &str, r: &GesRef, assets: &AssetRegistry) {
        if r.uid == 0 {
            self.file(owner, &r.path);
        } else if let Some(path) = assets.path_of(r.uid) {
            self.file(owner, path);
        } else {
            self.errors
                .push(format!("{owner}: unresolved UID {}", r.uid));
        }
    }

    fn graph(&mut self, path: &str, nodes: &[&GesNode]) {
        let result = fs::read_to_string(Path::new("assets").join(path))
            .map_err(|e| e.to_string())
            .and_then(|text| load_geb_str(&text));
        let graph = match result {
            Ok(graph) => graph,
            Err(e) => {
                self.errors.push(format!("{path}: {e}"));
                return;
            }
        };
        if let Err(e) = graph.compile(&bg_registry()) {
            self.errors.push(format!("{path}: {e:?}"));
        }
        for node in graph.nodes {
            if let Some(BgParamValue::Str(event)) = node.param("event") {
                let event = format!("event {event}");
                match node.kind.as_str() {
                    "send-event" => self.edge(path, &event),
                    "on-event" => self.edge(&event, path),
                    _ => {}
                }
            }
            if node.kind == "find-by-tag" {
                if let Some(BgParamValue::Str(tag)) = node.param("tag") {
                    let mut found = false;
                    for target in nodes.iter().filter(|n| n.tags.contains(tag)) {
                        self.edge(path, &label(target));
                        found = true;
                    }
                    if !found {
                        self.errors.push(format!("{path}: missing tag {tag}"));
                    }
                }
            }
        }
    }
}

fn label(node: &GesNode) -> String {
    format!("{} {}", node.id, node.name)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: gameplay_audit assets/scenes/<scene>.ges")?;
    let text = fs::read_to_string(path)?;
    let assets = AssetRegistry::scan_read_only(Path::new("assets"));
    let scene = SceneData::from_ges_str(&text, &assets)?;
    scene.validate()?;
    let doc: GesDocument = serde_yaml_ng::from_str(&text)?;
    let schemas = GameplaySchemaRegistry::load_dir(Path::new("assets/gameplay_components"))?;
    let project = ProjectSettings::from_gproj_str(&fs::read_to_string("project.gproj")?)?;
    let input = match project.input_map {
        Some(rel) => {
            InputMapAsset::from_geim_str(&fs::read_to_string(Path::new("assets").join(rel))?)?
        }
        None => InputMapAsset::default_map(),
    };
    let mut nodes = Vec::new();
    flatten(&doc.nodes, &mut nodes);
    let mut report = Audit::default();
    println!("flowchart LR");
    for node in &nodes {
        let owner = label(node);
        for graph in &node.behavior_graph {
            let path = assets.path_of(graph.uid).unwrap_or(&graph.path);
            report.edge(&owner, path);
            report.graph(path, &nodes);
        }
        if let Some(canvas) = &node.canvas {
            report.asset(&owner, &canvas.doc, &assets);
            report.file(&owner, &canvas.view_model);
        }
        let Some(mesh) = &node.mesh else { continue };
        if let Some(action) = &mesh.interactable {
            if input.action(&action.action).is_none() {
                report
                    .errors
                    .push(format!("{owner}: unknown action {}", action.action));
            }
        }
        for (name, fields) in &mesh.gameplay {
            let component = format!("{owner} / {name}");
            report.edge(&owner, &component);
            match schemas.schemas.get(name) {
                Some(schema) => {
                    if let Err(e) = schema.validate(fields) {
                        report.errors.push(format!("{component}: {e}"));
                    }
                }
                None => report.errors.push(format!("{component}: unknown schema")),
            }
            for (key, value) in fields {
                if name == "Inspect" && key.ends_with("_action") {
                    if let GameplayValue::String(action) = value {
                        if !action.is_empty() && input.action(action).is_none() {
                            report
                                .errors
                                .push(format!("{component}.{key}: unknown action {action}"));
                        }
                    }
                }
                value.visit_references(&mut |reference| match reference {
                    GameplayValue::Asset(asset) => report.asset(&component, asset, &assets),
                    GameplayValue::Entity(id) if *id != 0 => {
                        match nodes.iter().find(|n| n.id == *id) {
                            Some(target) => report.edge(&component, &label(target)),
                            None => report
                                .errors
                                .push(format!("{component}.{key}: missing entity {id}")),
                        }
                    }
                    _ => {}
                });
            }
        }
    }
    for error in &report.errors {
        eprintln!("{error}");
    }
    if !report.errors.is_empty() {
        return Err(format!("{} errors", report.errors.len()).into());
    }
    Ok(())
}
