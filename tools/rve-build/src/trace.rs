//! Трассировка сборки для `rve-build explain`: рёбра ссылок, источники явных архивов и причины
//! назначения. Заполняется только при `prepare_project_traced`; обычная сборка её не получает.

use crate::project::Owner;
use engine_files::VirtualPath;
use engine_scene::audio::AudioSourceComponent;
use engine_scene::audio_zone::AudioZoneComponent;
use engine_scene::{AcousticShapeComponent, SceneDocument, SceneObject};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Вид ссылки от документа или ресурса к другому файлу.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EdgeKind {
    /// Объявлен в `[[assets]]` документа.
    Declared,
    /// Экземпляр префаба из `[[instances]]`.
    Instance,
    /// Зависимость ресурса; текст называет её вид, например «текстура FBX».
    Dependency(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edge {
    pub(crate) to: VirtualPath,
    pub(crate) kind: EdgeKind,
}

/// Документ или запись списка, которые фактически задали явный архив ресурса.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveSource {
    /// `[[assets]]` сцены или префаба с этим путём.
    Document(VirtualPath),
    /// Запись `prefabs.rveprefabs` для тяжёлого префаба с этим путём.
    PrefabList(VirtualPath),
}

/// Ветка `assign_archives`, которая выбрала архив ресурса.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveReason {
    /// Файл включённой сцены всегда лежит в `base`.
    SceneFile,
    /// AppIcon из `bootstrap.rves` всегда лежит в `base`.
    AppIcon,
    /// Таблица строк языка из `[localization]` проекта всегда лежит в `base`.
    StringTable { language: String },
    /// Lua-мигратор `[save] migration` всегда лежит в `base`.
    SaveMigration,
    /// Картинка или видео `[[splash.items]]` всегда лежит в `base`: показ идёт до первой сцены.
    Splash,
    /// Явный архив, заданный владельцем; источник ищется в трассе по владельцу и имени архива.
    Explicit { owner: Owner, archive: String },
    /// Явные архивы тяжёлых префабов расходятся: ресурс уходит в `shared`.
    ConflictingExplicit { assignments: Vec<(Owner, String)> },
    /// Ресурс используется одной сценой: архив `scene-<stem>`.
    SingleScene { scene: VirtualPath },
    /// Ресурс используют несколько сцен: архив `shared`.
    SharedScenes { scenes: Vec<VirtualPath> },
    /// Ресурс не используется сценами, только тяжёлыми префабами без явного архива.
    NoScene,
}

#[derive(Debug, Default)]
pub(crate) struct BuildTrace {
    /// Корни обхода: включённые сцены и записи `prefabs.rveprefabs` с их владельцами.
    pub(crate) roots: Vec<(Owner, VirtualPath)>,
    /// AppIcon из `bootstrap.rves`, если задан.
    pub(crate) icon: Option<VirtualPath>,
    /// Таблицы строк `[localization]`: язык и путь.
    pub(crate) string_tables: Vec<(String, VirtualPath)>,
    /// Lua-мигратор сохранений `[save] migration`, если задан.
    pub(crate) save_migration: Option<VirtualPath>,
    /// Файлы `[[splash.items]]` включённых сплешскринов.
    pub(crate) splash: Vec<VirtualPath>,
    pub(crate) reasons: BTreeMap<VirtualPath, ArchiveReason>,
    /// Рёбра по владельцу контекста раскрытия: одна и та же сцена или префаб может раскрываться
    /// по-разному в разных контекстах, поэтому обход идёт только по рёбрам своего владельца.
    edges: BTreeMap<Owner, BTreeMap<VirtualPath, Vec<Edge>>>,
    /// Источник явного архива по ресурсу, владельцу и имени архива. Первая запись побеждает:
    /// документ сцены записывается раньше своих префабов, как и в слиянии `[[assets]]`.
    /// Запись списка тяжёлого префаба перезаписывает запись документа.
    explicit: BTreeMap<(VirtualPath, Owner, String), ArchiveSource>,
}

impl BuildTrace {
    pub(crate) fn remove_unused(&mut self, owner: &Owner, unused: &BTreeSet<VirtualPath>) {
        if !unused.is_empty()
            && let Some(nodes) = self.edges.get_mut(owner)
        {
            for edges in nodes.values_mut() {
                edges.retain(|edge| !unused.contains(&edge.to));
            }
        }
    }

    pub(crate) fn add_root(&mut self, owner: Owner, path: VirtualPath) {
        self.roots.push((owner, path));
    }

    /// Записывает `[[assets]]` и экземпляры документа `path`, который раскрывает `owner`.
    pub(crate) fn record_document(
        &mut self,
        owner: &Owner,
        path: &VirtualPath,
        document: &SceneDocument,
    ) {
        for object in &document.objects {
            self.record_audio_components(
                owner,
                path,
                &object.id,
                object.audio_source.as_ref(),
                object.audio_zone.as_ref(),
                object.acoustic_shape.as_ref(),
            );
        }
        for asset in &document.assets {
            self.push_edge(owner, path, asset.path.clone(), EdgeKind::Declared);
            if let Some(archive) = &asset.archive {
                self.explicit
                    .entry((asset.path.clone(), owner.clone(), archive.clone()))
                    .or_insert_with(|| ArchiveSource::Document(path.clone()));
            }
        }
        for instance in &document.instances {
            self.push_edge(owner, path, instance.prefab.clone(), EdgeKind::Instance);
            for override_ in &instance.overrides {
                self.record_audio_components(
                    owner,
                    path,
                    &format!("{}.{}", instance.id, override_.target),
                    override_.audio_source.as_ref(),
                    override_.audio_zone.as_ref(),
                    override_.acoustic_shape.as_ref(),
                );
            }
        }
    }

    /// Adds audio edges for an expanded prefab template, including applied overrides.
    pub(crate) fn record_template_objects(
        &mut self,
        owner: &Owner,
        path: &VirtualPath,
        objects: &[SceneObject],
    ) {
        for object in objects {
            let object_id = if object.id.is_empty() {
                "корень"
            } else {
                object.id.as_str()
            };
            self.record_audio_components(
                owner,
                path,
                object_id,
                object.audio_source.as_ref(),
                object.audio_zone.as_ref(),
                object.acoustic_shape.as_ref(),
            );
        }
    }

    fn record_audio_components(
        &mut self,
        owner: &Owner,
        path: &VirtualPath,
        object: &str,
        source: Option<&AudioSourceComponent>,
        zone: Option<&AudioZoneComponent>,
        acoustic_shape: Option<&AcousticShapeComponent>,
    ) {
        if let Some(source) = source {
            let kind = if extension(&source.clip) == Some("rvesound") {
                "звуковое событие"
            } else {
                "клип"
            };
            self.push_edge(
                owner,
                path,
                source.clip.clone(),
                EdgeKind::Dependency(format!("объект {object}: audio_source → {kind}")),
            );
        }
        if let Some(zone) = zone {
            if let Some(loop_clip) = &zone.loop_clip {
                let kind = if extension(loop_clip) == Some("rvesound") {
                    "звуковое событие"
                } else {
                    "клип"
                };
                self.push_edge(
                    owner,
                    path,
                    loop_clip.clone(),
                    EdgeKind::Dependency(format!("объект {object}: audio_zone.loop → {kind}")),
                );
            }
            for rule in &zone.rules {
                self.push_edge(
                    owner,
                    path,
                    rule.event.clone(),
                    EdgeKind::Dependency(format!(
                        "объект {object}: audio_zone.rules[] → звуковое событие"
                    )),
                );
            }
        }
        if let Some(material) = acoustic_shape.and_then(|shape| shape.material.as_ref()) {
            self.push_edge(
                owner,
                path,
                material.clone(),
                EdgeKind::Dependency(format!(
                    "объект {object}: acoustic_shape.material → акустический материал"
                )),
            );
        }
    }

    pub(crate) fn add_dependency(
        &mut self,
        owner: &Owner,
        from: &VirtualPath,
        to: &VirtualPath,
        label: &'static str,
    ) {
        self.push_edge(
            owner,
            from,
            to.clone(),
            EdgeKind::Dependency(label.to_owned()),
        );
    }

    /// Запись списка тяжёлых префабов задаёт явный архив файлу префаба и его зависимостям.
    /// Для сцены записи списка не бывает, поэтому она игнорируется.
    pub(crate) fn record_list_archive(
        &mut self,
        asset: &VirtualPath,
        owner: &Owner,
        archive: &str,
    ) {
        if let Owner::HeavyPrefab(prefab) = owner {
            self.explicit.insert(
                (asset.clone(), owner.clone(), archive.to_owned()),
                ArchiveSource::PrefabList(prefab.clone()),
            );
        }
    }

    pub(crate) fn edges_from(&self, owner: &Owner, node: &VirtualPath) -> &[Edge] {
        self.edges
            .get(owner)
            .and_then(|nodes| nodes.get(node))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn archive_source(
        &self,
        asset: &VirtualPath,
        owner: &Owner,
        archive: &str,
    ) -> Option<&ArchiveSource> {
        self.explicit
            .get(&(asset.clone(), owner.clone(), archive.to_owned()))
    }

    fn push_edge(&mut self, owner: &Owner, from: &VirtualPath, to: VirtualPath, kind: EdgeKind) {
        let edges = self
            .edges
            .entry(owner.clone())
            .or_default()
            .entry(from.clone())
            .or_default();
        let edge = Edge { to, kind };
        if !edges.contains(&edge) {
            edges.push(edge);
        }
    }
}

fn extension(path: &VirtualPath) -> Option<&str> {
    Path::new(path.as_str())
        .extension()
        .and_then(|extension| extension.to_str())
}

#[cfg(test)]
mod tests {
    use super::{BuildTrace, Edge, EdgeKind};
    use crate::project::Owner;
    use engine_files::VirtualPath;
    use engine_scene::SceneDocument;

    #[test]
    fn audio_components_add_explain_edges_to_events_and_clips() {
        let scene = VirtualPath::parse("/main.rvescene").unwrap();
        let owner = Owner::Scene(0);
        let document = SceneDocument::parse(
            "/main.rvescene",
            "[[assets]]\npath = \"/audio/direct.wav\"\n[[assets]]\npath = \"/audio/event.rvesound\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/event.rvesound\"\n[[objects]]\nid = \"forest\"\n[objects.audio_zone]\nloop = \"/audio/direct.wav\"\nrules = [{ event = \"/audio/event.rvesound\", per_minute = 1.0, burst = 1, height = 0.0 }]\n",
        )
        .unwrap();
        let mut trace = BuildTrace::default();
        trace.record_document(&owner, &scene, &document);

        let edges = trace.edges_from(&owner, &scene);
        assert!(edges.contains(&Edge {
            to: VirtualPath::parse("/audio/event.rvesound").unwrap(),
            kind: EdgeKind::Dependency("объект speaker: audio_source → звуковое событие".into()),
        }));
        assert!(edges.contains(&Edge {
            to: VirtualPath::parse("/audio/direct.wav").unwrap(),
            kind: EdgeKind::Dependency("объект forest: audio_zone.loop → клип".into()),
        }));
        assert!(edges.contains(&Edge {
            to: VirtualPath::parse("/audio/event.rvesound").unwrap(),
            kind: EdgeKind::Dependency(
                "объект forest: audio_zone.rules[] → звуковое событие".into(),
            ),
        }));
    }

    #[test]
    fn prefab_audio_overrides_and_flattened_templates_add_object_edges() {
        let prefab = VirtualPath::parse("/prefabs/room.rveprefab").unwrap();
        let owner = Owner::Scene(0);
        let document = SceneDocument::parse(
            "/main.rvescene",
            "[[assets]]\npath = \"/prefabs/room.rveprefab\"\n[[assets]]\npath = \"/audio/override.ogg\"\n[[instances]]\nid = \"room\"\nprefab = \"/prefabs/room.rveprefab\"\n[[instances.overrides]]\ntarget = \"speaker\"\naudio_source = { clip = \"/audio/override.ogg\" }\n",
        )
        .unwrap();
        let mut trace = BuildTrace::default();
        trace.record_document(&owner, &prefab, &document);

        let override_edge = Edge {
            to: VirtualPath::parse("/audio/override.ogg").unwrap(),
            kind: EdgeKind::Dependency("объект room.speaker: audio_source → клип".into()),
        };
        assert!(trace.edges_from(&owner, &prefab).contains(&override_edge));

        let template_doc = SceneDocument::parse_prefab(
            "/prefabs/room.rveprefab",
            "[[assets]]\npath = \"/audio/template.wav\"\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/template.wav\"\n",
        )
        .unwrap();
        trace.record_template_objects(&owner, &prefab, &template_doc.objects);
        assert!(trace.edges_from(&owner, &prefab).contains(&Edge {
            to: VirtualPath::parse("/audio/template.wav").unwrap(),
            kind: EdgeKind::Dependency("объект speaker: audio_source → клип".into(),),
        }));
    }
}
