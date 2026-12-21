//! Lossless graph-editor migration of a parameter read/sample into separate nodes.
use super::{
    SgEdge, SgKind, SgNode, SgNodeKind, SgNormalSpace, SgParamValue, SgTexType, ShaderGraph,
};
use std::collections::BTreeSet;

impl ShaderGraph {
    /// Edit only Surface/MaterialPass. The caller owns undo and saving.
    pub fn migrate_legacy_texture_properties(&mut self) -> usize {
        if !matches!(self.kind, SgKind::Surface | SgKind::MaterialPass) {
            return 0;
        }
        let mut texture_names = BTreeSet::new();
        let mut repeated_names = BTreeSet::new();
        let mut declared = BTreeSet::new();
        for p in &self.params {
            if !declared.insert(p.name.as_str()) {
                repeated_names.insert(p.name.as_str());
            }
            if !p.is_static && p.count.is_none() && matches!(p.default, SgParamValue::Texture(_)) {
                texture_names.insert(p.name.as_str());
            }
        }
        texture_names.retain(|name| !repeated_names.contains(name));
        let can_migrate = |n: &SgNode| matches!(&n.kind, SgNodeKind::ParamTexture { name, .. } if texture_names.contains(name.as_str()));
        let count = self
            .nodes
            .iter()
            .chain(self.subgraphs.iter().flat_map(|group| &group.nodes))
            .filter(|node| can_migrate(node))
            .count();
        let mut last_id = super::max_node_id(self);
        if count == 0 || last_id.checked_add(count as u64).is_none() {
            return 0;
        }

        // Stable direction and allocation order, with IDs global across subgraphs.
        migrate_texture_scope(
            &mut self.nodes,
            &mut self.edges,
            &texture_names,
            &mut last_id,
        );
        for group in &mut self.subgraphs {
            migrate_texture_scope(
                &mut group.nodes,
                &mut group.edges,
                &texture_names,
                &mut last_id,
            );
        }
        count
    }
}

fn migrate_texture_scope(
    nodes: &mut Vec<SgNode>,
    edges: &mut Vec<SgEdge>,
    names: &BTreeSet<&str>,
    last_id: &mut u64,
) {
    let mut sources = Vec::new();
    for node in nodes.iter_mut() {
        let SgNodeKind::ParamTexture { name, clamp, mip } = &node.kind else {
            continue;
        };
        if !names.contains(name.as_str()) {
            continue;
        }
        let texture_port = node.kind.inputs().len() as u32;
        // An old out-of-range wire must never become the new Texture2D input.
        edges.retain(|edge| edge.to_node != node.id || edge.to_port != texture_port);
        *last_id += 1;
        sources.push(SgNode::new(
            *last_id,
            [node.pos[0] - 200.0, node.pos[1]],
            SgNodeKind::TextureAssetParameter {
                name: name.clone(),
                legacy_clamp: Some(*clamp),
            },
        ));
        edges.push(SgEdge {
            from_node: *last_id,
            from_port: 0,
            to_node: node.id,
            to_port: texture_port,
        });
        node.kind = SgNodeKind::SampleTexture {
            mip: *mip,
            ty: SgTexType::Default,
            space: SgNormalSpace::Tangent,
        };
    }
    nodes.extend(sources);
}
