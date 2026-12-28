//! Встроенный шейдер деревьев: ветер в uniform кадра, границы меша и CPU-эталон `tree_wind.glsl`.

use crate::*;

/// Период общей фазы качания. Все частоты `tree_wind.glsl` делают за него целое число оборотов.
const SWAY_PERIOD_SECONDS: f64 = 128.0;

/// Поля `wind` и `wind_time` uniform кадра. Нечисловой ветер считается штилем.
///
/// Прошлый кадр передаётся с точкой отсчёта текущего: его матрицы уже переведены в неё.
pub(crate) fn wind_uniform(wind: Wind, time: f64, origin: ViewOrigin) -> [f32; 8] {
    let time = if time.is_finite() { time } else { 0.0 };
    let angle = wind.direction.to_radians();
    let [phase_x, phase_z] = terrain_foliage::wind::phase(wind, time, origin);
    let values = [
        angle.sin(),
        angle.cos(),
        wind.strength,
        wind.gust_strength,
        phase_x,
        phase_z,
        wind.gust_frequency,
        (time.rem_euclid(SWAY_PERIOD_SECONDS) * (std::f64::consts::TAU / SWAY_PERIOD_SECONDS))
            as f32,
    ];
    if values.into_iter().all(f32::is_finite) {
        values
    } else {
        [0.0; 8]
    }
}

/// Фаза качания деревьев, которую даёт сама точка отсчёта вида; коэффициенты — `tree_wind.glsl`.
pub(crate) fn origin_phase(origin: ViewOrigin) -> f32 {
    let [x, _, z] = origin.to_meters();
    (x * f64::from(0.37_f32) + z * f64::from(0.53_f32)).rem_euclid(std::f64::consts::TAU) as f32
}

/// AABB меша дерева, расширенная на наибольшее смещение каждой вершины ветром.
pub(crate) fn wind_bounds(vertices: &[Vertex], tree: &[TreeVertex]) -> Option<LocalBounds> {
    let mut bounds = LocalBounds::from_vertices(vertices)?;
    for (vertex, tree) in vertices.iter().zip(tree) {
        let reach = tree.bend + tree.flutter;
        for axis in 0..3 {
            bounds.min[axis] = bounds.min[axis].min(vertex.position[axis] - reach);
            bounds.max[axis] = bounds.max[axis].max(vertex.position[axis] + reach);
        }
    }
    Some(bounds)
}

/// Дерево рисует встроенный шейдер дерева, только если его данные есть и у материала, и у меша.
pub(crate) fn uses_tree_shader(
    tree_material: bool,
    shader: Option<ShaderId>,
    tree_mesh: bool,
) -> bool {
    tree_material && shader.is_none() && tree_mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::front::glsl;

    const TREE_WIND: &str = include_str!("../shaders/tree_wind.glsl");

    /// Константа из шейдера: эталон не хранит вторую копию чисел.
    fn constant(name: &str) -> f32 {
        let start = TREE_WIND
            .find(&format!("const float {name} = "))
            .unwrap_or_else(|| panic!("{name}"));
        let line = TREE_WIND[start..].lines().next().unwrap();
        let value = line.rsplit(" = ").next().unwrap();
        value.trim_end_matches(';').parse().unwrap()
    }

    fn length(v: [f32; 3]) -> f32 {
        dot3(v, v).sqrt()
    }

    fn unit(v: [f32; 3]) -> [f32; 3] {
        scale3(v, 1.0 / length(v).max(1e-20))
    }

    fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|axis| a[axis] + b[axis])
    }

    fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|axis| a[axis] - b[axis])
    }

    /// Построчное зеркало `tree_wind` из `tree_wind.glsl`.
    fn displacement(
        wind: Wind,
        time: f64,
        model: [[f32; 4]; 4],
        position: [f32; 3],
        tree: TreeVertex,
    ) -> [f32; 3] {
        let phase = wind_uniform(wind, time, ViewOrigin::Absolute)[7];
        let root = [model[3][0], model[3][1], model[3][2]];
        let velocity = terrain_foliage::wind::velocity(wind, time, ViewOrigin::Absolute, root);
        let speed = length(velocity);
        if speed <= 0.0 {
            return [0.0; 3];
        }
        let columns: [[f32; 3]; 3] =
            std::array::from_fn(|axis| [model[axis][0], model[axis][1], model[axis][2]]);
        let to_model = |v: [f32; 3]| {
            std::array::from_fn(|axis| {
                dot3(columns[axis], v) / dot3(columns[axis], columns[axis]).max(1e-20)
            })
        };
        let up = unit(to_model([0.0, 1.0, 0.0]));
        let along: [f32; 3] = to_model(velocity);
        let along = unit(sub(along, scale3(up, dot3(along, up))));
        let across = cross3(up, along);
        let wave = |cycles: &str, offset: f32| (constant(cycles) * phase + offset).sin();
        let tree_phase = root[0] * 0.37 + root[2] * 0.53;
        let branch_phase = tree_phase + dot3(position, [0.7, 0.5, 0.6]);
        let sway = add(
            scale3(
                along,
                constant("TREE_LEAN")
                    + constant("TREE_SWAY") * wave("TREE_SWAY_CYCLES", tree_phase)
                    + constant("TREE_BRANCH_SWAY") * wave("TREE_BRANCH_CYCLES", branch_phase),
            ),
            scale3(
                across,
                constant("TREE_CROSS_SWAY") * wave("TREE_CROSS_CYCLES", branch_phase),
            ),
        );
        let amount = length(sway);
        let chord = tree.bend * amount * speed / (speed + constant("TREE_BEND_KNEE"));
        let height = dot3(position, up).max(0.0);
        let reach = height.max(chord).max(1e-6);
        let drop = 0.5 * chord * height / (reach * reach);
        let offset = sub(
            scale3(
                scale3(sway, 1.0 / amount.max(1e-20)),
                chord * (1.0 - drop * drop).sqrt(),
            ),
            scale3(up, chord * drop),
        );
        let leaf = std::f32::consts::TAU * tree.phase;
        let side =
            constant("TREE_FLUTTER_SIDE") * wave("TREE_FLUTTER_SIDE_CYCLES", leaf + tree_phase);
        let flutter = [
            leaf.cos() * side,
            constant("TREE_FLUTTER_UP") * wave("TREE_FLUTTER_UP_CYCLES", 3.0 * leaf),
            leaf.sin() * side,
        ];
        let fade = 0.7 + 0.3 * wave("TREE_FLUTTER_FADE_CYCLES", 5.0 * leaf);
        let strength = tree.flutter * fade * speed / (speed + constant("TREE_FLUTTER_KNEE"));
        add(offset, scale3(flutter, strength))
    }

    const STORM: Wind = Wind {
        direction: 37.0,
        strength: 50.0,
        gust_strength: 1.0,
        gust_frequency: 0.5,
    };
    const BREEZE: Wind = Wind {
        direction: 90.0,
        strength: 5.0,
        gust_strength: 0.0,
        gust_frequency: 0.5,
    };
    const LEAF: TreeVertex = TreeVertex {
        bend: 0.4,
        flutter: 0.05,
        phase: 0.3,
    };

    /// Наклонённый экземпляр с неравномерным масштабом и смещённым корнем.
    fn tilted_model() -> [[f32; 4]; 4] {
        let (sin, cos) = 0.4_f32.sin_cos();
        [
            [2.0 * cos, 2.0 * sin, 0.0, 0.0],
            [-0.5 * sin, 0.5 * cos, 0.0, 0.0],
            [0.0, 0.0, 1.5, 0.0],
            [12.0, 3.0, -7.0, 1.0],
        ]
    }

    #[test]
    fn calm_wind_keeps_geometry_exact() {
        let calm = Wind {
            strength: 0.0,
            ..STORM
        };
        for time in [0.0, 1.3, 1e7] {
            assert_eq!(
                displacement(calm, time, tilted_model(), [0.3, 4.0, 0.2], LEAF),
                [0.0; 3]
            );
        }
        // Шейдер выходит до любых вычислений с позицией, а сложение с нулём её не меняет.
        assert!(TREE_WIND.contains("if (speed <= 0.0) return vec3(0.0);"));
        assert!(include_str!("../shaders/scene_wind.glsl").contains("if (wind.z == 0.0) return"));
    }

    #[test]
    fn displacement_never_exceeds_bend_plus_flutter_and_stays_in_bounds() {
        let vertices =
            [[0.0, 0.0, 0.0], [0.4, 0.2, -0.3], [1.0, 5.0, -0.7]].map(|position| Vertex {
                position,
                ..Vertex::default()
            });
        let tree = [
            TreeVertex::default(),
            TreeVertex { bend: 3.0, ..LEAF },
            TreeVertex { bend: 0.8, ..LEAF },
        ];
        let bounds = wind_bounds(&vertices, &tree).unwrap();
        for model in [IDENTITY_MATRIX, tilted_model()] {
            for step in 0..4000 {
                for (vertex, tree) in vertices.iter().zip(tree) {
                    let offset =
                        displacement(STORM, step as f64 * 0.033, model, vertex.position, tree);
                    assert!(length(offset) <= tree.bend + tree.flutter + 1e-5);
                    let moved = add(vertex.position, offset);
                    assert!(moved.iter().zip(bounds.min).all(|(a, min)| *a >= min));
                    assert!(moved.iter().zip(bounds.max).all(|(a, max)| *a <= max));
                }
            }
        }
    }

    #[test]
    fn bending_keeps_the_distance_to_the_root() {
        let trunk = TreeVertex {
            bend: 1.0,
            ..TreeVertex::default()
        };
        for step in 0..500 {
            let position = [0.0, 6.0, 0.0];
            let offset = displacement(STORM, step as f64 * 0.1, IDENTITY_MATRIX, position, trunk);
            assert!((length(add(position, offset)) - 6.0).abs() < 1e-4);
            assert!(offset[1] <= 0.0);
        }
    }

    #[test]
    fn leaf_and_branch_with_equal_bend_move_together() {
        // У черешка flutter = 0: фаза вершины не должна разводить лист и ветку.
        let position = [0.8, 3.0, 0.4];
        for step in 0..200 {
            let time = step as f64 * 0.07;
            let at = |phase| {
                let tree = TreeVertex {
                    flutter: 0.0,
                    phase,
                    ..LEAF
                };
                displacement(STORM, time, tilted_model(), position, tree)
            };
            assert_eq!(at(0.0), at(0.77));
        }
    }

    #[test]
    fn steady_wind_leans_and_keeps_swaying() {
        let trunk = TreeVertex {
            bend: 1.0,
            ..TreeVertex::default()
        };
        let along = (0..2000)
            .map(|step| {
                displacement(
                    BREEZE,
                    step as f64 * 0.02,
                    IDENTITY_MATRIX,
                    [0.0, 5.0, 0.0],
                    trunk,
                )[0]
            })
            .collect::<Vec<_>>();
        let (min, max) = along.iter().fold((f32::MAX, f32::MIN), |(min, max), &v| {
            (min.min(v), max.max(v))
        });
        assert!(min > 0.05, "наклон по ветру: {min}");
        assert!(max - min > 0.15, "размах качания: {min}..{max}");
    }

    #[test]
    fn motion_is_continuous_across_phase_wraps_and_long_sessions() {
        let position = [0.5, 4.0, 0.1];
        let at = |time| displacement(BREEZE, time, IDENTITY_MATRIX, position, LEAF);
        for wrap in [
            SWAY_PERIOD_SECONDS,
            512.0,
            SWAY_PERIOD_SECONDS * 1_000_000.0,
        ] {
            assert!(length(sub(at(wrap - 1e-4), at(wrap + 1e-4))) < 1e-3);
        }
        // Кадр 1/60 с и через тысячу часов сдвигает лист так же плавно, как в начале.
        for start in [0.0, 3_600_000.0] {
            for step in 0..600 {
                let time = start + f64::from(step) / 60.0;
                assert!(length(sub(at(time), at(time + 1.0 / 60.0))) < 0.05);
            }
        }
        // За общий период каждая волна проходит целое число оборотов.
        for name in [
            "TREE_SWAY_CYCLES",
            "TREE_BRANCH_CYCLES",
            "TREE_CROSS_CYCLES",
            "TREE_FLUTTER_SIDE_CYCLES",
            "TREE_FLUTTER_UP_CYCLES",
            "TREE_FLUTTER_FADE_CYCLES",
        ] {
            assert_eq!(constant(name).fract(), 0.0, "{name}");
        }
    }

    #[test]
    fn invalid_wind_or_time_becomes_calm_or_still() {
        let broken = Wind {
            strength: f32::NAN,
            ..BREEZE
        };
        assert_eq!(wind_uniform(broken, 1.0, ViewOrigin::Absolute), [0.0; 8]);
        assert_eq!(
            wind_uniform(BREEZE, f64::INFINITY, ViewOrigin::Absolute),
            wind_uniform(BREEZE, 0.0, ViewOrigin::Absolute)
        );
    }

    #[test]
    fn wind_bounds_grow_per_vertex_and_keep_unknown_bounds() {
        let vertex = |position| Vertex {
            position,
            ..Vertex::default()
        };
        let vertices = [vertex([0.0; 3]), vertex([1.0, 2.0, 3.0])];
        let tree = [
            TreeVertex::default(),
            TreeVertex {
                bend: 0.25,
                flutter: 0.25,
                phase: 0.0,
            },
        ];
        assert_eq!(
            wind_bounds(&vertices, &tree),
            Some(LocalBounds {
                min: [0.0; 3],
                max: [1.5, 2.5, 3.5],
            })
        );
        assert_eq!(wind_bounds(&[vertex([f32::NAN; 3])], &tree[..1]), None);
    }

    #[test]
    fn expanded_bounds_survive_frustum_and_shadow_culling() {
        // Дерево за правой гранью clip space: ветер может внести крону в кадр.
        let vertices = [[1.1, 0.0, 0.5], [1.3, 0.2, 0.6]].map(|position| Vertex {
            position,
            ..Vertex::default()
        });
        let tree = [LEAF; 2];
        let frustum = Frustum::from_view_projection(IDENTITY_MATRIX);
        let rest = LocalBounds::from_vertices(&vertices).unwrap();
        let moving = wind_bounds(&vertices, &tree).unwrap();
        assert!(!frustum.intersects(IDENTITY_MATRIX, rest));
        assert!(frustum.intersects(IDENTITY_MATRIX, moving));
    }

    #[test]
    fn tree_shader_needs_material_and_mesh_and_yields_to_a_user_shader() {
        let user = Some(ShaderId(3));
        assert!(uses_tree_shader(true, None, true));
        assert!(!uses_tree_shader(true, None, false));
        assert!(!uses_tree_shader(false, None, true));
        assert!(!uses_tree_shader(true, user, true));
    }

    #[test]
    fn tree_pipelines_cover_every_pass_and_alpha_mode() {
        use DrawPipeline as P;
        let mask = AlphaMode::Mask { cutoff: 0.5 };
        let choose = |tree, alpha, pass| select_pipeline_choice(None, tree, alpha, pass, false);
        for (alpha, pass, expected) in [
            (AlphaMode::Opaque, DrawPass::Prepass, Some(P::Prepass)),
            (mask, DrawPass::Prepass, None),
            (AlphaMode::Opaque, DrawPass::OpaqueAndMask, Some(P::Opaque)),
            (mask, DrawPass::OpaqueAndMask, Some(P::Mask)),
            (AlphaMode::Blend, DrawPass::OpaqueAndMask, None),
            (AlphaMode::Blend, DrawPass::Blend, Some(P::Blend)),
            (mask, DrawPass::Blend, None),
            (mask, DrawPass::Overdraw, Some(P::Overdraw)),
            (mask, DrawPass::Wireframe, Some(P::Wireframe)),
        ] {
            assert_eq!(
                choose(true, alpha, pass),
                expected.map(PipelineChoice::Tree)
            );
            assert_eq!(
                choose(false, alpha, pass),
                expected.map(PipelineChoice::Builtin)
            );
        }
        let handle = <vk::Pipeline as vk::Handle>::from_raw;
        let pipelines = MeshPipelines {
            opaque: handle(1),
            opaque_equal: handle(2),
            prepass: handle(3),
            mask: handle(4),
            blend: handle(5),
            overdraw: handle(6),
            wireframe: None,
        };
        for (pipeline, depth_prepass, expected) in [
            (P::Opaque, false, 1),
            (P::Opaque, true, 2),
            (P::Prepass, true, 3),
            (P::Mask, true, 4),
            (P::Blend, true, 5),
            (P::Overdraw, false, 6),
            (P::Wireframe, false, 1),
        ] {
            assert_eq!(pipelines.select(pipeline, depth_prepass), handle(expected));
        }
    }

    fn parse(source: &str, stage: naga::ShaderStage, defines: &[(&str, &str)]) -> naga::Module {
        let source = source
            .replace(
                "// FOLIAGE_CARD_SHARED",
                include_str!("../shaders/foliage_card.glsl"),
            )
            .replace(
                "// FOLIAGE_CARD_LIT",
                &include_str!("../shaders/mesh.frag").replacen("#version 450", "", 1),
            )
            .replace("// TREE_WIND_SHARED", TREE_WIND)
            .replace(
                "// SCENE_WIND_SHARED",
                include_str!("../shaders/scene_wind.glsl"),
            );
        let mut options = glsl::Options::from(stage);
        options.defines.extend(
            defines
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        glsl::Frontend::default()
            .parse(&options, &source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)))
    }

    fn input_locations(module: &naga::Module) -> Vec<u32> {
        let mut locations = module.entry_points[0]
            .function
            .arguments
            .iter()
            .filter_map(|argument| match argument.binding {
                Some(naga::Binding::Location { location, .. }) => Some(location),
                _ => None,
            })
            .collect::<Vec<_>>();
        locations.sort_unstable();
        locations
    }

    fn uniform_offset(module: &naga::Module, member: &str) -> Option<u32> {
        module.types.iter().find_map(|(_, ty)| match &ty.inner {
            naga::TypeInner::Struct { members, .. } => members
                .iter()
                .find(|field| field.name.as_deref() == Some(member))
                .map(|field| field.offset),
            _ => None,
        })
    }

    #[test]
    fn vertex_streams_match_tree_shader_locations() {
        assert_eq!(size_of::<TreeVertex>(), 12);
        assert_eq!(std::mem::offset_of!(TreeVertex, bend), 0);
        assert_eq!(std::mem::offset_of!(TreeVertex, flutter), 4);
        assert_eq!(std::mem::offset_of!(TreeVertex, phase), 8);
        let mesh = parse(
            include_str!("../shaders/mesh.vert"),
            naga::ShaderStage::Vertex,
            &[("TREE", "1")],
        );
        let attributes = mesh_vertex_attributes();
        let mut locations = attributes.iter().map(|a| a.location).collect::<Vec<_>>();
        locations.sort_unstable();
        assert_eq!(input_locations(&mesh), locations);
        // Дерево не требует больше атрибутов, чем обычный меш.
        assert_eq!(locations.len() as u32, MESH_VERTEX_INPUT_ATTRIBUTES);
        let tree = attributes.iter().find(|a| a.location == 4).unwrap();
        assert_eq!((tree.binding, tree.offset), (1, 0));
        assert_eq!(tree.format, vk::Format::R32G32B32_SFLOAT);

        let shadow = parse(
            include_str!("../shaders/shadow.vert"),
            naga::ShaderStage::Vertex,
            &[("TREE", "1")],
        );
        let (bindings, attributes) = shadow_vertex_input(true, false);
        assert_eq!(
            input_locations(&shadow),
            attributes.iter().map(|a| a.location).collect::<Vec<_>>()
        );
        assert_eq!(attributes.last().unwrap().binding, SHADOW_TREE_BINDING);
        assert_eq!(bindings.last().unwrap().stride, 12);
        let (bindings, attributes) = shadow_vertex_input(false, false);
        assert_eq!((bindings.len(), attributes.len()), (2, 6));

        // Bindless-путь добавляет только номер материала из данных экземпляра.
        for tree in [false, true] {
            let mut defines = vec![("BINDLESS", "1")];
            if tree {
                defines.push(("TREE", "1"));
            }
            let shadow = parse(
                include_str!("../shaders/shadow.vert"),
                naga::ShaderStage::Vertex,
                &defines,
            );
            let (_, attributes) = shadow_vertex_input(tree, true);
            assert_eq!(
                input_locations(&shadow),
                attributes.iter().map(|a| a.location).collect::<Vec<_>>()
            );
            let material = attributes.last().unwrap();
            assert_eq!(
                (material.location, material.binding, material.offset),
                (7, SHADOW_INSTANCE_BINDING, INSTANCE_MATERIAL_OFFSET as u32)
            );
        }
    }

    #[test]
    fn wind_and_material_uniforms_match_shader_offsets() {
        for source in [
            include_str!("../shaders/mesh.vert"),
            include_str!("../shaders/shadow.vert"),
        ] {
            let module = parse(source, naga::ShaderStage::Vertex, &[("TREE", "1")]);
            assert_eq!(uniform_offset(&module, "wind"), Some(184 * 4));
            assert_eq!(uniform_offset(&module, "previous_wind"), Some(192 * 4));
            assert_eq!(uniform_offset(&module, "previous_wind_time"), Some(196 * 4));
            let plain = parse(source, naga::ShaderStage::Vertex, &[]);
            assert_eq!(uniform_offset(&plain, "wind"), None);
        }
        let material = Material {
            tree: Some(TreeSurface {
                leaves: true,
                pixelated: true,
                translucency: 0.4,
            }),
            ..Material::default()
        };
        let bytes = material_uniform_bytes(&material);
        let values = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes))
            .collect::<Vec<_>>();
        assert_eq!(&values[20..], &[1.0, 1.0, 0.4, 0.0]);
        // Остальной uniform не зависит от tree.
        assert_eq!(
            bytes[..80],
            material_uniform_bytes(&Material::default())[..80]
        );
    }

    #[test]
    fn foliage_tree_shaders_match_the_vertex_streams_and_frame_uniforms() {
        use terrain_foliage::mesh_gpu::vertex_input;
        let source = include_str!("../shaders/foliage_mesh.vert");
        let locations = |tree| {
            let mut locations = vertex_input(tree)
                .1
                .iter()
                .map(|attribute| attribute.location)
                .collect::<Vec<_>>();
            locations.sort_unstable();
            locations
        };
        let layers = MAX_LOCAL_SHADOW_LAYERS.to_string();
        for shadow in [
            &[][..],
            &[("SHADOW", "1")],
            &[
                ("SHADOW", "1"),
                ("LOCAL_SHADOW", "1"),
                ("MAX_LOCAL_SHADOW_LAYERS", layers.as_str()),
            ],
        ] {
            let tree = parse(
                source,
                naga::ShaderStage::Vertex,
                &[&[("TREE", "1")], shadow].concat(),
            );
            assert_eq!(input_locations(&tree), locations(true));
            for (member, offset) in [
                ("wind", 184 * 4),
                ("wind_time", 188 * 4),
                ("previous_wind", 192 * 4),
                ("previous_wind_time", 196 * 4),
            ] {
                let field = tree.types.iter().find_map(|(_, ty)| match &ty.inner {
                    naga::TypeInner::Struct { members, .. }
                        if members
                            .iter()
                            .any(|m| m.name.as_deref() == Some("water_time")) =>
                    {
                        members.iter().find(|m| m.name.as_deref() == Some(member))
                    }
                    _ => None,
                });
                assert_eq!(field.unwrap().offset, offset, "{member}");
            }
            // Static models neither read the stream nor compile the tree wind.
            let plain = parse(source, naga::ShaderStage::Vertex, shadow);
            assert_eq!(input_locations(&plain), locations(false));
            assert_eq!(uniform_offset(&plain, "water_time"), None);
            assert!(
                !plain
                    .functions
                    .iter()
                    .any(|(_, f)| { f.name.as_deref() == Some("tree_wind") })
            );
        }
        let (bindings, attributes) = vertex_input(true);
        assert_eq!((bindings[1].binding, bindings[1].stride), (1, 12));
        let stream = attributes.iter().find(|a| a.location == 4).unwrap();
        assert_eq!((stream.binding, stream.offset), (1, 0));
        assert_eq!(stream.format, vk::Format::R32G32B32_SFLOAT);
        // Position comes from one module with an invariant output, so EQUAL depth holds.
        assert!(source.contains("invariant gl_Position;"));
    }

    #[test]
    fn foliage_tree_depth_tests_the_same_alpha_as_colour() {
        let numbers = [
            ("CLUSTER_GRID_X", CLUSTER_GRID_X.to_string()),
            ("CLUSTER_GRID_Y", CLUSTER_GRID_Y.to_string()),
            ("CLUSTER_GRID_Z", CLUSTER_GRID_Z.to_string()),
            ("MAX_CLUSTER_LIGHTS", MAX_CLUSTER_LIGHTS.to_string()),
            (
                "MAX_LOCAL_SHADOW_LAYERS",
                MAX_LOCAL_SHADOW_LAYERS.to_string(),
            ),
            (
                "LOCAL_SHADOW_MAP_RESOLUTION",
                LOCAL_SHADOW_MAP_RESOLUTION.to_string(),
            ),
        ];
        let module = |defines: &[(&'static str, &'static str)]| {
            let defines = defines
                .iter()
                .copied()
                .chain(numbers.iter().map(|(name, value)| (*name, value.as_str())))
                .collect::<Vec<_>>();
            parse(
                include_str!("../shaders/foliage_mesh.frag"),
                naga::ShaderStage::Fragment,
                &defines,
            )
        };
        let has = |module: &naga::Module, function: &str| {
            module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(function))
        };
        // Pixelated leaves snap to texel centres: a plain sample would leave holes in colour.
        let colour = module(&[("TREE", "1")]);
        let depth = module(&[("TREE", "1"), ("DEPTH_ONLY", "1")]);
        for (module, outputs) in [(&colour, true), (&depth, false)] {
            assert!(has(module, "tree_base_sample") && has(module, "foliage_coverage"));
            assert_eq!(uniform_offset(module, "tree_parameters"), Some(20 * 4));
            // Точка отсчёта вида и фазы ряби: те же места, что в `frame_uniform_bytes`.
            assert_eq!(uniform_offset(module, "view_origin"), Some(200 * 4));
            assert_eq!(uniform_offset(module, "ripple_phases"), Some(204 * 4));
            assert_eq!(module.entry_points[0].function.result.is_some(), outputs);
        }
        // One dither decides between a mesh and its billboard in depth, colour and shadows.
        for defines in [
            &[("TREE", "1")][..],
            &[("TREE", "1"), ("DEPTH_ONLY", "1")],
            &[],
            &[("DEPTH_ONLY", "1")],
            &[("DEPTH_ONLY", "1"), ("SHADOW_MASK", "1")],
        ] {
            assert!(!has(&module(defines), "billboard_transition"));
            let defines = [defines, &[("BILLBOARD_TRANSITION", "1")]].concat();
            assert!(has(&module(&defines), "billboard_transition"));
        }
        // Only a type with billboards pays for their soft crown shadow.
        assert!(!has(&module(&[]), "crown_shadow"));
        assert!(has(
            &module(&[("BILLBOARD_TRANSITION", "1")]),
            "crown_shadow"
        ));
        let plain = module(&[("DEPTH_ONLY", "1")]);
        assert!(!has(&plain, "rve_default_surface"));
    }

    #[test]
    fn embedded_tree_shaders_are_spirv() {
        for shader in [
            TREE_VERTEX_SHADER,
            TREE_OPAQUE_FRAGMENT_SHADER,
            TREE_MASK_FRAGMENT_SHADER,
            TREE_BLEND_FRAGMENT_SHADER,
            TREE_SHADOW_VERTEX_SHADER,
            TREE_LOCAL_SHADOW_VERTEX_SHADER,
        ]
        .into_iter()
        .flat_map(|shader| [shader.select(false), shader.select(true)])
        {
            let words = ash::util::read_spv(&mut std::io::Cursor::new(shader)).unwrap();
            assert_eq!(words[0], 0x0723_0203);
        }
        // Prepass и основной проход берут один vertex-модуль с invariant-позицией.
        assert!(include_str!("../shaders/mesh.vert").contains("invariant gl_Position;"));
    }

    #[test]
    fn squared_leaf_wrap_reflects_as_much_light_as_lambert() {
        let steps = 20_000;
        let sum: f64 = (0..steps)
            .map(|step| {
                let cosine = -1.0 + 2.0 * (f64::from(step) + 0.5) / f64::from(steps);
                let wrapped = ((cosine + 0.5) / 1.5).clamp(0.0, 1.0);
                wrapped * wrapped * 2.0 / f64::from(steps)
            })
            .sum();
        // Lambert: среднее max(cos, 0) по [-1, 1], умноженное на длину отрезка, — 1/2.
        assert!((sum - 0.5).abs() < 1e-4);
        assert!(include_str!("../shaders/mesh.frag").contains("const float LEAF_WRAP = 0.5;"));
    }

    #[test]
    fn tree_vertices_are_validated() {
        let valid = [LEAF; 3];
        assert!(validate_tree_vertices(3, &valid).is_ok());
        for broken in [
            TreeVertex {
                bend: f32::NAN,
                ..LEAF
            },
            TreeVertex {
                flutter: f32::INFINITY,
                ..LEAF
            },
            TreeVertex {
                phase: f32::NAN,
                ..LEAF
            },
            TreeVertex { bend: -0.1, ..LEAF },
        ] {
            assert!(matches!(
                validate_tree_vertices(3, &[LEAF, LEAF, broken]),
                Err(RenderError::InvalidMesh(_))
            ));
        }
        assert!(matches!(
            validate_tree_vertices(4, &valid),
            Err(RenderError::InvalidMesh(_))
        ));
    }

    #[test]
    fn tree_translucency_is_validated() {
        let material = |translucency| Material {
            tree: Some(TreeSurface {
                leaves: true,
                pixelated: false,
                translucency,
            }),
            ..Material::default()
        };
        for valid in [0.0, 0.5, 1.0] {
            assert!(validate_material(&material(valid), &[]).is_ok());
        }
        for invalid in [-0.01, 1.01, f32::NAN] {
            assert!(matches!(
                validate_material(&material(invalid), &[]),
                Err(RenderError::InvalidMaterial(_))
            ));
        }
    }
}
