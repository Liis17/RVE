use super::*;
use std::collections::HashMap;

pub(crate) fn handle(index: u64) -> ObjectHandle {
    ObjectHandle::from_abi(index).unwrap()
}

pub(crate) fn translation(position: [f32; 3]) -> [f32; 16] {
    let mut matrix = [0.0; 16];
    matrix[0] = 1.0;
    matrix[5] = 1.0;
    matrix[10] = 1.0;
    matrix[15] = 1.0;
    matrix[12..15].copy_from_slice(&position);
    matrix
}

pub(crate) fn placed(position: [f32; 3]) -> AcousticPlacement {
    AcousticPlacement::from_matrix(translation(position)).unwrap()
}

fn at(position: [f32; 3]) -> WorldPosition {
    WorldPosition::from_meters(position.map(f64::from)).unwrap()
}

pub(crate) fn shape(
    object: u64,
    instance: Option<u64>,
    group: &str,
    role: Option<AcousticShapeRole>,
    position: [f32; 3],
) -> AcousticShapeInstance {
    AcousticShapeInstance {
        object: handle(object),
        instance: instance.map(|index| format!("instance-{index}")),
        shape: AcousticShapeComponent {
            group: group.to_owned(),
            role,
            ..AcousticShapeComponent::default()
        },
        placement: placed(position),
    }
}

fn generic(_: &str) -> AcousticMaterialAsset {
    AcousticMaterialAsset::default()
}

fn group(instance: Option<u64>, name: &str) -> AcousticGroupKey {
    AcousticGroupKey {
        instance: instance.map(|index| format!("instance-{index}")),
        name: name.to_owned(),
    }
}

fn keys(plan: &MeshPlan) -> (HashSet<MeshKey>, HashSet<MeshKey>) {
    (
        plan.remove.iter().cloned().collect(),
        plan.create.iter().map(|(key, _)| key.clone()).collect(),
    )
}

fn signed_volume(vertices: &[[f32; 3]], triangles: &[[i32; 3]]) -> f32 {
    triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|index| vertices[index as usize]);
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

fn assert_closed(triangles: &[[i32; 3]]) {
    let mut edges: HashMap<(i32, i32), i32> = HashMap::new();
    for triangle in triangles {
        for (a, b) in [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ] {
            *edges.entry((a, b)).or_default() += 1;
        }
    }
    for (&(a, b), &count) in &edges {
        assert_eq!(count, 1, "edge {a}->{b} used {count} times");
        assert_eq!(edges.get(&(b, a)), Some(&1), "edge {a}->{b} has no twin");
    }
}

#[test]
fn shapes_triangulate_into_closed_outward_meshes_in_world_space() {
    let transform = translation([10.0, 0.0, 0.0]);
    let cases = [
        (
            AcousticShapeComponent {
                half_extents: [1.0, 2.0, 3.0],
                ..AcousticShapeComponent::default()
            },
            48.0,
            0.001,
        ),
        (
            AcousticShapeComponent {
                shape: AcousticShapeKind::Sphere,
                radius: 2.0,
                ..AcousticShapeComponent::default()
            },
            4.0 / 3.0 * std::f32::consts::PI * 8.0,
            0.15,
        ),
        (
            AcousticShapeComponent {
                shape: AcousticShapeKind::Capsule,
                radius: 1.0,
                height: 2.0,
                ..AcousticShapeComponent::default()
            },
            4.0 / 3.0 * std::f32::consts::PI + std::f32::consts::PI * 2.0,
            0.15,
        ),
    ];
    for (component, volume, tolerance) in cases {
        let (vertices, triangles) = triangulate(&component, &transform);
        assert_closed(&triangles);
        let actual = signed_volume(&vertices, &triangles);
        assert!(
            (actual - volume).abs() <= volume * tolerance,
            "{:?}: volume {actual}, expected {volume}",
            component.shape
        );
        let centre_x = vertices.iter().map(|vertex| vertex[0]).sum::<f32>() / vertices.len() as f32;
        assert!((centre_x - 10.0).abs() < 1e-3);
    }
}

#[test]
fn listener_enters_and_leaves_an_auto_group_with_hysteresis() {
    let mut model = AcousticModel::new(2.0);
    model.set_shapes(
        vec![
            shape(1, None, "house", Some(AcousticShapeRole::Detail), [0.0; 3]),
            shape(2, None, "house", Some(AcousticShapeRole::Proxy), [0.0; 3]),
        ],
        generic,
    );
    let detail = MeshKey::Group(group(None, "house"), Role::Detail);
    let proxy = MeshKey::Group(group(None, "house"), Role::Proxy);

    model.set_listener(at([10.0, 0.0, 0.0]));
    let (removed, created) = keys(&model.plan());
    assert!(removed.is_empty());
    assert_eq!(created, HashSet::from([proxy.clone()]));

    // Box half extent 0.5 + margin 2: entering at x = 2.5.
    model.set_listener(at([2.4, 0.0, 0.0]));
    let (removed, created) = keys(&model.plan());
    assert_eq!(removed, HashSet::from([proxy.clone()]));
    assert_eq!(created, HashSet::from([detail.clone()]));

    // Still detail just past the entry distance: leaving needs another 0.5 m.
    model.set_listener(at([2.9, 0.0, 0.0]));
    assert!(model.plan().is_empty());
    model.set_listener(at([3.1, 0.0, 0.0]));
    let (removed, created) = keys(&model.plan());
    assert_eq!(removed, HashSet::from([detail]));
    assert_eq!(created, HashSet::from([proxy]));
    // Re-entering needs the original margin again.
    model.set_listener(at([2.7, 0.0, 0.0]));
    assert!(model.plan().is_empty());
}

#[test]
fn two_prefab_instances_with_the_same_group_name_switch_independently() {
    let mut model = AcousticModel::new(2.0);
    model.set_shapes(
        vec![
            shape(
                1,
                Some(1),
                "house",
                Some(AcousticShapeRole::Detail),
                [0.0; 3],
            ),
            shape(
                2,
                Some(1),
                "house",
                Some(AcousticShapeRole::Proxy),
                [0.0; 3],
            ),
            shape(
                3,
                Some(3),
                "house",
                Some(AcousticShapeRole::Detail),
                [50.0, 0.0, 0.0],
            ),
            shape(
                4,
                Some(3),
                "house",
                Some(AcousticShapeRole::Proxy),
                [50.0, 0.0, 0.0],
            ),
        ],
        generic,
    );
    model.set_listener(at([0.0; 3]));
    let (_, created) = keys(&model.plan());
    assert_eq!(
        created,
        HashSet::from([
            MeshKey::Group(group(Some(1), "house"), Role::Detail),
            MeshKey::Group(group(Some(3), "house"), Role::Proxy),
        ])
    );
}

#[test]
fn group_modes_select_detail_proxy_or_nothing_and_ungrouped_shapes_stay_active() {
    let mut model = AcousticModel::new(2.0);
    model.set_shapes(
        vec![
            shape(1, None, "house", Some(AcousticShapeRole::Detail), [0.0; 3]),
            shape(2, None, "house", Some(AcousticShapeRole::Proxy), [0.0; 3]),
            shape(3, None, "", None, [100.0, 0.0, 0.0]),
        ],
        generic,
    );
    model.set_listener(at([100.0, 0.0, 0.0]));
    let (_, created) = keys(&model.plan());
    let ungrouped = MeshKey::Object(handle(3));
    let detail = MeshKey::Group(group(None, "house"), Role::Detail);
    let proxy = MeshKey::Group(group(None, "house"), Role::Proxy);
    assert_eq!(created, HashSet::from([ungrouped.clone(), proxy.clone()]));

    model.set_group_mode(group(None, "house"), AcousticGroupMode::Detail);
    let (removed, created) = keys(&model.plan());
    assert_eq!(removed, HashSet::from([proxy]));
    assert_eq!(created, HashSet::from([detail.clone()]));

    model.set_group_mode(group(None, "house"), AcousticGroupMode::Off);
    let (removed, created) = keys(&model.plan());
    assert_eq!(removed, HashSet::from([detail]));
    assert!(created.is_empty());
}

#[test]
fn moving_a_shape_rebuilds_only_its_own_group_mesh() {
    let mut model = AcousticModel::new(2.0);
    let mut shapes = vec![
        shape(1, Some(1), "a", Some(AcousticShapeRole::Proxy), [0.0; 3]),
        shape(
            2,
            Some(2),
            "a",
            Some(AcousticShapeRole::Proxy),
            [40.0, 0.0, 0.0],
        ),
        shape(3, None, "", None, [80.0, 0.0, 0.0]),
    ];
    model.set_listener(at([20.0, 0.0, 0.0]));
    model.set_shapes(shapes.clone(), generic);
    let _ = model.plan();

    shapes[0].placement = placed([1.0, 0.0, 0.0]);
    model.set_shapes(shapes.clone(), generic);
    let plan = model.plan();
    let moved = MeshKey::Group(group(Some(1), "a"), Role::Proxy);
    let (removed, created) = keys(&plan);
    assert_eq!(removed, HashSet::from([moved.clone()]));
    assert_eq!(created, HashSet::from([moved]));
    let mesh = &plan.create[0].1;
    assert!(mesh.vertices.iter().all(|vertex| vertex[0] >= 0.5 - 1e-5));

    // An unchanged snapshot produces no work; a removed shape drops its mesh.
    model.set_shapes(shapes.clone(), generic);
    assert!(model.plan().is_empty());
    shapes.pop();
    model.set_shapes(shapes, generic);
    let (removed, created) = keys(&model.plan());
    assert_eq!(removed, HashSet::from([MeshKey::Object(handle(3))]));
    assert!(created.is_empty());
}

#[test]
fn group_meshes_carry_each_shape_material() {
    let mut model = AcousticModel::new(2.0);
    let mut glass = shape(1, None, "", None, [0.0; 3]);
    glass.shape.material =
        Some(engine_files::VirtualPath::parse("materials/glass.rveacoustic").unwrap());
    model.set_shapes(vec![glass], |path| {
        assert_eq!(path, "materials/glass.rveacoustic");
        engine_scene::AcousticMaterialPreset::Glass.properties()
    });
    let plan = model.plan();
    let mesh = &plan.create[0].1;
    assert_eq!(
        mesh.materials,
        [engine_scene::AcousticMaterialPreset::Glass.properties()]
    );
    assert_eq!(mesh.material_indices.len(), mesh.triangles.len());
}

#[test]
fn clearing_group_modes_returns_a_switched_off_group_to_auto() {
    let mut model = AcousticModel::new(2.0);
    model.set_group_mode(group(Some(7), "house"), AcousticGroupMode::Off);
    let house = vec![shape(
        1,
        Some(7),
        "house",
        Some(AcousticShapeRole::Proxy),
        [50.0, 0.0, 0.0],
    )];
    model.set_shapes(house.clone(), generic);
    assert!(model.plan().create.is_empty());

    // A new world reuses handle 7 for another prefab instance with a "house" group.
    model.clear_group_modes();
    model.set_shapes(Vec::new(), generic);
    model.set_shapes(house, generic);
    let (_, created) = keys(&model.plan());
    assert_eq!(
        created,
        HashSet::from([MeshKey::Group(group(Some(7), "house"), Role::Proxy)])
    );
}

#[test]
fn unknown_group_modes_are_bounded_and_evict_the_oldest_mode() {
    let mode_limit = MAX_ACOUSTIC_GROUP_MODES;
    let mut model = AcousticModel::new(2.0);
    for index in 0..mode_limit {
        model.set_group_mode(
            group(None, &format!("group-{index}")),
            AcousticGroupMode::Off,
        );
    }
    let oldest = group(None, "group-0");
    let newest = group(None, "overflow");
    model.set_group_mode(newest.clone(), AcousticGroupMode::Off);

    assert_eq!(model.groups.len(), mode_limit);
    assert!(!model.groups.contains_key(&oldest));
    assert!(model.groups.contains_key(&newest));
}

#[test]
fn evicting_a_mode_for_a_shaped_group_returns_it_to_auto() {
    let mut model = AcousticModel::new(2.0);
    let known = group(None, "known");
    model.set_shapes(
        vec![shape(
            1,
            None,
            "known",
            Some(AcousticShapeRole::Proxy),
            [0.0; 3],
        )],
        generic,
    );
    model.plan();
    model.set_group_mode(known.clone(), AcousticGroupMode::Off);
    for index in 0..MAX_ACOUSTIC_GROUP_MODES - 1 {
        model.set_group_mode(
            group(None, &format!("group-{index}")),
            AcousticGroupMode::Detail,
        );
    }
    model.set_group_mode(group(None, "overflow"), AcousticGroupMode::Off);

    assert_eq!(model.groups[&known].mode, AcousticGroupMode::Auto);
}
