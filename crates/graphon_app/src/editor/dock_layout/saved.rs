//! A versioned, topology-only interchange format. Indices point strictly backwards in
//! postorder: a corrupt preference can never create a recursive/cyclic runtime tree.
use super::{DockPane, WORKSPACE_ID};
use egui_tiles::{Container, Linear, LinearDir, Tabs, Tile, TileId, Tiles, Tree};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

const VERSION: u8 = 1;
// One pane, its tabs, and a split per pane, plus headroom for a just-ended drag.
const MAX_NODES: usize = DockPane::ALL.len() * 4;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct SavedDockLayout {
    version: u8,
    nodes: Vec<Node>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Node {
    Pane {
        pane: DockPane,
    },
    Tabs {
        children: Vec<usize>,
        active: Option<usize>,
    },
    Split {
        vertical: bool,
        children: Vec<usize>,
        shares: Vec<f32>,
    },
}

/// A malformed/unknown workspace must not discard the rest of editor_settings.yaml.
pub(crate) fn deserialize_workspace<'de, D>(
    deserializer: D,
) -> Result<Option<SavedDockLayout>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = serde_yaml_ng::Value::deserialize(deserializer)?;
    let saved = serde_yaml_ng::from_value::<SavedDockLayout>(raw).ok();
    Ok(saved.filter(SavedDockLayout::valid))
}

impl SavedDockLayout {
    pub(super) fn capture(tree: &Tree<DockPane>) -> Option<Self> {
        fn visit(tree: &Tree<DockPane>, id: TileId, nodes: &mut Vec<Node>) -> Option<usize> {
            let item = match tree.tiles.get(id)? {
                Tile::Pane(pane) => Node::Pane { pane: *pane },
                Tile::Container(c) => {
                    let children = c
                        .children()
                        .map(|&child| visit(tree, child, nodes))
                        .collect::<Option<Vec<_>>>()?;
                    match c {
                        Container::Tabs(tabs) => Node::Tabs {
                            active: tabs
                                .active
                                .and_then(|id| tabs.children.iter().position(|&child| child == id)),
                            children,
                        },
                        Container::Linear(l) => Node::Split {
                            vertical: l.dir == LinearDir::Vertical,
                            shares: l.children.iter().map(|&id| l.shares[id]).collect(),
                            children,
                        },
                        // The workspace exposes splits and tabs, never Grid layout.
                        Container::Grid(_) => return None,
                    }
                }
            };
            let index = nodes.len();
            nodes.push(item);
            Some(index)
        }

        if tree.tiles.len() > MAX_NODES {
            return None;
        }
        let mut nodes = Vec::with_capacity(tree.tiles.len());
        visit(tree, tree.root?, &mut nodes)?;
        let saved = Self {
            version: VERSION,
            nodes,
        };
        saved.valid().then_some(saved)
    }

    fn valid(&self) -> bool {
        let n = self.nodes.len();
        if self.version != VERSION || n == 0 || n > MAX_NODES {
            return false;
        }
        let mut referenced = vec![false; n];
        let mut panes = HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let children = match node {
                Node::Pane { pane } => {
                    if !panes.insert(*pane) {
                        return false;
                    }
                    continue;
                }
                Node::Tabs { children, active } => {
                    if active.is_some_and(|active| active >= children.len()) {
                        return false;
                    }
                    children
                }
                Node::Split {
                    children, shares, ..
                } => {
                    if shares.len() != children.len()
                        || !shares
                            .iter()
                            .all(|&x| x.is_finite() && x > 0.0 && x <= 1.0e6)
                    {
                        return false;
                    }
                    children
                }
            };
            // Empty groups can exist between a drop and the next simplify pass.
            if children.len() > n {
                return false;
            }
            for &child in children {
                if child >= index || std::mem::replace(&mut referenced[child], true) {
                    return false;
                }
            }
        }
        panes.len() == DockPane::ALL.len() && referenced[..n - 1].iter().all(|&v| v)
    }

    pub(super) fn build_tree(&self) -> Option<Tree<DockPane>> {
        if !self.valid() {
            return None;
        }
        let mut tiles = Tiles::default();
        let mut ids = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            let children = |rows: &[usize]| rows.iter().map(|&i| ids[i]).collect::<Vec<_>>();
            let id = match node {
                Node::Pane { pane } => tiles.insert_pane(*pane),
                Node::Tabs {
                    children: rows,
                    active,
                } => {
                    let mut tabs = Tabs::new(children(rows));
                    tabs.active = active.map(|slot| tabs.children[slot]);
                    tiles.insert_container(tabs)
                }
                Node::Split {
                    vertical,
                    children: rows,
                    shares,
                } => {
                    let dir = if *vertical {
                        LinearDir::Vertical
                    } else {
                        LinearDir::Horizontal
                    };
                    let mut split = Linear::new(dir, children(rows));
                    for (&child, &share) in split.children.iter().zip(shares) {
                        split.shares.set_share(child, share);
                    }
                    tiles.insert_container(split)
                }
            };
            ids.push(id);
        }
        Some(Tree::new(WORKSPACE_ID, *ids.last()?, tiles))
    }
}
