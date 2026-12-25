use crate::{
    Bark, Branches, Foliage, FoliageLayout, LeafShape, Leaves, TREE_FORMAT_VERSION, TreeAsset,
    TreeStyle, TreeWind, Trunk,
};
use std::sync::LazyLock;

/// Именованная заготовка дерева.
#[derive(Clone, Debug, PartialEq)]
pub struct TreePreset {
    /// Имя `snake_case`, постоянное между версиями.
    pub name: &'static str,
    pub tree: TreeAsset,
}

/// Встроенные заготовки; первая совпадает с [`TreeAsset::default`].
pub fn presets() -> &'static [TreePreset] {
    static PRESETS: LazyLock<Vec<TreePreset>> = LazyLock::new(|| {
        [
            ("round_tree", TreeAsset::default()),
            ("bush", bush()),
            ("oak", oak()),
            ("pine", pine()),
            ("ps1_tree", ps1_tree()),
            ("ps1_bush", ps1_bush()),
            ("ps1_pine", ps1_pine()),
        ]
        .into_iter()
        .map(|(name, tree)| TreePreset { name, tree })
        .collect()
    });
    &PRESETS
}

impl Default for TreeAsset {
    fn default() -> Self {
        Self {
            version: TREE_FORMAT_VERSION,
            style: TreeStyle::Realistic,
            seed: 9,
            trunk: Trunk::default(),
            branches: vec![Branches::default()],
            foliage: Foliage::default(),
            bark: Bark::default(),
            leaves: Leaves::default(),
            wind: TreeWind::default(),
        }
    }
}

impl Default for Trunk {
    fn default() -> Self {
        Self {
            height: 4.0,
            radius: 0.19,
            taper: 0.6,
            bend: 0.5,
            flare: 0.25,
        }
    }
}

impl Default for Branches {
    fn default() -> Self {
        Self {
            count: 5,
            start: 0.38,
            end: 0.86,
            length: 0.44,
            tip_length: 0.75,
            radius: 0.55,
            angle: 60.0,
            upturn: 0.35,
            bend: 0.3,
        }
    }
}

impl Default for Foliage {
    fn default() -> Self {
        Self {
            layout: FoliageLayout::Clusters,
            cluster_radius: 0.85,
            cluster_flatten: 0.08,
            start: 0.2,
            density: 3.0,
            leaf_size: 0.33,
            size_variation: 0.25,
            tilt: 34.0,
        }
    }
}

impl Default for Bark {
    fn default() -> Self {
        Self {
            color: [0.23, 0.17, 0.13],
            roughness: 0.9,
            tile_size: 0.6,
            texture: None,
            normal_texture: None,
        }
    }
}

impl Default for Leaves {
    fn default() -> Self {
        Self {
            texture_color: [255; 3],
            falling: false,
            fall_rate: 2.0,
            lifetime: 8.0,
            collisions: true,
            shape: LeafShape::Round,
            per_card: 1,
            color_light: [0.25, 0.6, 0.085],
            color_dark: [0.035, 0.23, 0.075],
            color_variation: 0.35,
            outline: 0.75,
            translucency: 0.35,
            alpha_cutoff: 0.5,
            texture: None,
        }
    }
}

impl Default for TreeWind {
    fn default() -> Self {
        Self {
            sway: 0.7,
            flutter: 0.4,
        }
    }
}

fn bush() -> TreeAsset {
    TreeAsset {
        seed: 4,
        trunk: Trunk {
            height: 0.0,
            radius: 0.05,
            ..Trunk::default()
        },
        branches: vec![Branches {
            count: 3,
            length: 0.55,
            tip_length: 0.8,
            radius: 0.6,
            angle: 52.0,
            upturn: 0.3,
            ..Branches::default()
        }],
        foliage: Foliage {
            cluster_radius: 0.55,
            cluster_flatten: 0.15,
            leaf_size: 0.25,
            tilt: 38.0,
            ..Foliage::default()
        },
        ..TreeAsset::default()
    }
}

fn oak() -> TreeAsset {
    TreeAsset {
        seed: 1,
        trunk: Trunk {
            height: 7.5,
            radius: 0.42,
            taper: 0.85,
            bend: 0.35,
            flare: 0.5,
        },
        branches: vec![
            Branches {
                count: 15,
                start: 0.26,
                end: 1.0,
                length: 0.62,
                tip_length: 0.5,
                radius: 0.5,
                angle: 60.0,
                upturn: 0.4,
                bend: 0.6,
            },
            Branches {
                count: 9,
                start: 0.3,
                end: 1.0,
                length: 0.42,
                tip_length: 0.55,
                radius: 0.5,
                angle: 48.0,
                upturn: 0.25,
                bend: 0.5,
            },
        ],
        foliage: Foliage {
            layout: FoliageLayout::Branches,
            start: 0.15,
            density: 9.0,
            leaf_size: 0.8,
            size_variation: 0.25,
            tilt: 50.0,
            ..Foliage::default()
        },
        bark: Bark {
            color: [0.21, 0.165, 0.125],
            tile_size: 1.0,
            ..Bark::default()
        },
        leaves: Leaves {
            shape: LeafShape::Oval,
            per_card: 11,
            color_light: [0.25, 0.42, 0.07],
            color_dark: [0.05, 0.14, 0.03],
            outline: 0.25,
            ..Leaves::default()
        },
        wind: TreeWind {
            sway: 0.6,
            flutter: 0.35,
        },
        ..TreeAsset::default()
    }
}

fn pine() -> TreeAsset {
    TreeAsset {
        seed: 5,
        trunk: Trunk {
            height: 9.0,
            radius: 0.22,
            taper: 0.9,
            bend: 0.06,
            flare: 0.3,
        },
        branches: vec![Branches {
            count: 84,
            start: 0.14,
            end: 0.97,
            length: 0.28,
            tip_length: 0.12,
            radius: 0.3,
            angle: 96.0,
            upturn: 0.12,
            bend: 0.15,
        }],
        foliage: Foliage {
            layout: FoliageLayout::Branches,
            start: 0.08,
            density: 7.0,
            leaf_size: 0.7,
            size_variation: 0.2,
            tilt: 48.0,
            ..Foliage::default()
        },
        bark: Bark {
            color: [0.19, 0.12, 0.085],
            tile_size: 0.7,
            ..Bark::default()
        },
        leaves: Leaves {
            shape: LeafShape::Needle,
            per_card: 56,
            color_light: [0.12, 0.27, 0.1],
            color_dark: [0.02, 0.085, 0.05],
            color_variation: 0.25,
            outline: 0.0,
            translucency: 0.15,
            alpha_cutoff: 0.4,
            ..Leaves::default()
        },
        wind: TreeWind {
            sway: 0.6,
            flutter: 0.2,
        },
        ..TreeAsset::default()
    }
}

fn ps1_tree() -> TreeAsset {
    TreeAsset {
        style: TreeStyle::Ps1,
        foliage: Foliage {
            density: 2.6,
            leaf_size: 0.85,
            tilt: 26.0,
            ..Foliage::default()
        },
        leaves: Leaves {
            per_card: 16,
            outline: 0.5,
            ..Leaves::default()
        },
        ..TreeAsset::default()
    }
}

fn ps1_bush() -> TreeAsset {
    TreeAsset {
        style: TreeStyle::Ps1,
        foliage: Foliage {
            density: 2.6,
            leaf_size: 0.55,
            ..bush().foliage
        },
        leaves: ps1_tree().leaves,
        ..bush()
    }
}

fn ps1_pine() -> TreeAsset {
    let pine = pine();
    TreeAsset {
        style: TreeStyle::Ps1,
        trunk: Trunk {
            height: 6.0,
            ..pine.trunk
        },
        branches: vec![Branches {
            count: 26,
            ..pine.branches[0].clone()
        }],
        foliage: Foliage {
            start: 0.0,
            density: 5.0,
            leaf_size: 1.15,
            ..pine.foliage
        },
        leaves: Leaves {
            per_card: 28,
            ..pine.leaves
        },
        ..pine
    }
}
