use super::*;

fn texture(id: usize) -> ProjectorSource {
    ProjectorSource::Texture(TextureId(id))
}

fn projector(source: Option<usize>, shape: ProjectorShape, right: [f32; 3]) -> SpotProjector {
    SpotProjector {
        source: source.map(texture),
        shape,
        right,
    }
}

fn spot(direction: [f32; 3], angles: [f32; 2], projector: SpotProjector) -> LocalLight {
    let [inner, outer] = angles.map(|angle| angle.to_radians().cos());
    LocalLight::Spot {
        position: [0.0; 3],
        direction,
        color_intensity: [1.0, 2.0, 3.0],
        range: 10.0,
        cos_inner_angle: inner,
        cos_outer_angle: outer,
        projector: Some(projector),
    }
}

fn pack(slots: &ProjectorSlots, light: LocalLight) -> GpuLocalLight {
    let selected = [SelectedLocalLight {
        source_index: 0,
        light: validate_local_light(light).unwrap(),
    }];
    let bytes = local_light_bytes_for_selected(&selected, &[], IDENTITY_MATRIX, slots).unwrap();
    // SAFETY: the bytes hold exactly one record; the read does not require alignment.
    unsafe { bytes.as_ptr().cast::<GpuLocalLight>().read_unaligned() }
}

fn slots(wanted: &[(usize, f32)]) -> ProjectorSlots {
    let mut slots = ProjectorSlots::default();
    slots.assign(&sources(wanted));
    slots
}

fn sources(wanted: &[(usize, f32)]) -> Vec<WantedSource> {
    wanted
        .iter()
        .map(|&(id, aspect)| (texture(id), aspect, 0))
        .collect()
}

/// Копия `rve_projector_point` и `rve_projector_mask`: координаты картинки и маска точки.
fn project(light: &GpuLocalLight, ray: [f32; 3]) -> ([f32; 2], f32) {
    let dot = |a: [f32; 3], b: &[f32]| (0..3).map(|axis| a[axis] * b[axis]).sum::<f32>();
    let [fx, fy, fz, _] = light.direction_type;
    let [rx, ry, rz, edge] = light.projector_right;
    let up = [ry * fz - rz * fy, rz * fx - rx * fz, rx * fy - ry * fx];
    let depth = dot(ray, &light.direction_type);
    let inverse_depth = depth.max(1e-6).recip();
    let x = dot(ray, &light.projector_right) * light.cone_params[2] * inverse_depth;
    let y = dot(ray, &up) * light.cone_params[3] * inverse_depth;
    let fade = |side: f32| {
        let amount = ((side.abs() - edge) / (1.0 - edge)).clamp(0.0, 1.0);
        1.0 - amount * amount * (3.0 - 2.0 * amount)
    };
    let mask = if depth <= 0.0 {
        0.0
    } else if light.shadow_params[3] & RECT_FLAG == 0 {
        1.0
    } else if edge >= 1.0 - 1e-5 {
        f32::from(x.abs().max(y.abs()) <= 1.0)
    } else {
        fade(x) * fade(y)
    };
    ([0.5 + 0.5 * x, 0.5 - 0.5 * y], mask)
}

fn assert_close(actual: [f32; 2], expected: [f32; 2]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{actual} instead of {expected}"
        );
    }
}

#[test]
fn packed_projector_uses_the_free_fields_and_keeps_plain_spots() {
    let slots = slots(&[(7, 2.0), (9, 1.0)]);
    let forward = [0.0, 0.0, -1.0];
    let right = [1.0, 0.0, 0.0];
    let angles = [20.0, 30.0];
    let light = pack(
        &slots,
        spot(
            forward,
            angles,
            projector(Some(9), ProjectorShape::Rect, right),
        ),
    );
    assert_eq!(light.shadow_params, [0, 0, 0, RECT_FLAG | 2]);
    assert_eq!(light.projector_right[..3], right);
    let edge = 20.0_f32.to_radians().tan() / 30.0_f32.to_radians().tan();
    assert!((light.projector_right[3] - edge).abs() < 1e-5);
    assert_eq!(light.color_intensity, [1.0, 2.0, 3.0, 0.0]);
    // Круглый белый луч — обычный spot: шейдеры не входят в ветку проектора.
    let white = pack(
        &slots,
        spot(
            forward,
            angles,
            projector(None, ProjectorShape::Cone, right),
        ),
    );
    assert_eq!(white.shadow_params, [0; 4]);
    // Источник без слоя тёмный, а не белый.
    let dark = pack(
        &slots,
        spot(
            forward,
            angles,
            projector(Some(3), ProjectorShape::Cone, right),
        ),
    );
    assert_eq!(dark.color_intensity, [0.0; 4]);
}

#[test]
fn picture_is_upright_for_wall_floor_and_rolled_beams() {
    let slots = slots(&[(4, 1.0)]);
    let tangent = 30.0_f32.to_radians().tan();
    let roll = std::f32::consts::FRAC_1_SQRT_2;
    for (forward, right, up) in [
        ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, 0.0, -1.0], [roll, roll, 0.0], [-roll, roll, 0.0]),
    ] {
        let light = pack(
            &slots,
            spot(
                forward,
                [30.0; 2],
                projector(Some(4), ProjectorShape::Cone, right),
            ),
        );
        let at = |x: f32, y: f32| {
            let ray = std::array::from_fn(|axis| {
                3.0 * (forward[axis] + tangent * (x * right[axis] + y * up[axis]))
            });
            project(&light, ray).0
        };
        assert_close(at(0.0, 0.0), [0.5, 0.5]);
        assert_close(at(1.0, 0.0), [1.0, 0.5]);
        assert_close(at(0.0, 1.0), [0.5, 0.0]);
    }
}

#[test]
fn cone_covers_the_circle_and_rect_is_inscribed_for_every_aspect() {
    let tangent = 30.0_f32.to_radians().tan();
    for aspect in [0.5_f32, 1.0, 2.0] {
        let slots = slots(&[(4, aspect)]);
        let packed = |shape, inner| {
            pack(
                &slots,
                spot(
                    [0.0, 0.0, -1.0],
                    [inner, 30.0],
                    projector(Some(4), shape, [1.0, 0.0, 0.0]),
                ),
            )
        };
        let half = |light: &GpuLocalLight| [2, 3].map(|axis| light.cone_params[axis].recip());
        let cone = half(&packed(ProjectorShape::Cone, 20.0));
        assert!((cone[0] / cone[1] - aspect).abs() < 1e-4);
        assert!((cone[0].min(cone[1]) - tangent).abs() < 1e-5);

        let light = packed(ProjectorShape::Rect, 20.0);
        let [x, y] = half(&light);
        assert!((x / y - aspect).abs() < 1e-4);
        assert!((x.hypot(y) - tangent).abs() < 1e-5);
        let edge = light.projector_right[3];
        assert_eq!(project(&light, [0.0, 0.0, -2.0]).1, 1.0);
        assert!(project(&light, [x * edge * 0.99, y * edge * 0.99, -1.0]).1 > 0.99);
        let soft = project(&light, [x * (edge + 1.0) * 0.5, 0.0, -1.0]).1;
        assert!((soft - 0.5).abs() < 1e-3);
        assert_eq!(project(&light, [x * 1.001, 0.0, -1.0]).1, 0.0);
        // Точки позади источника.
        assert_eq!(project(&light, [0.0, 0.0, 1.0]).1, 0.0);

        let hard = packed(ProjectorShape::Rect, 30.0);
        assert_eq!(project(&hard, [x * 0.999, y * 0.999, -1.0]).1, 1.0);
        assert_eq!(project(&hard, [x * 1.001, 0.0, -1.0]).1, 0.0);
    }
}

#[test]
fn extreme_angles_stay_finite() {
    for angles in [[0.0, 0.0], [90.0, 90.0], [10.0, 90.0]] {
        for shape in [ProjectorShape::Cone, ProjectorShape::Rect] {
            let light = pack(
                &ProjectorSlots::default(),
                spot(
                    [0.0, 0.0, -1.0],
                    angles,
                    projector(None, shape, [1.0, 0.0, 0.0]),
                ),
            );
            for value in light.cone_params.into_iter().chain(light.projector_right) {
                assert!(value.is_finite());
            }
            // Предел угла: тангенс половины SPOT_SHADOW_MAX_FOV около 200.
            assert!(light.cone_params[2] >= 1.0 / 201.0);
        }
    }
}

#[test]
fn widest_beam_ends_inside_the_picture_and_plain_spots_keep_their_angle() {
    let smoothstep = |from: f32, to: f32, value: f32| {
        let amount = ((value - from) / (to - from)).clamp(0.0, 1.0);
        amount * amount * (3.0 - 2.0 * amount)
    };
    let limit = MAX_FOV as f32 * 0.5;
    for inner in [30.0, 90.0] {
        let wide = spot(
            [0.0, 0.0, -1.0],
            [inner, 90.0],
            projector(Some(4), ProjectorShape::Cone, [1.0, 0.0, 0.0]),
        );
        let light = pack(&slots(&[(4, 2.0)]), wide);
        let [inner_cosine, outer_cosine, ..] = light.cone_params;
        // Копии затухания из mesh.frag и fog.frag.
        let attenuation = |cosine: f32| {
            let mesh = if inner_cosine <= outer_cosine + 1e-6 {
                f32::from(cosine >= outer_cosine)
            } else {
                smoothstep(outer_cosine, inner_cosine, cosine)
            };
            let fog = smoothstep(outer_cosine, inner_cosine.max(outer_cosine + 1e-5), cosine);
            [mesh, fog]
        };
        for step in 0..=1000 {
            // Последние полградуса до 90° вдоль короткой стороны картинки.
            let angle = (89.5 + step as f32 * 0.0005).to_radians();
            let lit = attenuation(angle.cos());
            if angle > limit + 1e-5 {
                assert_eq!(lit, [0.0; 2], "{angle}");
            } else if angle < limit - 1e-4 {
                assert!(lit.iter().all(|lit| *lit > 0.0), "{angle}");
                let [_, v] = project(&light, [0.0, angle.sin(), -angle.cos()]).0;
                assert!((0.0..=1.0).contains(&v), "{angle}: {v}");
            }
        }
        let LocalLight::Spot {
            cos_outer_angle, ..
        } = validate_local_light(wide).unwrap()
        else {
            unreachable!()
        };
        // По тому же косинусу источник отбирается пирамидой вида.
        assert_eq!(cos_outer_angle, outer_cosine);
    }
    let mut plain = spot(
        [0.0, 0.0, -1.0],
        [90.0; 2],
        projector(None, ProjectorShape::Cone, [1.0, 0.0, 0.0]),
    );
    if let LocalLight::Spot { projector, .. } = &mut plain {
        *projector = None;
    }
    let packed = pack(&ProjectorSlots::default(), plain);
    assert_eq!(packed.cone_params, [0.0; 4]);
}

#[test]
fn right_must_be_a_unit_vector_across_the_beam() {
    for (right, valid) in [
        ([1.0, 0.0, 0.0], true),
        ([2.0, 0.0, 0.0], false),
        ([0.0, 0.0, 1.0], false),
        ([0.0; 3], false),
        ([f32::NAN, 0.0, 0.0], false),
    ] {
        let light = spot(
            [0.0, 0.0, -5.0],
            [20.0, 30.0],
            projector(None, ProjectorShape::Rect, right),
        );
        assert_eq!(validate_local_light(light).is_ok(), valid, "{right:?}");
    }
}

#[test]
fn layers_stay_pinned_and_the_least_recently_used_is_evicted() {
    let all: Vec<_> = (0..LAYERS).map(|id| (id, 1.0)).collect();
    let mut slots = slots(&all);
    // Один из видов больше не нуждается в источниках 2 и 5; 5 нужен дольше.
    slots.assign(&sources(
        &all.iter()
            .copied()
            .filter(|(id, _)| *id != 2)
            .collect::<Vec<_>>(),
    ));
    let without: Vec<_> = all
        .iter()
        .copied()
        .filter(|(id, _)| *id != 2 && *id != 5)
        .collect();
    slots.assign(&sources(&without));
    let mut next = without.clone();
    next.push((20, 3.0));
    slots.assign(&sources(&next));
    assert_eq!(slots.get(texture(20)), Some((2, 3.0)));
    assert_eq!(slots.get(texture(2)), None);
    assert_eq!(slots.get(texture(5)), Some((5, 1.0)));
    for (id, _) in without {
        assert_eq!(slots.get(texture(id)), Some((id as u32, 1.0)));
    }
}

#[test]
fn ninth_source_gets_no_layer_and_one_warning() {
    let mut wanted = vec![(99, 1.0)];
    wanted.extend((0..LAYERS).map(|id| (id, 1.0)));
    let mut slots = slots(&wanted[1..]);
    // Новый источник стоит в списке первым, но занятые слои остаются у прежних.
    for _ in 0..3 {
        slots.assign(&sources(&wanted));
        assert_eq!(slots.get(texture(99)), None);
        assert_eq!(slots.warned, [texture(99)]);
    }
    slots.release(texture(3));
    slots.assign(&sources(&[(99, 1.0)]));
    assert_eq!(slots.get(texture(99)), Some((3, 1.0)));
}

#[test]
fn source_without_a_layer_leaves_light_and_shadow_budgets_to_others() {
    let all: Vec<_> = (0..LAYERS).map(|id| (id, 1.0)).collect();
    let slots = slots(&all);
    // Ближайший к камере проектор остался без слоя, за ним очередь на все слои теней.
    let lights: Vec<_> = (0..=MAX_LOCAL_SHADOW_LAYERS)
        .map(|index| {
            let source = if index == 0 { 99 } else { index % LAYERS };
            let mut light = spot(
                [0.0, 0.0, -1.0],
                [20.0, 30.0],
                projector(Some(source), ProjectorShape::Cone, [1.0, 0.0, 0.0]),
            );
            if let LocalLight::Spot { position, .. } = &mut light {
                position[2] = -1.0 - 0.1 * index as f32;
            }
            light
        })
        .collect();
    let shadows: Vec<_> = (0..lights.len())
        .map(|light_index| LocalLightShadow {
            light_index,
            matrices: LocalLightShadowMatrices::Spot {
                matrix: [[light_index as f32; 4]; 4],
            },
        })
        .collect();
    let (near, far) = (0.1, 20.0);
    let mut projection = IDENTITY_MATRIX;
    projection[2] = [0.0, 0.0, far / (near - far), -1.0];
    projection[3] = [0.0, 0.0, near * far / (near - far), 0.0];
    let frame = Frame {
        origin: ViewOrigin::Absolute,
        light_positions: &[],
        probe_draws: None,
        wind: Default::default(),
        scene_time: 0.0,
        clear_color: [0.0; 4],
        camera: FrameCamera {
            view: IDENTITY_MATRIX,
            projection,
            position: [0.0; 3],
        },
        environment: None,
        shadow_cascades: &[],
        light: DirectionalLight::default(),
        lights: &lights,
        local_light_shadows: &shadows,
        draws: &[],
        joint_palettes: &[],
        overlay: &[],
        ui: &[],
        debug_view: DebugView::Lit,
        view: ViewSettings::default(),
        reset_history: false,
        particles: &[],
        particle_step: 0.0,
        ribbons: Default::default(),
        terrains: &[],
        fog_volumes: &[],
        decals: &[],
        reflection_probes: &[],
    };
    let extent = vk::Extent2D {
        width: 1,
        height: 1,
    };
    let prepared = prepare_frame_with_temporal(&frame, extent, None, None, &slots).unwrap();
    assert_eq!(
        prepared.light_bytes.len(),
        MAX_LOCAL_SHADOW_LAYERS * LOCAL_LIGHT_GPU_SIZE
    );
    // Тень достаётся и последнему источнику, матрицы соответствуют исходным индексам.
    let owners: Vec<_> = prepared
        .local_shadow_matrices
        .iter()
        .map(|matrix| matrix[0][0] as usize)
        .collect();
    assert_eq!(owners, (1..=MAX_LOCAL_SHADOW_LAYERS).collect::<Vec<_>>());
}

#[test]
fn failed_submission_and_reassignment_fill_the_layer_again() {
    let mut slots = slots(&[(4, 1.0)]);
    let layers = slots.unfilled();
    assert_eq!(layers, [(0, texture(4))]);
    // Отправка не удалась: `finish_fill` не вызван, следующий кадр заливает слой снова.
    slots.assign(&sources(&[(4, 1.0)]));
    assert_eq!(slots.unfilled(), layers);
    slots.finish_fill(&layers);
    assert!(slots.unfilled().is_empty());
    slots.assign(&sources(&[(4, 1.0)]));
    assert!(slots.unfilled().is_empty());
    // Уничтоженная текстура освобождает слой, новая заливает его заново.
    slots.release(texture(4));
    slots.assign(&sources(&[(5, 1.0)]));
    assert_eq!(slots.unfilled(), [(0, texture(5))]);
}

fn video_light(key: u64) -> LocalLight {
    let mut projector = projector(None, ProjectorShape::Rect, [1.0, 0.0, 0.0]);
    projector.source = Some(ProjectorSource::Video(key));
    spot([0.0, 0.0, -1.0], [20.0, 30.0], projector)
}

fn assign_videos(slots: &mut ProjectorSlots, videos: &HashMap<u64, ProjectorVideo>, keys: &[u64]) {
    let wanted: Vec<_> = keys
        .iter()
        .filter_map(|key| wanted_video(videos, *key))
        .collect();
    slots.assign(&wanted);
}

fn show(videos: &mut HashMap<u64, ProjectorVideo>, key: u64, width: u32, height: u32) {
    let rgba = vec![255; (width * height * 4) as usize];
    assert!(
        store_video(videos, key, [width, height], rgba)
            .unwrap()
            .is_none()
    );
}

#[test]
fn video_without_a_frame_is_dark_and_takes_no_layer() {
    let mut slots = ProjectorSlots::default();
    let mut videos = HashMap::new();
    assign_videos(&mut slots, &videos, &[7]);
    assert!(slots.is_dark(video_light(7)));
    assert!(slots.slots.iter().all(Option::is_none));
    assert!(slots.warned.is_empty());

    show(&mut videos, 7, 16, 9);
    assign_videos(&mut slots, &videos, &[7]);
    assert!(!slots.is_dark(video_light(7)));
    slots.release(ProjectorSource::Video(7));
    assert!(slots.is_dark(video_light(7)));
}

#[test]
fn video_frame_is_uploaded_once_and_again_after_a_failed_submission() {
    let mut slots = ProjectorSlots::default();
    let mut videos = HashMap::new();
    let layer = vec![(0, ProjectorSource::Video(7))];
    show(&mut videos, 7, 16, 8);
    assign_videos(&mut slots, &videos, &[7]);
    assert_eq!(slots.unfilled(), layer);
    // Зонды до первой заливки не читают чужую картинку слоя.
    assert!(slots.filled().is_dark(video_light(7)));
    // Отправка не удалась.
    assign_videos(&mut slots, &videos, &[7]);
    assert_eq!(slots.unfilled(), layer);
    slots.finish_fill(&layer);
    assign_videos(&mut slots, &videos, &[7]);
    assert!(slots.unfilled().is_empty(), "кадр прежний");

    // Новый кадр другого размера сразу меняет пропорции, прежний остаётся годным для зондов.
    show(&mut videos, 7, 8, 16);
    assign_videos(&mut slots, &videos, &[7]);
    assert_eq!(slots.get(ProjectorSource::Video(7)), Some((0, 0.5)));
    assert_eq!(slots.unfilled(), layer);
    assert!(!slots.filled().is_dark(video_light(7)));
    slots.finish_fill(&layer);

    // Вытесненный слой заливается последним кадром и без новых кадров видео.
    slots.release(ProjectorSource::Video(7));
    assign_videos(&mut slots, &videos, &[7]);
    assert_eq!(slots.unfilled(), layer);
}

#[test]
fn invalid_video_frames_are_rejected() {
    let mut videos = HashMap::new();
    for (size, bytes) in [
        ([0, 4], 0),
        ([4, 0], 0),
        ([1025, 1], 1025 * 4),
        ([2, 2], 15),
        ([2, 2], 17),
    ] {
        assert!(store_video(&mut videos, 7, size, vec![0; bytes]).is_err());
    }
    assert!(videos.is_empty());
}

#[test]
fn source_level_keeps_both_sides_at_least_as_large_as_the_layer() {
    for (width, height, level) in [
        (1, 1, 0),
        (512, 256, 0),
        (1920, 1080, 0),
        (2048, 2048, 1),
        (4096, 2048, 1),
        (8192, 4096, 2),
        (4095, 4095, 1),
    ] {
        assert_eq!(source_mip(vk::Extent2D { width, height }), level);
    }
}

#[test]
fn mesh_and_fog_share_the_same_beam() {
    let block = |shader: &str| {
        let shader = shader.replace('\r', "");
        let start = shader.find("// RVE_PROJECTOR_BEGIN").unwrap();
        let end = shader.find("// RVE_PROJECTOR_END").unwrap();
        shader[start..end].to_owned()
    };
    let mesh = block(include_str!("../../shaders/mesh.frag"));
    assert_eq!(mesh, block(include_str!("../../shaders/fog.frag")));
    assert!(mesh.contains(&format!("RVE_PROJECTOR_RECT = {RECT_FLAG}u")));
}
