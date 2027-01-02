//! Эмиттеры частиц префабов и шаг частиц между кадрами.

use super::*;
use engine_scene::world::ParticleCommand;

/// Создаёт текстуры эмиттеров, декалей и проекторов тяжёлого префаба и их описания. Объекты с одним путём текстуры
/// делят её. При ошибке созданные текстуры уничтожаются.
pub(crate) fn create_prefab_render_resources(
    renderer: &mut Renderer,
    assets: &PreparedMaterialAssets,
    particles: &[Option<ParticleSource>],
    decals: &[(usize, crate::scene::DecalSource)],
    projectors: &[(usize, String)],
) -> Result<PrefabRenderResources, RenderError> {
    let mut out = PrefabRenderResources::default();
    let mut cache = crate::scene::GpuTextureCache::default();
    let view = MaterialAssetView::from_prefab(assets, None);
    let built = (|| -> Result<(), RenderError> {
        let descs = particles
            .iter()
            .map(|source| {
                source
                    .as_ref()
                    .map(|source| crate::scene::particle_desc(renderer, view, &mut cache, source))
                    .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.descs = Some(descs);
        for (index, source) in decals {
            out.decals
                .push((*index, source.upload(renderer, view, &mut cache)?));
        }
        for (index, path) in projectors {
            let texture = crate::scene::color_texture(renderer, view, &mut cache, path)?;
            out.projectors.push((*index, texture));
        }
        Ok(())
    })();
    out.textures.extend(cache.ids());
    match built {
        Ok(()) => Ok(out),
        Err(error) => {
            release_prefab_render_resources(renderer, out.textures);
            Err(error)
        }
    }
}

pub(crate) fn release_prefab_render_resources(renderer: &mut Renderer, textures: Vec<TextureId>) {
    for texture in textures {
        if let Err(error) = renderer.destroy_texture(texture) {
            log::error!("текстура префаба не освобождена: {error}");
        }
    }
}

/// Применяет заявку эмиттеров к таблице по хендлам объектов. Create заменяет прежний эмиттер
/// объекта; ошибка создания оставляет объект без эмиттера. Destroy неизвестного хендла ничего
/// не делает, поэтому повтор и поздняя заявка безопасны.
pub(crate) fn apply_emitter_request<E: Copy, R>(
    table: &mut HashMap<ObjectHandle, E>,
    renderer: &mut R,
    request: ParticleRequest,
    mut create: impl FnMut(&mut R, ParticleEmitterDesc) -> Result<E, String>,
    mut destroy: impl FnMut(&mut R, E),
) {
    match request {
        ParticleRequest::Create { object, desc } => {
            if let Some(previous) = table.remove(&object) {
                destroy(renderer, previous);
            }
            match create(renderer, *desc) {
                Ok(id) => {
                    table.insert(object, id);
                }
                Err(error) => log::error!("эмиттер частиц объекта {object:?} не создан: {error}"),
            }
        }
        ParticleRequest::Destroy(objects) => {
            for object in objects {
                if let Some(id) = table.remove(&object) {
                    destroy(renderer, id);
                }
            }
        }
    }
}

/// Заявки создания для объектов поддерева: объект `i` получает описание шаблона `i`; объекты
/// без эмиттера пропускаются.
pub(crate) fn spawn_particle_requests(
    objects: &[ObjectHandle],
    descs: &[Option<ParticleEmitterDesc>],
) -> Vec<ParticleRequest> {
    objects
        .iter()
        .zip(descs)
        .filter_map(|(&object, desc)| {
            Some(ParticleRequest::Create {
                object,
                desc: Box::new(desc.clone()?),
            })
        })
        .collect()
}

/// Части модели объекта для частиц-мешей. Пока ресурсов объекта нет, частей нет: симуляция идёт,
/// но частицы не рисуются.
pub(crate) fn particle_mesh_frame(
    gpu_scene: &GpuSceneTable,
    object: ObjectHandle,
    mesh: &engine_scene::ParticleMeshInstance,
) -> ParticleMeshFrame {
    // `lod_group` рядом с таким эмиттером запрещён, поэтому уровень всегда нулевой.
    let parts = gpu_scene
        .by_object
        .get(&object)
        .and_then(|levels| levels.first());
    ParticleMeshFrame {
        parts: parts
            .into_iter()
            .flatten()
            .map(|&(mesh, material)| ParticleMeshPart {
                mesh,
                material: Some(material),
            })
            .collect(),
        visible: mesh.visible,
        wetness: mesh.wetness,
        ripple_strength: mesh.ripple_strength,
    }
}

/// Действие над эмиттером: `None` — перезапуск, `Some` — выброс числа частиц из точной позиции
/// по матрице.
pub(crate) type ParticleAction = Option<(u32, WorldPoint, [[f32; 4]; 4])>;

/// Переводит команды скриптов в действия над эмиттерами.
/// Команда объекта без эмиттера пропускается, как и заявки, пришедшие после уничтожения объекта.
pub(crate) fn resolve_particle_commands<E: Copy>(
    emitters: &HashMap<ObjectHandle, E>,
    commands: &ParticleCommandQueue,
) -> Vec<(E, ParticleAction)> {
    commands
        .iter()
        .filter_map(|placed| {
            let (object, burst) = match placed.command {
                ParticleCommand::Restart { object } => (object, None),
                ParticleCommand::Burst { object, count } => {
                    (object, Some((count, placed.position, placed.transform)))
                }
            };
            Some((*emitters.get(&object)?, burst))
        })
        .collect()
}

/// Шаг симуляции частиц: сколько игрового времени прошло с последнего отправленного кадра.
/// Первый кадр шага не получает, чтобы время загрузки не превратилось в скачок.
pub(crate) fn particle_step(sim_time: f64, last_submitted: Option<f64>) -> f32 {
    last_submitted.map_or(0.0, |last| (sim_time - last).max(0.0) as f32)
}
