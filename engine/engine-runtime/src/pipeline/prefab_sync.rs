//! Ответы загрузки префабов: привязка GPU-данных к объектам и предзагрузка звуков.

use super::*;

/// Применяет ответы загрузки: регистрирует шаблон, добавляет его GPU-уровни и геометрию. Ответы
/// со старым токеном освобождаются сразу: их ресурсы никто не использует.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drain_prefab_replies(
    pending: &mut VecDeque<ScriptReply>,
    scripts: &mut ScriptHost,
    world: &mut World,
    gpu_scene: &mut GpuSceneTable,
    spawn_physics: &mut SpawnPhysics,
    prefabs: &mut PrefabLoads,
    materials: &mut MaterialSync,
    ui_registry: &mut UiRegistry,
    mut audio: Option<&mut engine_audio::AudioBridge>,
    scenes: &mut SceneSwitch,
) {
    while let Some(reply) = pending.pop_front() {
        let reply = match reply {
            ScriptReply::Material(reply) => {
                materials.accept(*reply);
                continue;
            }
            ScriptReply::Scene(reply) => {
                scenes.accept(*reply);
                continue;
            }
            ScriptReply::Prefab(reply) => reply,
        };
        match reply {
            PrefabReply::Ready(ready) => {
                let PrefabReady {
                    token,
                    gpu,
                    particles,
                    decals,
                    projectors,
                    ribbons,
                    cpu,
                } = *ready;
                if !prefabs.is_current(&token) {
                    prefabs.release(token);
                    continue;
                }
                let PrefabCpu {
                    animation,
                    template,
                    sound_events,
                    sources,
                    geometry,
                    material_models,
                    ui,
                } = cpu;
                let ui_registration = match ui_registry.prepare(&ui) {
                    Ok(registration) => registration,
                    Err(error) => {
                        prefabs.forget(&token.path);
                        scripts.prefab_failed(world, &token.path, &error);
                        prefabs.release(token);
                        continue;
                    }
                };
                if let Err(error) =
                    scripts.register_prefab(world, &token.path, Arc::clone(&template), &sources)
                {
                    prefabs.forget(&token.path);
                    scripts.prefab_failed(world, &token.path, &error.to_string());
                    prefabs.release(token);
                    continue;
                }
                if let Some(audio) = audio.as_deref_mut() {
                    audio.register_prefab_sounds(&template, &sound_events);
                }
                ui_registry.commit(scripts, ui_registration);
                let geometry_paths = geometry.iter().map(|model| model.path.clone()).collect();
                spawn_physics.add_heavy_geometry(geometry);
                gpu_scene
                    .heavy_animations
                    .insert(token.path.clone(), animation);
                gpu_scene.prefabs.insert(token.path.clone(), gpu);
                gpu_scene.decal_templates.insert(token.path.clone(), decals);
                gpu_scene
                    .projector_templates
                    .insert(token.path.clone(), projectors);
                gpu_scene
                    .particle_templates
                    .insert(token.path.clone(), particles);
                gpu_scene.ribbon_templates.insert(
                    token.path.clone(),
                    ribbons.into_iter().map(ribbon_ids).collect(),
                );
                gpu_scene
                    .material_templates
                    .insert(token.path.clone(), material_models);
                gpu_scene
                    .prefab_tokens
                    .insert(token.path.clone(), token.clone());
                prefabs.mark_ready(&token, geometry_paths);
            }
            PrefabReply::Failed { token, error } => {
                if prefabs.is_current(&token) {
                    prefabs.forget(&token.path);
                    scripts.prefab_failed(world, &token.path, &error);
                }
            }
        }
    }
}

/// Записывает уровни шаблона на объекты поддерева: объект `i` получает уровни шаблона `i`.
/// Объекты без меша записи не получают.
pub(crate) fn attach_prefab_levels<T: Clone>(
    by_object: &mut HashMap<ObjectHandle, Vec<Vec<T>>>,
    templates: &[Vec<Vec<T>>],
    spawned: &SpawnedObject,
) {
    for (object, levels) in spawned.objects.iter().zip(templates) {
        if !levels.is_empty() {
            by_object.insert(*object, levels.clone());
        }
    }
}

pub(crate) fn attach_prefab_material_sources(
    gpu_scene: &mut GpuSceneTable,
    spawned: &SpawnedObject,
) {
    if let Some(decals) = gpu_scene.decal_templates.get(&spawned.prefab) {
        for &(index, material) in decals {
            if let Some(&handle) = spawned.objects.get(index) {
                gpu_scene.decals.insert(handle, material);
            }
        }
    }
    if let Some(images) = gpu_scene.projector_templates.get(&spawned.prefab) {
        for &(index, texture) in images {
            if let Some(&handle) = spawned.objects.get(index) {
                gpu_scene.projectors.insert(handle, texture);
            }
        }
    }
    let Some(templates) = gpu_scene.material_templates.get(&spawned.prefab) else {
        return;
    };
    let token = gpu_scene.prefab_tokens.get(&spawned.prefab).cloned();
    for (object, source) in spawned.objects.iter().zip(templates) {
        if let Some(source) = source {
            gpu_scene.material_sources.insert(*object, source.clone());
            if let Some(token) = &token {
                gpu_scene.material_tokens.insert(*object, token.clone());
            }
        }
    }
}

fn ribbon_ids(materials: Option<[Option<MaterialId>; 2]>) -> Option<RibbonMaterials> {
    materials.map(|[spline_mesh, trail]| RibbonMaterials { spline_mesh, trail })
}

/// Записывает материалы лент шаблона на объекты поддерева.
pub(crate) fn attach_prefab_ribbons(gpu_scene: &mut GpuSceneTable, spawned: &SpawnedObject) {
    let Some(templates) = gpu_scene.ribbon_templates.get(&spawned.prefab) else {
        return;
    };
    for (object, materials) in spawned.objects.iter().zip(templates) {
        if let Some(materials) = materials {
            gpu_scene.ribbons.insert(*object, *materials);
        }
    }
}

pub(crate) fn detach_material_sources(gpu_scene: &mut GpuSceneTable, handles: &[ObjectHandle]) {
    for handle in handles {
        gpu_scene.material_sources.remove(handle);
        gpu_scene.material_tokens.remove(handle);
    }
}

pub(crate) fn detach_object_render_data(
    gpu_scene: &mut GpuSceneTable,
    handles: &[ObjectHandle],
) -> Vec<ObjectHandle> {
    let animated = handles
        .iter()
        .copied()
        .filter(|object| {
            gpu_scene
                .material_sources
                .get(object)
                .is_some_and(|source| source.skin.is_some())
                && !gpu_scene.skin_instances.contains_key(object)
        })
        .collect();
    detach_objects(&mut gpu_scene.by_object, handles);
    detach_material_sources(gpu_scene, handles);
    for handle in handles {
        gpu_scene.texture_owners.remove(handle);
        gpu_scene.decals.remove(handle);
        gpu_scene.projectors.remove(handle);
        gpu_scene.ribbons.remove(handle);
    }
    animated
}

pub(crate) fn detach_objects<T>(
    by_object: &mut HashMap<ObjectHandle, Vec<Vec<T>>>,
    handles: &[ObjectHandle],
) {
    for handle in handles {
        by_object.remove(handle);
    }
}

/// Клипы шаблонов быстрых префабов предзагружаются вместе со сценой: spawn-объект должен
/// проигрывать звук без ожидания загрузки.
pub(crate) fn preload_prefab_sounds(
    audio: &engine_audio::AudioHandle,
    templates: &BTreeMap<String, Arc<PrefabTemplate>>,
    sound_events: &engine_scene::SoundEventCatalog,
) {
    let clips = prefab_sound_paths(templates, sound_events);
    if clips.is_empty() {
        return;
    }
    if let Err(error) = audio.preload(clips) {
        log::warn!("предзагрузка звука префабов: {error}");
    }
}

fn prefab_sound_paths(
    templates: &BTreeMap<String, Arc<PrefabTemplate>>,
    sound_events: &engine_scene::SoundEventCatalog,
) -> Vec<String> {
    let mut clips = templates
        .values()
        .flat_map(|template| template.objects())
        .flat_map(|object| {
            let mut paths = Vec::new();
            if let Some(source) = object.audio_source.as_ref()
                && !source.stream
            {
                append_prefab_audio_path(&mut paths, &source.clip, sound_events);
            }
            if let Some(zone) = object.audio_zone.as_ref() {
                for path in zone
                    .loop_clip
                    .iter()
                    .chain(zone.rules.iter().map(|rule| &rule.event))
                {
                    append_prefab_audio_path(&mut paths, path, sound_events);
                }
            }
            paths
        })
        .collect::<Vec<_>>();
    clips.sort();
    clips.dedup();
    clips
}

fn append_prefab_audio_path(
    clips: &mut Vec<String>,
    path: &engine_files::VirtualPath,
    sound_events: &engine_scene::SoundEventCatalog,
) {
    if path
        .as_str()
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("rvesound"))
    {
        if let Some(event) = sound_events
            .get(path.as_str())
            .filter(|event| !event.stream)
        {
            clips.extend(
                event
                    .clip_paths()
                    .into_iter()
                    .map(|clip| clip.as_str().to_owned()),
            );
        }
    } else {
        clips.push(path.as_str().to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::prefab_sound_paths;
    use engine_files::VirtualPath;
    use engine_scene::PrefabTemplate;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn prefab_sound_paths_include_zone_loop_and_event_clips() {
        let text = "[[assets]]\npath = \"/audio/hum.wav\"\n[[assets]]\npath = \"/audio/wind.ogg\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/hum.wav\"\n[[objects]]\nid = \"event_source\"\nparent = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/birds.rvesound\"\n[[objects]]\nid = \"zone\"\nparent = \"speaker\"\n[objects.audio_zone]\nloop = \"/audio/wind.ogg\"\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 2.0, burst = 1, height = 0.0 }]\n";
        let path = VirtualPath::parse("/prefabs/audio.rveprefab").unwrap();
        let template = Arc::new(PrefabTemplate::load(&path, &mut |_| Ok(text.to_owned())).unwrap());
        let templates = BTreeMap::from([("audio".to_owned(), template)]);
        let mut sound_events = engine_scene::SoundEventCatalog::default();
        sound_events
            .parse_and_insert(
                "audio/birds.rvesound",
                "group = \"ambient\"\nroot = { clip = { path = \"/audio/bird.wav\" } }",
            )
            .unwrap();

        assert_eq!(
            prefab_sound_paths(&templates, &sound_events),
            [
                "audio/bird.wav".to_owned(),
                "audio/hum.wav".to_owned(),
                "audio/wind.ogg".to_owned(),
            ]
        );
    }
}
