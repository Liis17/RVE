use engine_tree::{
    Branches, FoliageLayout, LeafShape, MAX_TREE_VERTICES, TreeAsset, TreeError, TreeMesh,
    TreeModel, TreeStyle, TreeTexture, TreeVertex, bark_textures, generate, leaf_texture, limits,
    presets,
};
use glam::Vec3;
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// Все заготовки в обоих стилях.
fn cases() -> impl Iterator<Item = (String, TreeAsset)> {
    presets().iter().flat_map(|preset| {
        [TreeStyle::Realistic, TreeStyle::Ps1].map(|style| {
            let tree = TreeAsset {
                style,
                ..preset.tree.clone()
            };
            (format!("{} {style:?}", preset.name), tree)
        })
    })
}

fn triangles(mesh: &TreeMesh) -> impl Iterator<Item = [&TreeVertex; 3]> {
    let (triangles, rest) = mesh.indices.as_chunks::<3>();
    assert!(rest.is_empty());
    triangles
        .iter()
        .map(|triangle| triangle.map(|index| &mesh.vertices[index as usize]))
}

fn position(vertex: &TreeVertex) -> Vec3 {
    vertex.position.into()
}

fn tangent(vertex: &TreeVertex) -> Vec3 {
    let [x, y, z, _] = vertex.tangent;
    Vec3::new(x, y, z)
}

fn face_normal(triangle: [&TreeVertex; 3]) -> Vec3 {
    let [a, b, c] = triangle.map(position);
    (b - a).cross(c - a)
}

/// Инварианты, верные для любого дерева: конечные данные, единичный базис, границы индексов.
fn assert_mesh(name: &str, mesh: &TreeMesh) {
    for vertex in &mesh.vertices {
        let values = vertex
            .position
            .iter()
            .chain(&vertex.normal)
            .chain(&vertex.uv)
            .chain(&vertex.tangent)
            .chain(&vertex.color)
            .chain([&vertex.bend, &vertex.flutter, &vertex.phase]);
        assert!(
            values.copied().all(f32::is_finite),
            "{name}: не число в {vertex:?}"
        );
        let normal = Vec3::from(vertex.normal);
        assert!((normal.length() - 1.0).abs() < 1e-3, "{name}: {vertex:?}");
        assert!(
            (tangent(vertex).length() - 1.0).abs() < 1e-3,
            "{name}: {vertex:?}"
        );
        assert!(
            normal.dot(tangent(vertex)).abs() < 1e-3,
            "{name}: {vertex:?}"
        );
        assert_eq!(vertex.tangent[3].abs(), 1.0, "{name}");
        assert!(
            vertex
                .color
                .iter()
                .all(|channel| (0.0..=1.0).contains(channel)),
            "{name}"
        );
        assert!((0.0..1.0).contains(&vertex.phase), "{name}");
        assert!(vertex.bend >= 0.0 && vertex.flutter >= 0.0, "{name}");
    }
    assert_eq!(mesh.indices.len() % 3, 0, "{name}");
    let count = mesh.vertices.len() as u32;
    assert!(mesh.indices.iter().all(|&index| index < count), "{name}");
}

#[test]
fn toml_round_trip_keeps_presets_and_readable_numbers() {
    for preset in presets() {
        let source = preset.tree.to_toml().unwrap();
        assert_eq!(
            TreeAsset::parse(&source).unwrap(),
            preset.tree,
            "{}",
            preset.name
        );
    }
    let source = TreeAsset::default().to_toml().unwrap();
    assert!(source.contains("radius = 0.19\n"), "{source}");
    assert!(source.contains("style = \"realistic\""), "{source}");
}

#[test]
fn only_version_is_required_and_missing_branches_mean_none() {
    let tree = TreeAsset::parse("version = 1").unwrap();
    let default = TreeAsset::default();
    assert!(tree.branches.is_empty());
    assert_eq!(
        TreeAsset {
            branches: default.branches.clone(),
            ..tree
        },
        default
    );

    let tree = TreeAsset::parse("version = 1\n[trunk]\nheight = 2\n[[branches]]\n").unwrap();
    assert_eq!(tree.trunk.height, 2.0);
    assert_eq!(tree.trunk.radius, default.trunk.radius);
    assert_eq!(tree.branches, [Branches::default()]);

    let error = TreeAsset::parse("seed = 2").unwrap_err();
    assert!(error.to_string().contains("version"), "{error}");
}

#[test]
fn unknown_fields_values_and_versions_are_rejected() {
    for source in [
        "version = 1\nheight = 2",
        "version = 1\n[trunk]\nheigth = 2",
        "version = 1\n[[branches]]\nlevel = 2",
        "version = 1\n[leaves]\nshape = \"star\"",
        "version = 1\nstyle = \"ps2\"",
        "version = 1\nseed = -1",
        "version = 1\n[trunk",
    ] {
        let error = TreeAsset::parse(source).unwrap_err();
        assert!(matches!(error, TreeError::Format(_)), "{source}: {error}");
    }
    // Версия проверяется раньше незнакомых полей.
    assert_eq!(
        TreeAsset::parse("version = 2\nnew_field = 1"),
        Err(TreeError::UnsupportedVersion(2))
    );
}

#[test]
fn ranges_and_non_finite_numbers_name_the_field() {
    for (source, field) in [
        ("[trunk]\nheight = 61", "trunk.height"),
        ("[trunk]\nheight = 0.1", "trunk.height"),
        ("[trunk]\nradius = nan", "trunk.radius"),
        ("[foliage]\nleaf_size = inf", "foliage.leaf_size"),
        ("[foliage]\ndensity = -1", "foliage.density"),
        (
            "[[branches]]\n[[branches]]\nangle = 200",
            "branches[1].angle",
        ),
        ("[[branches]]\ncount = 0", "branches[0].count"),
        ("[[branches]]\nstart = 0.9\nend = 0.2", "branches[0].start"),
        (
            "[[branches]]\n[[branches]]\n[[branches]]\n[[branches]]",
            "branches",
        ),
        ("[leaves]\ncolor_dark = [0, 2, 0]", "leaves.color_dark"),
        ("[leaves]\nper_card = 65", "leaves.per_card"),
        ("[bark]\ntexture = \"../bark.png\"", "bark.texture"),
        ("[bark]\ntexture = \"/bark.jpg\"", "bark.texture"),
        ("[wind]\nsway = 1.5", "wind.sway"),
    ] {
        let error = TreeAsset::parse(&format!("version = 1\n{source}")).unwrap_err();
        let message = error.to_string();
        assert!(message.starts_with(field), "{source}: {message}");
    }
    let error = TreeAsset::parse("version = 1\n[trunk]\ntaper = 3").unwrap_err();
    assert_eq!(
        error.to_string(),
        "trunk.taper must be a finite number between 0 and 0.95, got 3"
    );
}

#[test]
fn oversized_trees_fail_before_geometry_is_built() {
    let mut leaves = TreeAsset::default();
    leaves.foliage.density = 10.0;
    leaves.foliage.leaf_size = 0.02;
    leaves.foliage.cluster_radius = 10.0;
    let error = generate(&leaves).unwrap_err();
    assert!(
        matches!(error, TreeError::TooComplex { count, limit, .. }
            if count > 100_000_000 && limit == MAX_TREE_VERTICES),
        "{error}"
    );

    let branches = TreeAsset {
        branches: vec![
            Branches {
                count: 128,
                ..Branches::default()
            };
            3
        ],
        ..TreeAsset::default()
    };
    assert!(matches!(
        generate(&branches),
        Err(TreeError::TooComplex {
            what: "branches",
            ..
        })
    ));
}

#[test]
fn a_tree_without_bark_and_foliage_is_an_error() {
    let mut tree = TreeAsset::default();
    tree.trunk.height = 0.0;
    tree.branches.clear();
    // Без ствола и веток остаётся одна шапка на земле.
    let model = generate(&tree).unwrap();
    assert!(model.bark.vertices.is_empty());
    assert!(!model.leaves.vertices.is_empty());

    tree.foliage.density = 0.0;
    assert_eq!(generate(&tree), Err(TreeError::Empty));
    tree.trunk.height = 2.0;
    assert!(generate(&tree).unwrap().leaves.vertices.is_empty());
}

#[test]
fn generation_is_deterministic_and_depends_on_the_seed() {
    for (name, tree) in cases() {
        let model = generate(&tree).unwrap();
        assert_eq!(generate(&tree.clone()).unwrap(), model, "{name}");
        assert_eq!(leaf_texture(&tree), leaf_texture(&tree), "{name}");
        assert_eq!(bark_textures(&tree), bark_textures(&tree), "{name}");

        let other = TreeAsset {
            seed: tree.seed + 1,
            ..tree.clone()
        };
        assert_ne!(generate(&other).unwrap(), model, "{name}");
        assert_ne!(leaf_texture(&other), leaf_texture(&tree), "{name}");
        assert_ne!(bark_textures(&other), bark_textures(&tree), "{name}");
    }
}

#[test]
fn presets_have_valid_meshes_in_both_styles() {
    for (name, tree) in cases() {
        let TreeModel { bark, leaves } = generate(&tree).unwrap();
        for mesh in [&bark, &leaves] {
            assert_mesh(&name, mesh);
            for triangle in triangles(mesh) {
                assert!(
                    face_normal(triangle).length() > 1e-9,
                    "{name}: {triangle:?}"
                );
            }
        }
        for triangle in triangles(&bark) {
            let face = face_normal(triangle);
            for vertex in triangle {
                assert!(
                    face.dot(vertex.normal.into()) > 0.0,
                    "{name}: обход против нормали {triangle:?}"
                );
            }
        }
        let vertices = bark.vertices.len() + leaves.vertices.len();
        assert!(vertices as u64 <= MAX_TREE_VERTICES);
        if name.starts_with("ps1") && tree.style == TreeStyle::Ps1 {
            let count = (bark.indices.len() + leaves.indices.len()) / 3;
            assert!(count < 1200, "{name}: {count} треугольников");
        }
    }
}

#[test]
fn preset_names_are_unique_and_the_first_is_the_default() {
    let names = presets()
        .iter()
        .map(|preset| preset.name)
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), presets().len());
    assert_eq!(presets()[0].name, "round_tree");
    assert_eq!(presets()[0].tree, TreeAsset::default());
}

/// Крайние значения полей в случайных сочетаниях не дают NaN и паники.
#[test]
fn extreme_parameters_never_produce_broken_geometry() {
    let mut state = 7_u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state >> 33
    };
    let mut built = 0;
    for _ in 0..600 {
        let mut pick = |range: RangeInclusive<f32>| match next() % 3 {
            0 => *range.start(),
            1 => *range.end(),
            _ => (range.start() + range.end()) * 0.5,
        };
        let style = if pick(limits::UNIT) < 0.5 {
            TreeStyle::Realistic
        } else {
            TreeStyle::Ps1
        };
        let mut tree = TreeAsset {
            style,
            ..TreeAsset::default()
        };
        tree.trunk.height = pick(0.0..=limits::TRUNK_MIN_HEIGHT * 2.0);
        if tree.trunk.height > 0.3 {
            tree.trunk.height = pick(limits::TRUNK_MIN_HEIGHT..=60.0);
        }
        tree.trunk.radius = pick(limits::TRUNK_RADIUS);
        tree.trunk.taper = pick(limits::TRUNK_TAPER);
        tree.trunk.bend = pick(limits::TRUNK_BEND);
        tree.trunk.flare = pick(limits::TRUNK_FLARE);
        tree.branches = (0..pick(0.0..=3.0) as usize)
            .map(|_| Branches {
                count: pick(1.0..=7.0) as u32,
                start: pick(0.0..=0.5),
                end: pick(0.5..=1.0),
                length: pick(limits::BRANCH_LENGTH),
                tip_length: pick(limits::BRANCH_TIP_LENGTH),
                radius: pick(limits::BRANCH_RADIUS),
                angle: pick(limits::BRANCH_ANGLE),
                upturn: pick(limits::BRANCH_UPTURN),
                bend: pick(limits::BRANCH_BEND),
            })
            .collect();
        tree.foliage.layout = if pick(limits::UNIT) < 0.5 {
            FoliageLayout::Clusters
        } else {
            FoliageLayout::Branches
        };
        tree.foliage.cluster_radius = pick(limits::CLUSTER_RADIUS);
        tree.foliage.cluster_flatten = pick(limits::CLUSTER_FLATTEN);
        tree.foliage.start = pick(limits::FOLIAGE_START);
        tree.foliage.density = pick(limits::FOLIAGE_DENSITY);
        tree.foliage.leaf_size = pick(limits::LEAF_SIZE);
        tree.foliage.size_variation = pick(limits::SIZE_VARIATION);
        tree.foliage.tilt = pick(limits::LEAF_TILT);
        tree.bark.tile_size = pick(limits::TILE_SIZE);
        tree.leaves.color_variation = pick(limits::UNIT);
        match generate(&tree) {
            Ok(model) => {
                built += 1;
                assert_mesh("bark", &model.bark);
                assert_mesh("leaves", &model.leaves);
                let count = model.bark.vertices.len() + model.leaves.vertices.len();
                assert!(count as u64 <= MAX_TREE_VERTICES);
            }
            Err(TreeError::TooComplex { .. } | TreeError::Empty) => {}
            Err(error) => panic!("{error}: {tree:?}"),
        }
    }
    assert!(built > 200, "построено только {built}");
}

#[test]
fn bark_uv_has_a_closed_seam_and_follows_the_tangent_basis() {
    for (name, tree) in cases() {
        let bark = generate(&tree).unwrap().bark;
        let mut seams = 0;
        for vertex in bark.vertices.iter().filter(|vertex| vertex.uv[0] == 0.0) {
            // На шве та же точка повторена с целым u: рисунок сходится без зеркала.
            let twin = bark
                .vertices
                .iter()
                .find(|other| {
                    other.position == vertex.position
                        && other.uv[1] == vertex.uv[1]
                        && other.uv[0] >= 1.0
                })
                .unwrap_or_else(|| panic!("{name}: нет пары шва для {vertex:?}"));
            assert_eq!(twin.uv[0].fract(), 0.0, "{name}");
            if tree.style == TreeStyle::Realistic {
                assert_eq!(twin.normal, vertex.normal, "{name}");
                assert_eq!(twin.tangent, vertex.tangent, "{name}");
            }
            seams += 1;
        }
        assert!(seams > 0, "{name}");

        for [a, b, c] in triangles(&bark) {
            let (e1, e2) = (position(b) - position(a), position(c) - position(a));
            let (du1, dv1) = (b.uv[0] - a.uv[0], b.uv[1] - a.uv[1]);
            let (du2, dv2) = (c.uv[0] - a.uv[0], c.uv[1] - a.uv[1]);
            let area = du1 * dv2 - du2 * dv1;
            // Развёртка нигде не зеркальна: v растёт вниз, поэтому знак отрицателен.
            assert!(area < 0.0, "{name}");
            let along_u = (e1 * dv2 - e2 * dv1) / area;
            let along_v = (e2 * du1 - e1 * du2) / area;
            for vertex in [a, b, c] {
                let bitangent =
                    Vec3::from(vertex.normal).cross(tangent(vertex)) * vertex.tangent[3];
                assert!(along_u.dot(tangent(vertex)) > 0.0, "{name}");
                assert!(along_v.dot(bitangent) < 0.0, "{name}");
            }
        }
    }
}

#[test]
fn bark_texels_have_one_density_on_the_trunk_and_branches() {
    for style in [TreeStyle::Realistic, TreeStyle::Ps1] {
        let mut tree = TreeAsset {
            style,
            ..TreeAsset::default()
        };
        tree.trunk.radius = 0.4;
        tree.trunk.taper = 0.0;
        tree.trunk.flare = 0.0;
        tree.trunk.bend = 0.0;
        tree.branches[0].radius = 0.5;
        tree.branches[0].upturn = 0.0;
        tree.branches[0].bend = 0.0;
        tree.bark.tile_size = 0.2;
        let bark = generate(&tree).unwrap().bark;
        let (mut around, mut along) = (0, 0);
        for [a, b, c] in triangles(&bark) {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                let length = position(from).distance(position(to));
                let du = (to.uv[0] - from.uv[0]).abs() * tree.bark.tile_size;
                let dv = (to.uv[1] - from.uv[1]).abs() * tree.bark.tile_size;
                if dv == 0.0 && du > 0.0 {
                    // Хорда грани короче дуги, число повторов округлено до целого.
                    assert!((0.85..1.2).contains(&(du / length)), "{}", du / length);
                    around += 1;
                } else if du == 0.0 {
                    assert!((dv / length - 1.0).abs() < 0.01, "{}", dv / length);
                    along += 1;
                }
            }
        }
        assert!(around > 0 && along > 0);
    }
}

#[test]
fn leaf_cards_stay_inside_one_atlas_cell() {
    for (name, tree) in cases() {
        let leaves = generate(&tree).unwrap().leaves;
        let per_card = match tree.style {
            TreeStyle::Realistic => 6,
            TreeStyle::Ps1 => 4,
        };
        let mut used = BTreeSet::new();
        for card in leaves.vertices.chunks(per_card) {
            let cell = card[0].uv.map(|value| (value * 2.0) as u32);
            used.insert(cell);
            for vertex in card {
                for (uv, cell) in vertex.uv.iter().zip(cell) {
                    let local = uv * 2.0 - cell as f32;
                    assert!(
                        (1.0 / 33.0..=32.0 / 33.0).contains(&local),
                        "{name}: {local}"
                    );
                }
                assert_eq!(vertex.phase, card[0].phase, "{name}");
                assert_eq!(vertex.bend, card[0].bend, "{name}");
            }
            assert_eq!((card[0].flutter, card[1].flutter), (0.0, 0.0), "{name}");
            assert!(card[per_card - 1].flutter > 0.0, "{name}");
        }
        assert_eq!(used.len(), 4, "{name}");
    }

    // Своя текстура — одна карточка на весь файл.
    let mut tree = TreeAsset::default();
    tree.leaves.texture = Some("/leaf.png".to_owned());
    let leaves = generate(&tree).unwrap().leaves;
    assert_eq!(leaves.vertices[0].uv, [0.0, 1.0]);
    assert_eq!(leaves.vertices[5].uv, [1.0, 0.0]);
}

#[test]
fn the_root_is_fixed_and_the_sway_stays_within_a_fraction_of_the_height() {
    for (name, mut tree) in cases() {
        tree.wind.sway = 1.0;
        tree.wind.flutter = 1.0;
        let model = generate(&tree).unwrap();
        let height = model.bounds().1[1];
        for vertex in &model.bark.vertices {
            assert_eq!(vertex.flutter, 0.0, "{name}");
        }
        if tree.trunk.height > 0.0 {
            for vertex in &model.bark.vertices {
                if vertex.position[1] < 0.05 {
                    assert!(vertex.bend < 1e-3, "{name}: {vertex:?}");
                }
            }
        }
        let bend = model
            .bark
            .vertices
            .iter()
            .chain(&model.leaves.vertices)
            .map(|vertex| vertex.bend)
            .fold(0.0, f32::max);
        assert!(
            (0.06 * height..0.13 * height).contains(&bend),
            "{name}: {bend} при высоте {height}"
        );

        tree.wind.sway = 0.0;
        tree.wind.flutter = 0.0;
        let still = generate(&tree).unwrap();
        for vertex in still.bark.vertices.iter().chain(&still.leaves.vertices) {
            assert_eq!((vertex.bend, vertex.flutter), (0.0, 0.0), "{name}");
        }
    }
}

/// Наибольшая средняя разница между соседними столбцами и та же разница на краю плитки.
fn column_steps(texture: &TreeTexture, transpose: bool) -> (f32, f32) {
    let size = texture.width as usize;
    let at = |column: usize, row: usize| {
        let i = if transpose {
            column * size + row
        } else {
            row * size + column
        };
        f32::from(texture.rgba[i * 4])
    };
    let step = |column: usize| {
        (0..size)
            .map(|row| (at(column, row) - at((column + 1) % size, row)).abs())
            .sum::<f32>()
            / size as f32
    };
    let inside = (0..size - 1).map(step).fold(0.0, f32::max);
    (inside, step(size - 1))
}

#[test]
fn bark_textures_tile_without_a_seam() {
    for style in [TreeStyle::Realistic, TreeStyle::Ps1] {
        for seed in 1..4 {
            let textures = bark_textures(&TreeAsset {
                style,
                seed,
                ..TreeAsset::default()
            });
            assert_eq!(textures.normal.is_some(), style == TreeStyle::Realistic);
            for texture in [Some(&textures.albedo), textures.normal.as_ref()]
                .into_iter()
                .flatten()
            {
                for transpose in [false, true] {
                    let (inside, seam) = column_steps(texture, transpose);
                    assert!(seam <= inside, "{style:?} {seed}: {seam} > {inside}");
                }
            }
        }
    }
}

#[test]
fn ps1_textures_have_a_short_palette_and_binary_alpha() {
    for shape in [
        LeafShape::Round,
        LeafShape::Oval,
        LeafShape::Pointed,
        LeafShape::Needle,
    ] {
        for per_card in [1, 2, 20] {
            let mut tree = TreeAsset {
                style: TreeStyle::Ps1,
                ..TreeAsset::default()
            };
            tree.leaves.shape = shape;
            tree.leaves.per_card = per_card;
            let leaves = leaf_texture(&tree);
            for texture in [&bark_textures(&tree).albedo, &leaves] {
                assert_eq!((texture.width, texture.height), (64, 64));
                let pixels = texture.rgba.as_chunks::<4>().0;
                let palette = pixels.iter().collect::<BTreeSet<_>>();
                assert!(palette.len() <= 16, "{}", palette.len());
                assert!(palette.len() > 2);
                assert!(pixels.iter().all(|pixel| matches!(pixel[3], 0 | 255)));
            }
            let opaque = leaves.rgba.iter().skip(3).step_by(4).filter(|&&a| a == 255);
            assert!(opaque.count() > 40, "{shape:?} {per_card}: лист пропал");
        }
    }
}

#[test]
fn realistic_leaves_fill_the_background_with_the_outline_colour() {
    for (name, tree) in cases().filter(|(_, tree)| tree.style == TreeStyle::Realistic) {
        let texture = leaf_texture(&tree);
        let pixels = texture.rgba.as_chunks::<4>().0;
        let background = pixels[0];
        assert_eq!(background[3], 0, "{name}");
        let brightest = pixels.iter().map(|pixel| pixel[0]).max().unwrap();
        assert!(brightest > 200, "{name}: {brightest}");
        if tree.leaves.outline > 0.5 {
            assert!(background[0] < 140, "{name}: {background:?}");
        }
        // Поля ячеек пусты: соседние варианты не смешиваются.
        let size = texture.width as usize;
        for i in 0..size {
            for edge in [0, size / 2 - 1, size / 2, size - 1] {
                assert_eq!(pixels[i * size + edge][3], 0, "{name}");
                assert_eq!(pixels[edge * size + i][3], 0, "{name}");
            }
        }
    }
}

#[test]
fn dependencies_are_rooted_and_unique() {
    let mut tree = TreeAsset::default();
    assert!(tree.dependencies().is_empty());
    tree.bark.texture = Some("textures/bark.png".to_owned());
    tree.bark.normal_texture = Some("/textures/bark_n.PNG".to_owned());
    tree.leaves.texture = Some("/textures/bark.png".to_owned());
    tree.validate().unwrap();
    assert_eq!(
        tree.dependencies(),
        ["/textures/bark.png", "/textures/bark_n.PNG"]
    );
    let source = tree.to_toml().unwrap();
    assert_eq!(TreeAsset::parse(&source).unwrap(), tree);
}

#[test]
fn leaf_color_is_baked_without_changing_alpha() {
    for style in [TreeStyle::Realistic, TreeStyle::Ps1] {
        let mut tree = TreeAsset {
            style,
            ..Default::default()
        };
        let base = leaf_texture(&tree);
        tree.leaves.texture_color = [255, 0, 0];
        let tinted = leaf_texture(&tree);
        assert!(
            tinted
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 0 && p[3] > 0)
        );
        for (a, b) in base
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(tinted.rgba.as_chunks::<4>().0.iter())
        {
            assert_eq!(*b, [a[0], 0, 0, a[3]]);
        }
    }
}

#[test]
fn legacy_trees_do_not_shed_and_bad_rates_are_rejected() {
    let mut tree = TreeAsset::parse("version = 1").unwrap();
    assert!(!tree.leaves.falling);
    assert_eq!(tree.leaves.texture_color, [255; 3]);
    tree.leaves.falling = true;
    assert_eq!(TreeAsset::parse(&tree.to_toml().unwrap()).unwrap(), tree);
    tree.leaves.fall_rate = 0.;
    assert!(tree.validate().is_err());
    tree.leaves.fall_rate = 20.;
    tree.leaves.lifetime = f32::NAN;
    assert!(tree.validate().is_err());
}
