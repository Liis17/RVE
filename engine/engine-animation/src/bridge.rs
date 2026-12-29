//! Мост между `World` и аниматорами объектов: создание состояния, запросы скриптов,
//! события маркеров и окончания, а также палитры skinning для каждого кадра.
//!
//! Мост не владеет GPU-ресурсами и не читает файлы сам: модели и клипы приходят через
//! замыкания, поэтому тот же код работает в runtime и в редакторе.

use crate::animator::{
    Animator, AnimatorError, Motion, MotionEvent, MotionSource, PlayOptions, SampleBuffers,
    TreePoint,
};
use crate::clip::Clip;
use crate::ik::Correction;
use crate::matching::{MatchClip, MatchDatabase, MatchSettings};
use crate::pose::Pose;
use crate::remap::PaletteRemap;
use crate::skeleton::Skeleton;
use engine_assets::{Model, ModelAnimation, ModelMarker, ModelSkeleton};
use engine_files::VirtualPath;
use engine_scene::{
    AnimationMatch, AnimationRequest, AnimatorComponent, MotionMatching, ObjectHandle, World,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

/// Сколько предупреждений моста хранится до того, как их заберёт владелец.
const WARNING_LIMIT: usize = 32;
/// A stream of invalid names from one script cannot evict another animator's errors.
const REQUEST_WARNING_LIMIT: usize = 8;

/// Событие объекта, которое порождает [`AnimationBridge::advance`].
#[derive(Clone, Debug, PartialEq)]
pub enum AnimationEvent {
    /// Нецикличное движение дошло до конца; `motion` — имя движения.
    Finished {
        object: ObjectHandle,
        motion: String,
    },
    /// Движение пересекло именованный маркер клипа.
    Marker {
        object: ObjectHandle,
        motion: String,
        clip: String,
        marker: String,
    },
}

/// Состояние аниматора одного объекта.
struct ObjectAnimation {
    id: String,
    animator: Animator,
    request_errors: Vec<AnimatorError>,
    skeleton: Skeleton,
    scratch: Pose,
    corrections: std::collections::BTreeMap<usize, Correction>,
    palette: Vec<[[f32; 4]; 4]>,
}

/// A follower has no animator. Only a mesh requested by a view needs a translated palette.
struct InheritedPose {
    source: ObjectHandle,
    // Play's spawn loader only knows prefab assets. Keep the rig, never the model geometry.
    skeleton: ModelSkeleton,
    remap: Option<PaletteRemap>,
    palette: OnceLock<Vec<[[f32; 4]; 4]>>,
    // Reuse the previous allocation on the first palette request of the next visible frame.
    buffer: Mutex<Vec<[[f32; 4]; 4]>>,
}

/// Имя объекта для предупреждения; неизвестный объект выводится по индексу.
fn state_id(objects: &HashMap<ObjectHandle, ObjectAnimation>, object: ObjectHandle) -> String {
    objects.get(&object).map_or_else(
        || format!("объект #{}", object.index()),
        |state| state.id.clone(),
    )
}

fn add_marker(markers: &mut Vec<ModelMarker>, marker: ModelMarker) -> bool {
    if markers
        .iter()
        .any(|existing| existing.name == marker.name && existing.time == marker.time)
    {
        return false;
    }
    markers.push(marker);
    true
}

/// Аниматоры объектов сцены и их палитры skinning.
#[derive(Default)]
pub struct AnimationBridge {
    /// Порядок объектов как в сцене: события выходят в детерминированном порядке.
    order: Vec<ObjectHandle>,
    objects: HashMap<ObjectHandle, ObjectAnimation>,
    inherited: HashMap<ObjectHandle, InheritedPose>,
    warnings: Vec<String>,
    /// Keep the handle until despawn and the ID only until the first request warning is queued.
    unbuilt: HashMap<ObjectHandle, Option<String>>,
    /// Recent warnings across frames. Spawned object IDs can be unique for the entire session.
    reported: VecDeque<String>,
    /// Рабочие позы для сэмплинга. Один набор на все объекты: они обрабатываются по очереди.
    buffers: SampleBuffers,
}

impl AnimationBridge {
    /// Создаёт аниматоры для всех объектов с `animator`.
    ///
    /// `load_model` возвращает модель по пути `mesh_renderer.model`; `load_clips` — клипы
    /// из `animator.clips`. Ошибка объекта становится предупреждением, и объект рисуется
    /// статически. Модели и файлы клипов кэшируются на время вызова.
    pub fn build(
        world: &World,
        load_model: impl FnMut(&VirtualPath) -> Result<Arc<Model>, String>,
        load_clips: impl FnMut(&VirtualPath) -> Result<Arc<Vec<ModelAnimation>>, String>,
    ) -> Self {
        let mut bridge = Self::default();
        bridge.add_objects(world, |_| true, load_model, load_clips);
        bridge
    }

    /// Заменяет аниматоры после замены сцены: аниматоры `removed` снимаются, аниматоры
    /// `added` собираются заново. Состояние остальных объектов (клипы, время, палитры)
    /// не меняется.
    pub fn replace_objects(
        &mut self,
        world: &World,
        removed: &[ObjectHandle],
        added: &[ObjectHandle],
        load_model: impl FnMut(&VirtualPath) -> Result<Arc<Model>, String>,
        load_clips: impl FnMut(&VirtualPath) -> Result<Arc<Vec<ModelAnimation>>, String>,
    ) {
        let doomed: HashSet<ObjectHandle> = removed.iter().copied().collect();
        self.order.retain(|object| !doomed.contains(object));
        self.objects.retain(|object, _| !doomed.contains(object));
        self.inherited.retain(|object, _| !doomed.contains(object));
        self.unbuilt.retain(|object, _| !doomed.contains(object));
        let mut incoming: HashSet<ObjectHandle> = added.iter().copied().collect();
        for (&child, pose) in &self.inherited {
            if doomed.contains(&pose.source) {
                incoming.insert(child);
            }
        }
        self.add_objects(
            world,
            |object| incoming.contains(&object),
            load_model,
            load_clips,
        );
    }

    /// Подхватывает spawn до обработки команд того же тика, включая команды из on_start.
    /// Удалённые объекты больше не выдают события. Время, позы и цели живых сохраняются.
    pub fn sync_spawned(
        &mut self,
        world: &World,
        load_model: impl FnMut(&VirtualPath) -> Result<Arc<Model>, String>,
        load_clips: impl FnMut(&VirtualPath) -> Result<Arc<Vec<ModelAnimation>>, String>,
    ) {
        let removed: Vec<_> = self
            .order
            .iter()
            .chain(self.inherited.keys())
            .chain(self.unbuilt.keys())
            .copied()
            .filter(|&object| !world.is_alive(object))
            .collect();
        let added: Vec<_> = world
            .objects()
            .iter()
            .filter(|object| {
                object.animator.is_some()
                    && object.mesh_renderer.is_some()
                    && !self.objects.contains_key(&object.handle)
                    && self
                        .inherited
                        .get(&object.handle)
                        .is_none_or(|pose| Some(pose.source) != object.parent)
                    && !self.unbuilt.contains_key(&object.handle)
            })
            .map(|object| object.handle)
            .collect();
        if !removed.is_empty() || !added.is_empty() {
            self.replace_objects(world, &removed, &added, load_model, load_clips);
        }
    }

    /// Marker callbacks run after advance and can move an existing mesh to a new pose source.
    pub fn pose_parents_changed(&self, world: &World) -> bool {
        self.inherited.iter().any(|(&child, pose)| {
            world
                .object(child)
                .is_some_and(|object| object.parent != Some(pose.source))
        })
    }

    /// Собирает аниматоры объектов мира, для которых `include` вернул true.
    fn add_objects(
        &mut self,
        world: &World,
        include: impl Fn(ObjectHandle) -> bool,
        mut load_model: impl FnMut(&VirtualPath) -> Result<Arc<Model>, String>,
        mut load_clips: impl FnMut(&VirtualPath) -> Result<Arc<Vec<ModelAnimation>>, String>,
    ) {
        let mut followers = Vec::new();
        let mut models: HashMap<String, Result<Arc<Model>, String>> = HashMap::new();
        let mut clip_files: HashMap<String, Result<Arc<Vec<ModelAnimation>>, String>> =
            HashMap::new();
        for object in world.objects() {
            if !include(object.handle) {
                continue;
            }
            let (Some(animator), Some(renderer)) = (&object.animator, &object.mesh_renderer) else {
                continue;
            };
            if let Some(pose) = self.inherited.remove(&object.handle) {
                followers.push((object, pose.skeleton));
                continue;
            }
            let model = models
                .entry(renderer.model.as_str().to_owned())
                .or_insert_with(|| load_model(&renderer.model))
                .clone();
            let mut clips = Vec::with_capacity(animator.clips.len());
            for path in &animator.clips {
                let loaded = clip_files
                    .entry(path.as_str().to_owned())
                    .or_insert_with(|| load_clips(path))
                    .clone();
                match loaded {
                    Ok(animations) => clips.push(animations),
                    Err(error) => {
                        self.warn(format!("{}: клип {}: {error}", object.id, path.as_str()));
                    }
                }
            }
            let model = match model {
                Ok(model) => model,
                Err(error) => {
                    self.warn(format!("{}: модель не загружена: {error}", object.id));
                    self.unbuilt.insert(object.handle, Some(object.id.clone()));
                    continue;
                }
            };
            if animator.inherit_pose {
                if let Some(skeleton) = &model.skeleton {
                    followers.push((object, skeleton.clone()));
                } else {
                    self.warn(format!(
                        "{}: inherit_pose: model has no skeleton",
                        object.id
                    ));
                    self.unbuilt.insert(object.handle, Some(object.id.clone()));
                }
                continue;
            }
            match self.build_object(&object.id, animator, &model, &clips) {
                Ok(state) => {
                    self.order.push(object.handle);
                    self.objects.insert(object.handle, state);
                }
                Err(message) => {
                    self.warn(format!("{}: {message}", object.id));
                    self.unbuilt.insert(object.handle, Some(object.id.clone()));
                }
            }
        }
        // Scene order is arbitrary. A parent may also predate this spawn.
        for (object, skeleton) in followers {
            let Some(source) = object.parent else {
                self.warn(format!("{}: inherit_pose requires a parent", object.id));
                self.unbuilt.insert(object.handle, Some(object.id.clone()));
                continue;
            };
            let remap = self
                .objects
                .get(&source)
                .and_then(|parent| PaletteRemap::from_skeleton(&parent.skeleton, &skeleton));
            if remap.is_none() {
                let parent = world.object(source).map_or("?", |o| o.id.as_str());
                self.warn(format!(
                    "{}: inherit_pose: missing or incompatible skeleton for parent {parent}",
                    object.id
                ));
            }
            self.inherited.insert(
                object.handle,
                InheritedPose {
                    source,
                    skeleton,
                    remap,
                    palette: OnceLock::new(),
                    buffer: Mutex::default(),
                },
            );
        }
    }

    /// Применяет запросы скриптов за кадр. Запросы к объектам без аниматора игнорируются;
    /// у объекта, чей аниматор не собрался, предупреждение выводится один раз.
    pub fn apply(&mut self, requests: impl IntoIterator<Item = AnimationRequest>) {
        for request in requests {
            let object = match &request {
                AnimationRequest::Play { object, .. }
                | AnimationRequest::SetWeight { object, .. }
                | AnimationRequest::SetParameter { object, .. }
                | AnimationRequest::FootIk { object, .. }
                | AnimationRequest::BoneOffset { object, .. }
                | AnimationRequest::LocalBoneOffset { object, .. }
                | AnimationRequest::MatchGoal { object, .. }
                | AnimationRequest::SetMatchingSpeed { object, .. }
                | AnimationRequest::SetSpeed { object, .. }
                | AnimationRequest::Stop { object } => *object,
            };
            let Some(state) = self.objects.get_mut(&object) else {
                if let Some(id) = self.unbuilt.get_mut(&object) {
                    if self.warnings.len() < WARNING_LIMIT
                        && let Some(id) = id.take()
                    {
                        self.warnings
                            .push(format!("{id}: аниматор не собран; запрос пропущен"));
                    }
                } else if let Some(pose) = self.inherited.get(&object) {
                    let source = state_id(&self.objects, pose.source);
                    self.warn(format!("inherit_pose: send animation requests to {source}"));
                }
                continue;
            };
            let local = matches!(request, AnimationRequest::LocalBoneOffset { .. });
            let result = match request {
                AnimationRequest::Play {
                    motion,
                    fade,
                    looping,
                    then,
                    ..
                } => state.animator.play(
                    &motion,
                    PlayOptions {
                        fade,
                        looping,
                        then,
                    },
                ),
                AnimationRequest::SetWeight {
                    motion,
                    weight,
                    fade,
                    ..
                } => state.animator.set_weight(&motion, weight, fade),
                AnimationRequest::SetParameter { name, value, .. } => {
                    state.animator.set_parameter(&name, value)
                }
                AnimationRequest::FootIk {
                    name,
                    target,
                    yaw,
                    weight,
                    ..
                } => {
                    if let Some(i) = state.skeleton.node_index(&name) {
                        if weight > 0.
                            && weight.is_finite()
                            && yaw.is_finite()
                            && glam::Vec3::from(target).is_finite()
                        {
                            state.corrections.insert(
                                i,
                                Correction::Foot {
                                    target: target.into(),
                                    yaw,
                                    weight: weight.min(1.),
                                },
                            );
                        } else {
                            state.corrections.remove(&i);
                        }
                    }
                    Ok(())
                }
                AnimationRequest::BoneOffset { name, offset, .. }
                | AnimationRequest::LocalBoneOffset { name, offset, .. } => {
                    if let Some(i) = state.skeleton.node_index(&name) {
                        let v = glam::Vec3::from(offset);
                        if v.length_squared().is_finite() && v != glam::Vec3::ZERO {
                            state.corrections.insert(
                                i,
                                if local {
                                    Correction::LocalOffset(v)
                                } else {
                                    Correction::Offset(v)
                                },
                            );
                        } else {
                            state.corrections.remove(&i);
                        }
                    }
                    Ok(())
                }
                AnimationRequest::MatchGoal { velocity, tag, .. } => {
                    state.animator.set_goal(velocity, &tag)
                }
                AnimationRequest::SetMatchingSpeed { speed, .. } => {
                    state.animator.set_matching_speed(speed)
                }
                AnimationRequest::SetSpeed { speed, .. } => state.animator.set_speed(speed),
                AnimationRequest::Stop { .. } => state.animator.stop(0.0),
            };
            if let Err(error) = result
                && self.warnings.len() < WARNING_LIMIT
                && state.request_errors.len() < REQUEST_WARNING_LIMIT
                && !state.request_errors.contains(&error)
            {
                let mut message = format!("{}: {error}", state.id);
                state.request_errors.push(error);
                if state.request_errors.len() == REQUEST_WARNING_LIMIT {
                    message.push_str(". Остальные ошибки запросов к этому аниматору скрыты.");
                }
                self.warnings.push(message);
            }
        }
    }

    /// Продвигает все аниматоры на `dt` секунд, пересчитывает палитры и возвращает события.
    pub fn advance(&mut self, dt: f32) -> Vec<AnimationEvent> {
        let mut events = Vec::new();
        for pose in self.inherited.values_mut() {
            if let Some(palette) = pose.palette.take() {
                *pose.buffer.get_mut().unwrap() = palette;
            }
        }
        for &object in &self.order {
            let Some(state) = self.objects.get_mut(&object) else {
                continue;
            };
            for event in state.animator.advance(dt) {
                match event {
                    MotionEvent::Finished { motion } => {
                        events.push(AnimationEvent::Finished { object, motion });
                    }
                    MotionEvent::Marker {
                        motion,
                        clip,
                        marker,
                    } => events.push(AnimationEvent::Marker {
                        object,
                        motion,
                        clip,
                        marker,
                    }),
                }
            }
            state
                .animator
                .sample_into(&state.skeleton, &mut self.buffers, &mut state.scratch);
            for (&i, correction) in &state.corrections {
                correction.apply(&state.skeleton, &mut state.scratch, i);
            }
            state
                .scratch
                .skin_matrices(&state.skeleton, &mut state.palette);
        }
        events
    }

    /// Joint count without evaluating a hidden mesh's inherited palette.
    pub fn joint_count(&self, object: ObjectHandle) -> Option<usize> {
        if let Some(state) = self.objects.get(&object) {
            return Some(state.palette.len());
        }
        Some(self.inherited.get(&object)?.remap.as_ref()?.joint_count())
    }

    /// Test a visible mesh's joints against the source hierarchy, even if the mesh or its
    /// LOD omits the root of the subtree. Follow the same joint mappings as skinning.
    pub fn remapped_subtree<'a>(
        &'a self,
        object: ObjectHandle,
        bone: &str,
        lod: Option<&'a PaletteRemap>,
    ) -> Option<impl Fn(usize) -> bool + 'a> {
        // A source LOD maps directly to its animator. A follower LOD maps to the
        // follower's base mesh first. The source base mesh uses its local mask.
        let (source, to_source, to_base) = match self.inherited.get(&object) {
            Some(pose) => (pose.source, pose.remap.as_ref()?, lod),
            None => (object, lod?, None),
        };
        let skeleton = &self.objects.get(&source)?.skeleton;
        // Match the names on the mapped joint's own ancestor chain, as ModelParts does.
        // The first node with this name may be a helper elsewhere in the FBX hierarchy.
        let root_name = skeleton.nodes()[skeleton.node_index(bone)?].name.as_str();
        Some(move |joint| {
            let base = to_base.map_or(Some(joint), |level| level.source_joint(joint));
            let Some(source) = base.and_then(|index| to_source.source_joint(index)) else {
                return false;
            };
            std::iter::successors(Some(skeleton.joints()[source].node), |&node| {
                skeleton.nodes()[node].parent
            })
            .any(|node| skeleton.nodes()[node].name == root_name)
        })
    }

    /// The current final pose, including corrections. All views share a single remap per tick.
    pub fn palette(&self, object: ObjectHandle) -> Option<&[[[f32; 4]; 4]]> {
        if let Some(state) = self.objects.get(&object) {
            return Some(&state.palette);
        }
        let pose = self.inherited.get(&object)?;
        let remap = pose.remap.as_ref()?;
        let source = self.objects.get(&pose.source)?;
        Some(pose.palette.get_or_init(|| {
            let mut out = std::mem::take(&mut *pose.buffer.lock().unwrap());
            remap.apply(&source.palette, &mut out);
            out
        }))
    }

    /// Текущие кадры motion matching в порядке объектов сцены, для чтения скриптами.
    pub fn matches(&self) -> Vec<(ObjectHandle, AnimationMatch)> {
        self.order
            .iter()
            .filter_map(|&object| {
                let frame = self.objects.get(&object)?.animator.matched()?;
                Some((
                    object,
                    AnimationMatch {
                        motion: frame.motion.to_owned(),
                        clip: frame.clip.to_owned(),
                        time: frame.time,
                    },
                ))
            })
            .collect()
    }

    /// Аниматор объекта для запросов состояния, например веса или времени в редакторе.
    pub fn animator(&self, object: ObjectHandle) -> Option<&Animator> {
        self.objects.get(&object).map(|state| &state.animator)
    }

    /// Изменяемый аниматор для управления редактора, например перемотки превью.
    pub fn animator_mut(&mut self, object: ObjectHandle) -> Option<&mut Animator> {
        self.objects
            .get_mut(&object)
            .map(|state| &mut state.animator)
    }

    pub fn has_animator(&self, object: ObjectHandle) -> bool {
        self.objects.contains_key(&object)
    }

    /// Забирает накопленные предупреждения; каждое сообщение содержит объект.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    fn warn(&mut self, message: String) {
        if self.warnings.len() == WARNING_LIMIT || self.reported.contains(&message) {
            return;
        }
        if self.reported.len() == WARNING_LIMIT {
            self.reported.pop_front();
        }
        self.reported.push_back(message.clone());
        self.warnings.push(message);
    }

    fn build_object(
        &mut self,
        id: &str,
        component: &AnimatorComponent,
        model: &Model,
        file_clips: &[Arc<Vec<ModelAnimation>>],
    ) -> Result<ObjectAnimation, String> {
        let model_skeleton = model
            .skeleton
            .as_ref()
            .ok_or_else(|| "у модели нет скелета; аниматор не применяется".to_owned())?;
        let skeleton = Skeleton::from_model(model_skeleton);

        let mut clips: Vec<Clip> = Vec::new();
        let mut clip_names: HashMap<String, usize> = HashMap::new();
        let stack_names: Vec<&str> = model.animations.iter().map(|a| a.name.as_str()).collect();
        let file_animations = file_clips.iter().flat_map(|list| list.iter());
        for animation in model.animations.iter().chain(file_animations) {
            if clip_names.contains_key(&animation.name) {
                self.warn(format!(
                    "{id}: клип `{}` повторяется; используется первый",
                    animation.name
                ));
                continue;
            }
            for warning in &animation.file_marker_warnings {
                self.warn(format!("{id}: {warning}"));
            }
            for warning in &animation.marker_warnings {
                self.warn(format!("{id}: клип `{}`: {warning}", animation.name));
            }
            let mut markers = Vec::new();
            let mut linked_marker_count = 0;
            let fbx_markers = animation
                .markers
                .iter()
                .map(|marker| (marker.name.as_str(), marker.time));
            let scene_markers = component
                .markers
                .iter()
                .filter(|marker| marker.clip == animation.name)
                .map(|marker| (marker.name.as_str(), marker.time));
            for (name, time) in fbx_markers.chain(scene_markers) {
                linked_marker_count += 1;
                if time > animation.duration {
                    self.warn(format!(
                        "{id}: клип `{}`: маркер `{}` позже конца клипа; пропущен",
                        animation.name, name
                    ));
                    continue;
                }
                if !add_marker(
                    &mut markers,
                    ModelMarker {
                        name: name.to_owned(),
                        time,
                    },
                ) {
                    self.warn(format!(
                        "{id}: клип `{}`: дубликат маркера `{}` пропущен",
                        animation.name, name
                    ));
                }
            }
            if animation.duration <= 0.0 && linked_marker_count > 0 {
                self.warn(format!(
                    "{id}: клип `{}` имеет нулевую длительность; маркеры не выдаются",
                    animation.name
                ));
            }
            let clip = Clip::bind_with_markers(animation, &markers, &skeleton);
            if !clip.unmatched().is_empty() {
                self.warn(format!(
                    "{id}: клип `{}`: дорожки без костей: {}",
                    animation.name,
                    clip.unmatched().join(", ")
                ));
            }
            clip_names.insert(animation.name.clone(), clips.len());
            clips.push(clip);
        }

        for marker in &component.markers {
            if !clip_names.contains_key(&marker.clip) {
                self.warn(format!(
                    "{id}: маркер `{}` ссылается на неизвестный клип `{}`; пропущен",
                    marker.name, marker.clip
                ));
            }
        }

        let tree_names: HashSet<&str> = component
            .blend_trees
            .iter()
            .map(|tree| tree.name.as_str())
            .chain(component.matching.iter().map(|m| m.name.as_str()))
            .collect();
        let mut motions = Vec::new();
        for (name, &index) in &clip_names {
            if tree_names.contains(name.as_str()) {
                let kind = if component.matching.iter().any(|m| &m.name == name) {
                    "motion matching"
                } else {
                    "tree"
                };
                let owner = if kind == "tree" { "blend tree" } else { kind };
                self.warn(format!(
                    "{id}: имя клипа `{name}` совпадает с {owner}; побеждает {kind}"
                ));
                continue;
            }
            motions.push(Motion {
                name: name.clone(),
                source: MotionSource::Clip { clip: index },
            });
        }
        for tree in &component.blend_trees {
            let mut points = Vec::with_capacity(tree.points.len());
            let mut resolved = true;
            for point in &tree.points {
                match clip_names.get(&point.clip) {
                    Some(&clip) => points.push(TreePoint {
                        threshold: point.threshold,
                        clip,
                    }),
                    None => {
                        self.warn(format!(
                            "{id}: blend tree `{}`: клип `{}` не найден; дерево пропущено",
                            tree.name, point.clip
                        ));
                        resolved = false;
                        break;
                    }
                }
            }
            if resolved {
                motions.push(Motion {
                    name: tree.name.clone(),
                    source: MotionSource::Tree {
                        parameter: tree.parameter.clone(),
                        points,
                    },
                });
            }
        }
        for matching in &component.matching {
            match build_matching(matching, &clips, &clip_names, &skeleton) {
                Ok(database) => motions.push(Motion {
                    name: matching.name.clone(),
                    source: MotionSource::Matching {
                        database: Arc::new(database),
                    },
                }),
                Err(reason) => self.warn(format!(
                    "{id}: motion matching `{}`: {reason}; движение пропущено",
                    matching.name
                )),
            }
        }
        // Порядок движений детерминирован: клипы по порядку загрузки, затем деревья.
        motions.sort_by_key(|motion| match &motion.source {
            MotionSource::Clip { clip } => (0, *clip),
            MotionSource::Tree { .. } => (1, 0),
            MotionSource::Matching { .. } => (2, 0),
        });

        let mut animator =
            Animator::new(clips, motions, component.looping).map_err(|error| error.to_string())?;
        animator
            .set_speed(component.speed)
            .map_err(|error| error.to_string())?;
        animator
            .set_marker_min_weight(component.marker_min_weight)
            .map_err(|error| error.to_string())?;
        if component.play_on_start {
            let motion = component
                .default_motion
                .clone()
                .or_else(|| stack_names.first().map(|name| (*name).to_owned()));
            match motion {
                Some(name) => animator
                    .play(&name, PlayOptions::default())
                    .map_err(|error| error.to_string())?,
                None => self.warn(format!(
                    "{id}: нет движения для запуска; показана поза покоя"
                )),
            }
        }

        let mut state = ObjectAnimation {
            id: id.to_owned(),
            animator,
            request_errors: Vec::new(),
            corrections: Default::default(),
            scratch: Pose::rest(&skeleton),
            skeleton,
            palette: Vec::new(),
        };
        state
            .animator
            .sample_into(&state.skeleton, &mut self.buffers, &mut state.scratch);
        state
            .scratch
            .skin_matrices(&state.skeleton, &mut state.palette);
        Ok(state)
    }
}

/// Собирает базу motion matching по именам клипов и костей.
fn build_matching(
    matching: &MotionMatching,
    clips: &[Clip],
    clip_names: &HashMap<String, usize>,
    skeleton: &Skeleton,
) -> Result<MatchDatabase, String> {
    let mut entries = Vec::with_capacity(matching.clips.len());
    for clip in &matching.clips {
        let index = *clip_names
            .get(&clip.clip)
            .ok_or_else(|| format!("клип `{}` не найден", clip.clip))?;
        entries.push(MatchClip {
            clip: index,
            velocity: clip.velocity,
            tag: clip.tag.clone(),
            looping: clip.looping,
        });
    }
    let bones = matching
        .bones
        .iter()
        .map(|bone| {
            skeleton
                .node_index(bone)
                .ok_or_else(|| format!("кость `{bone}` не найдена"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let settings = MatchSettings {
        bones,
        search_interval: matching.search_interval,
        blend_time: matching.blend_time,
        pose_weight: matching.pose_weight,
        velocity_weight: matching.velocity_weight,
        trajectory_weight: matching.trajectory_weight,
    };
    MatchDatabase::build(&matching.name, clips, skeleton, entries, settings)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{AnimationBridge, AnimationEvent};
    use engine_assets::{
        Model, ModelAnimation, ModelInheritMode, ModelJoint, ModelKey, ModelMarker, ModelNode,
        ModelSkeleton, ModelTrack, ModelTransform,
    };
    use engine_scene::{AnimationRequest, SceneDocument, World};
    use std::sync::Arc;

    const SCENE: &str = "[[assets]]\npath = \"/models/hero.fbx\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"hero\"\n[objects.mesh_renderer]\nmodel = \"/models/hero.fbx\"\n";

    fn world(animator: &str) -> World {
        let text = format!("{SCENE}[objects.animator]\n{animator}\n");
        World::from_document(&SceneDocument::parse("scene.rvescene", &text).unwrap()).unwrap()
    }

    /// Модель с одной костью, которая едет по X от 0 до 2 м за секунду клипа `Walk`.
    fn walk_model() -> Model {
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        Model {
            lods: Vec::new(),
            meshes: Vec::new(),
            textures: Vec::new(),
            skeleton: Some(ModelSkeleton {
                nodes: vec![ModelNode {
                    name: "bone".to_owned(),
                    parent: None,
                    inherit_mode: ModelInheritMode::Normal,
                    inherit_scale_node: None,
                    rest: ModelTransform {
                        translation: [0.0; 3],
                        rotation: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0; 3],
                    },
                }],
                joints: vec![ModelJoint {
                    node: 0,
                    inverse_bind: identity,
                }],
            }),
            animations: vec![ModelAnimation {
                name: "Walk".to_owned(),
                duration: 1.0,
                tracks: vec![ModelTrack {
                    node: "bone".to_owned(),
                    translation: vec![
                        ModelKey {
                            time: 0.0,
                            value: [0.0, 0.0, 0.0],
                        },
                        ModelKey {
                            time: 1.0,
                            value: [2.0, 0.0, 0.0],
                        },
                    ],
                    rotation: Vec::new(),
                    scale: Vec::new(),
                }],
                markers: Vec::new(),
                file_marker_warnings: Vec::new(),
                marker_warnings: Vec::new(),
            }],
        }
    }

    fn build(world: &World) -> AnimationBridge {
        let model = Arc::new(walk_model());
        AnimationBridge::build(world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())))
    }

    fn model_with_markers(markers: &[(&str, f32)]) -> Model {
        let mut model = walk_model();
        model.animations[0].markers = markers
            .iter()
            .map(|(name, time)| ModelMarker {
                name: (*name).to_owned(),
                time: *time,
            })
            .collect();
        model
    }

    fn wardrobe() -> World {
        let scene = format!(
            r#"
[[assets]]
path = "/coat.glb"
[[objects]]
id = "coat"
parent = "hero"
[objects.mesh_renderer]
model = "/coat.glb"
[objects.animator]
inherit_pose = true
{SCENE}
[objects.animator]
[[objects]]
id = "shirt"
parent = "hero"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
inherit_pose = true
"#
        );
        World::from_document(&SceneDocument::parse("wardrobe", &scene).unwrap()).unwrap()
    }

    #[test]
    fn duplicate_node_names_resolve_to_the_first_node() {
        let mut model = walk_model();
        let skeleton = model.skeleton.as_mut().unwrap();
        skeleton.nodes.push(skeleton.nodes[0].clone());
        let rig = crate::Skeleton::from_model(skeleton);
        assert_eq!(rig.node_index("bone"), Some(0));
        assert_eq!(rig.node_index("missing"), None);
    }

    #[test]
    fn remapped_subtree_uses_source_ancestors_for_reduced_skeletons_and_lods() {
        let world = wardrobe();
        let hero = world.handle("hero").unwrap();
        let coat = world.handle("coat").unwrap();
        let mut parent = walk_model();
        let rig = parent.skeleton.as_mut().unwrap();
        // FBX may also have a non-joint helper with the same name in a different branch.
        let mut helper = rig.nodes[0].clone();
        helper.name = "Head".into();
        helper.parent = Some(0);
        rig.nodes.push(helper);
        for (name, parent) in [("Head", 0), ("Hair", 2)] {
            let mut node = rig.nodes[0].clone();
            node.name = name.into();
            node.parent = Some(parent);
            rig.nodes.push(node);
            rig.joints.push(ModelJoint {
                node: rig.nodes.len() - 1,
                ..rig.joints[0].clone()
            });
        }
        let mut child = walk_model();
        let reduced = child.skeleton.as_mut().unwrap();
        reduced.nodes[0].name = "Hair".into();
        let source_lod = crate::PaletteRemap::new(rig, reduced).unwrap();
        reduced.nodes.push(rig.nodes[0].clone());
        reduced.joints.push(ModelJoint {
            node: 1,
            ..rig.joints[0].clone()
        });
        let mut level = reduced.clone();
        level.joints.reverse();
        let lod = crate::PaletteRemap::new(reduced, &level).unwrap();
        let bridge = AnimationBridge::build(
            &world,
            |path| {
                Ok(Arc::new(if path.as_str() == "coat.glb" {
                    child.clone()
                } else {
                    parent.clone()
                }))
            },
            |_| unreachable!(),
        );
        assert!(bridge.remapped_subtree(hero, "Head", None).is_none());
        let source_head = bridge
            .remapped_subtree(hero, "Head", Some(&source_lod))
            .unwrap();
        assert!(source_head(0));
        let in_head = bridge.remapped_subtree(coat, "Head", None).unwrap();
        assert!(in_head(0));
        assert!(!in_head(1));
        let in_lod_head = bridge.remapped_subtree(coat, "Head", Some(&lod)).unwrap();
        assert!(!in_lod_head(0));
        assert!(in_lod_head(1));
        assert!(bridge.inherited[&coat].palette.get().is_none());
    }

    #[test]
    fn inherited_pose_remaps_the_corrected_source_on_demand_without_extra_events() {
        use glam::{Mat4, Vec3};
        let mut world = wardrobe();
        let hero = world.handle("hero").unwrap();
        let coat = world.handle("coat").unwrap();
        let shirt = world.handle("shirt").unwrap();
        let mut base = model_with_markers(&[("step", 0.2)]);
        let skeleton = base.skeleton.as_mut().unwrap();
        let mut extra = skeleton.nodes[0].clone();
        extra.name = "other".into();
        skeleton.nodes.push(extra);
        skeleton.joints.insert(
            0,
            ModelJoint {
                node: 1,
                inverse_bind: Mat4::IDENTITY.to_cols_array_2d(),
            },
        );
        let mut target = model_with_markers(&[("ignored", 0.2)]);
        let bind = Mat4::from_translation(Vec3::X);
        target.skeleton.as_mut().unwrap().joints[0].inverse_bind = bind.to_cols_array_2d();
        let mut bridge = AnimationBridge::build(
            &world,
            |path| {
                Ok(Arc::new(if path.as_str() == "coat.glb" {
                    target.clone()
                } else {
                    base.clone()
                }))
            },
            |_| unreachable!(),
        );
        assert!(bridge.take_warnings().is_empty());
        assert!(bridge.animator(coat).is_none() && bridge.animator(shirt).is_none());
        world.set_mesh_visible(hero, false).unwrap();
        world.set_mesh_visible(shirt, false).unwrap();
        bridge.apply([AnimationRequest::LocalBoneOffset {
            object: hero,
            name: "bone".into(),
            offset: [0., 0., 0.7],
        }]);
        let events = bridge.advance(0.25);
        assert!(
            matches!(events.as_slice(), [AnimationEvent::Marker { object, marker, .. }] if *object == hero && marker == "step")
        );
        let expected = Mat4::from_translation(0.5 * Vec3::X) * Mat4::from_rotation_z(0.7);
        let actual = Mat4::from_cols_array_2d(&bridge.palette(coat).unwrap()[0]);
        assert!(actual.abs_diff_eq(expected * bind, 1e-5));
        assert_eq!(bridge.joint_count(shirt), Some(2));
        assert!(bridge.inherited[&shirt].palette.get().is_none());
        world.set_mesh_visible(coat, false).unwrap();
        world.set_mesh_visible(shirt, true).unwrap();
        assert_eq!(bridge.palette(shirt), bridge.palette(hero));
        let buffer = bridge.palette(shirt).unwrap().as_ptr();
        bridge.advance(0.25);
        assert!(bridge.inherited[&coat].palette.get().is_none());
        assert!((bridge.palette(shirt).unwrap()[1][3][0] - 1.).abs() < 1e-5);
        assert_eq!(bridge.palette(shirt).unwrap().as_ptr(), buffer);
    }

    #[test]
    fn inherited_pose_warns_on_missing_or_incompatible_models_without_retrying_each_frame() {
        let world = wardrobe();
        let coat = world.handle("coat").unwrap();
        for missing in [true, false] {
            let mut bridge = AnimationBridge::build(
                &world,
                |path| {
                    let mut model = walk_model();
                    if path.as_str() == "coat.glb" {
                        if missing {
                            model.skeleton = None;
                        } else {
                            model.skeleton.as_mut().unwrap().nodes[0].name = "unknown".into();
                        }
                    }
                    Ok(Arc::new(model))
                },
                |_| unreachable!(),
            );
            assert!(bridge.palette(coat).is_none());
            assert!(
                bridge
                    .take_warnings()
                    .iter()
                    .any(|w| w.contains("coat") && w.contains("skeleton"))
            );
            bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        }
    }

    fn coat_template() -> engine_scene::PrefabTemplate {
        use engine_files::VirtualPath;
        engine_scene::PrefabTemplate::load(
            &VirtualPath::parse("coat.rveprefab").unwrap(),
            &mut |_| {
                Ok(r#"
[[assets]]
path = "/coat.glb"
[[objects]]
id = "coat"
[objects.mesh_renderer]
model = "/coat.glb"
[objects.animator]
inherit_pose = true
"#
                .into())
            },
        )
        .unwrap()
    }

    fn many_animators() -> World {
        let mut scene = SCENE.to_owned();
        for i in 0..super::WARNING_LIMIT * 2 {
            scene.push_str(&format!(
                "\n[[objects]]\nid = 'actor{i}'\n[objects.mesh_renderer]\nmodel = '/models/hero.fbx'\n[objects.animator]\n"
            ));
        }
        World::from_document(&SceneDocument::parse("actors", &scene).unwrap()).unwrap()
    }

    #[test]
    fn unbuilt_animators_warn_once_each_even_when_the_warning_queue_fills() {
        let mut world = many_animators();
        let mut bridge =
            AnimationBridge::build(&world, |_| Err("missing".into()), |_| unreachable!());
        let objects = bridge.unbuilt.keys().copied().collect::<Vec<_>>();
        assert_eq!(objects.len(), super::WARNING_LIMIT * 2);
        bridge.take_warnings();
        let mut seen = std::collections::HashSet::new();
        for expected in [super::WARNING_LIMIT, super::WARNING_LIMIT, 0, 0] {
            bridge.apply(
                objects
                    .iter()
                    .map(|&object| AnimationRequest::Stop { object }),
            );
            let warnings = bridge.take_warnings();
            assert_eq!(warnings.len(), expected);
            for warning in warnings {
                assert!(seen.insert(warning));
            }
        }
        world.despawn_many(&objects).unwrap();
        bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        assert!(bridge.unbuilt.is_empty());
    }

    #[test]
    fn missing_motion_warnings_are_bounded_per_live_animator() {
        let mut world = many_animators();
        let mut bridge = build(&world);
        let objects = bridge.order.clone();
        assert_eq!(objects.len(), super::WARNING_LIMIT * 2);
        let missing = |object, index| AnimationRequest::Play {
            object,
            motion: format!("Missing{index}"),
            fade: 0.,
            looping: None,
            then: None,
        };
        let mut seen = std::collections::HashSet::new();
        for expected in [super::WARNING_LIMIT, super::WARNING_LIMIT, 0, 0] {
            bridge.apply(objects.iter().map(|&object| missing(object, 0)));
            let warnings = bridge.take_warnings();
            assert_eq!(warnings.len(), expected);
            for warning in warnings {
                assert!(warning.contains("Missing0") && seen.insert(warning));
            }
        }
        let actor = objects[0];
        bridge.apply((1..=super::REQUEST_WARNING_LIMIT).map(|i| missing(actor, i)));
        let warnings = bridge.take_warnings();
        assert_eq!(warnings.len(), super::REQUEST_WARNING_LIMIT - 1);
        bridge.apply([missing(actor, 0), missing(objects[1], 1)]);
        let warnings = bridge.take_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Missing1"));
        world.despawn_many(&objects).unwrap();
        bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        assert!(bridge.objects.is_empty());
    }

    #[test]
    fn inherited_pose_spawn_warnings_have_bounded_history() {
        let template = coat_template();
        let mut world = world("");
        let mut bridge = build(&world);
        let parent = world.handle("hero");
        let mut model = walk_model();
        model.skeleton.as_mut().unwrap().nodes[0].name = "other".into();
        let model = Arc::new(model);
        for _ in 0..super::WARNING_LIMIT * 2 {
            let handles = world
                .spawn(
                    vec![world.reserve_object()],
                    &template,
                    engine_scene::SpawnOptions {
                        parent,
                        ..Default::default()
                    },
                )
                .unwrap();
            bridge.sync_spawned(&world, |_| Ok(model.clone()), |_| unreachable!());
            assert_eq!(bridge.take_warnings().len(), 1);
            world.despawn_many(&handles).unwrap();
            bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        }
        assert!(bridge.reported.len() <= super::WARNING_LIMIT);
    }

    #[test]
    fn spawned_pose_can_bind_to_a_live_parent_reparent_and_leave_without_resetting_it() {
        use engine_files::VirtualPath;
        use engine_scene::SpawnOptions;
        let template = coat_template();
        let mut world = scene_with_npc(true);
        let hero = world.handle("hero").unwrap();
        let npc = world.handle("npc").unwrap();
        let mut bridge = build(&world);
        bridge.apply([AnimationRequest::Stop { object: npc }]);
        bridge.advance(0.25);
        assert!(
            world
                .spawn(vec![world.reserve_object()], &template, Default::default())
                .is_err()
        );
        let coat = world
            .spawn(
                vec![world.reserve_object()],
                &template,
                SpawnOptions {
                    parent: Some(hero),
                    ..Default::default()
                },
            )
            .unwrap()[0];
        let load = |path: &VirtualPath| {
            assert_eq!(path.as_str(), "coat.glb");
            Ok(Arc::new(walk_model()))
        };
        bridge.sync_spawned(&world, load, |_| unreachable!());
        assert!((palette_x(&bridge, coat) - 0.5).abs() < 1e-5);
        assert!(world.set_parent(coat, None, false).is_err());
        world.set_parent(coat, Some(npc), false).unwrap();
        bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        assert_eq!(bridge.palette(coat), bridge.palette(npc));
        world.despawn_many(&[coat]).unwrap();
        bridge.sync_spawned(&world, |_| unreachable!(), |_| unreachable!());
        assert!(bridge.palette(coat).is_none());
        assert!((palette_x(&bridge, hero) - 0.5).abs() < 1e-5);
        let change = world.replace_nonpersistent(wardrobe()).unwrap();
        bridge.replace_objects(
            &world,
            &change.removed,
            &change.added,
            |_| Ok(Arc::new(walk_model())),
            |_| unreachable!(),
        );
        assert!(bridge.palette(hero).is_none());
        let new_coat = world.handle("coat").unwrap();
        bridge.advance(0.25);
        assert!((palette_x(&bridge, new_coat) - 0.5).abs() < 1e-5);
    }

    /// Мир с `hero` и, если `npc`, вторым аниматором. Порядок объектов совпадает в обоих вариантах.
    fn scene_with_npc(npc: bool) -> World {
        let extra = if npc {
            "[[objects]]
id = \"npc\"
[objects.mesh_renderer]
model = \"/models/hero.fbx\"
[objects.animator]
"
        } else {
            ""
        };
        let text = format!(
            "{SCENE}[objects.animator]

{extra}"
        );
        World::from_document(&SceneDocument::parse("scene.rvescene", &text).unwrap()).unwrap()
    }

    #[test]
    fn replace_objects_keeps_persistent_state_and_adds_or_removes_only_the_given_objects() {
        let model = Arc::new(walk_model());
        let before = scene_with_npc(false);
        let mut bridge = build(&before);
        bridge.advance(0.5);
        let hero = before.handle("hero").unwrap();
        assert!((palette_x(&bridge, hero) - 1.0).abs() < 1e-4);

        let after = scene_with_npc(true);
        let npc = after.handle("npc").unwrap();
        assert_eq!(
            after.handle("hero"),
            Some(hero),
            "персистентный хендл не меняется"
        );
        bridge.replace_objects(
            &after,
            &[],
            &[npc],
            |_| Ok(model.clone()),
            |_| Ok(Arc::new(Vec::new())),
        );
        assert!(bridge.has_animator(npc));
        assert!(
            (palette_x(&bridge, hero) - 1.0).abs() < 1e-4,
            "состояние персистентного аниматора не сбрасывается"
        );
        assert!(
            palette_x(&bridge, npc).abs() < 1e-5,
            "новый аниматор начинает с первого кадра"
        );

        bridge.replace_objects(
            &after,
            &[npc],
            &[],
            |_| Ok(model.clone()),
            |_| Ok(Arc::new(Vec::new())),
        );
        assert!(!bridge.has_animator(npc));
        assert!(bridge.has_animator(hero));
        assert!((palette_x(&bridge, hero) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn local_offset_precedes_the_bone_rotation_in_parent_space() {
        use glam::{Mat4, Quat};
        let world = world("");
        let object = world.handle("hero").unwrap();
        let mut model = walk_model();
        let skeleton = model.skeleton.as_mut().unwrap();
        let mut lid = skeleton.nodes[0].clone();
        lid.parent = Some(0);
        lid.name = "lid".into();
        let head = Quat::from_rotation_y(1.2);
        let rest = Quat::from_rotation_z(0.7);
        skeleton.nodes[0].rest.rotation = head.to_array();
        lid.rest.rotation = rest.to_array();
        skeleton.nodes.push(lid);
        skeleton.joints[0].node = 1;
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(Arc::new(model.clone())), |_| unreachable!());
        let offset = [0.4, 0., 0.];
        let delta = Quat::from_rotation_x(offset[0]);
        for (request, expected) in [
            (
                AnimationRequest::LocalBoneOffset {
                    object,
                    name: "lid".into(),
                    offset,
                },
                head * delta * rest,
            ),
            (
                AnimationRequest::BoneOffset {
                    object,
                    name: "lid".into(),
                    offset,
                },
                delta * head * rest,
            ),
            (
                AnimationRequest::LocalBoneOffset {
                    object,
                    name: "lid".into(),
                    offset: [0.; 3],
                },
                head * rest,
            ),
        ] {
            bridge.apply([request]);
            bridge.advance(0.);
            let actual = Mat4::from_cols_array_2d(&bridge.palette(object).unwrap()[0]);
            assert!(actual.abs_diff_eq(Mat4::from_quat(expected), 1e-5));
        }
    }

    #[test]
    fn spawn_sync_preserves_playback_and_removes_only_the_dead_instance() {
        let before = scene_with_npc(false);
        let after = scene_with_npc(true);
        let hero = before.handle("hero").unwrap();
        let npc = after.handle("npc").unwrap();
        let mut bridge = build(&before);
        bridge.advance(0.5);
        bridge.sync_spawned(&after, |_| Ok(Arc::new(walk_model())), |_| unreachable!());
        bridge.sync_spawned(&after, |_| unreachable!(), |_| unreachable!());
        bridge.advance(0.25);
        assert!((palette_x(&bridge, hero) - 1.5).abs() < 1e-4);
        assert!((palette_x(&bridge, npc) - 0.5).abs() < 1e-4);
        bridge.sync_spawned(&before, |_| unreachable!(), |_| unreachable!());
        assert!(bridge.palette(npc).is_none());
        assert!((palette_x(&bridge, hero) - 1.5).abs() < 1e-4);
    }

    /// X-компонента переноса единственной палитры.
    fn palette_x(bridge: &AnimationBridge, object: engine_scene::ObjectHandle) -> f32 {
        bridge.palette(object).expect("палитра")[0][3][0]
    }

    #[test]
    fn play_on_start_uses_the_first_model_stack_and_palette_follows_time() {
        let world = world("");
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        assert!(bridge.has_animator(hero));
        assert!(bridge.take_warnings().is_empty());
        assert!(
            palette_x(&bridge, hero).abs() < 1e-5,
            "в начале клипа — первый кадр"
        );
        assert!(bridge.advance(0.5).is_empty());
        assert!((palette_x(&bridge, hero) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn finished_non_looping_motion_is_reported_once_for_its_object() {
        let world = world("looping = false");
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        let events = bridge.advance(1.5);
        assert_eq!(
            events,
            [AnimationEvent::Finished {
                object: hero,
                motion: "Walk".to_owned(),
            }]
        );
        assert!(bridge.advance(1.0).is_empty());
    }

    #[test]
    fn scene_and_fbx_markers_merge_with_duplicate_and_invalid_reference_warnings() {
        let world = world(
            "looping = false\nmarkers = [\n  { clip = \"Walk\", name = \"same\", time = 0.25 },\n  { clip = \"Walk\", name = \"scene\", time = 0.5 },\n  { clip = \"Walk\", name = \"late\", time = 1.25 },\n  { clip = \"Missing\", name = \"unknown\", time = 0.1 },\n]",
        );
        let mut model = model_with_markers(&[("same", 0.25), ("fbx", 0.75)]);
        model.animations[0].marker_warnings = vec!["invalid FBX record".to_owned()];
        let model = Arc::new(model);
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        let warnings = bridge.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("invalid FBX record"))
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("дубликат маркера `same`"))
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("маркер `late` позже конца"))
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("неизвестный клип `Missing`"))
        );

        let events = bridge.advance(0.8);
        assert_eq!(
            events,
            [
                AnimationEvent::Marker {
                    object: world.handle("hero").unwrap(),
                    motion: "Walk".to_owned(),
                    clip: "Walk".to_owned(),
                    marker: "same".to_owned(),
                },
                AnimationEvent::Marker {
                    object: world.handle("hero").unwrap(),
                    motion: "Walk".to_owned(),
                    clip: "Walk".to_owned(),
                    marker: "scene".to_owned(),
                },
                AnimationEvent::Marker {
                    object: world.handle("hero").unwrap(),
                    motion: "Walk".to_owned(),
                    clip: "Walk".to_owned(),
                    marker: "fbx".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn file_marker_warnings_from_multiple_clips_are_reported_once_without_clip_names() {
        let scene = format!(
            "{SCENE}[[assets]]\npath = \"/clips/extra.fbx\"\n[objects.animator]\nclips = [\"/clips/extra.fbx\"]\n"
        );
        let world =
            World::from_document(&SceneDocument::parse("scene.rvescene", &scene).unwrap()).unwrap();
        let file_warnings = vec!["неизвестный стек \"Missing\"".to_owned()];
        let clips = Arc::new(vec![
            ModelAnimation {
                name: "TakeA".to_owned(),
                duration: 1.0,
                tracks: Vec::new(),
                markers: Vec::new(),
                file_marker_warnings: file_warnings.clone(),
                marker_warnings: Vec::new(),
            },
            ModelAnimation {
                name: "TakeB".to_owned(),
                duration: 1.0,
                tracks: Vec::new(),
                markers: Vec::new(),
                file_marker_warnings: file_warnings,
                marker_warnings: Vec::new(),
            },
        ]);
        let model = Arc::new(walk_model());
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(clips.clone()));

        assert_eq!(
            bridge.take_warnings(),
            ["hero: неизвестный стек \"Missing\""]
        );
    }

    #[test]
    fn marker_events_follow_scene_object_order() {
        let world = scene_with_npc(true);
        let model = Arc::new(model_with_markers(&[("start", 0.0)]));
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        let objects = bridge
            .advance(0.01)
            .into_iter()
            .map(|event| match event {
                AnimationEvent::Marker { object, .. } => object,
                AnimationEvent::Finished { .. } => panic!("looping marker motion does not finish"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            objects,
            [world.handle("hero").unwrap(), world.handle("npc").unwrap()]
        );
    }

    #[test]
    fn zero_duration_clip_warns_and_does_not_emit_its_markers() {
        let world = world("looping = true");
        let mut model = model_with_markers(&[("start", 0.0)]);
        model.animations[0].duration = 0.0;
        let model = Arc::new(model);
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        assert!(
            bridge
                .take_warnings()
                .iter()
                .any(|warning| warning.contains("нулевую длительность"))
        );
        assert!(bridge.advance(0.1).is_empty());
    }

    #[test]
    fn requests_drive_the_animator_and_stop_returns_to_rest() {
        let world = world("");
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        bridge.apply([AnimationRequest::SetSpeed {
            object: hero,
            speed: 2.0,
        }]);
        bridge.advance(0.25);
        assert!(
            (palette_x(&bridge, hero) - 1.0).abs() < 1e-4,
            "скорость 2 — 0.5 с клипа"
        );
        bridge.apply([AnimationRequest::Stop { object: hero }]);
        bridge.advance(0.0);
        assert!(
            palette_x(&bridge, hero).abs() < 1e-5,
            "остановка возвращает покой"
        );
    }

    #[test]
    fn unknown_motion_is_a_warning_and_keeps_the_state() {
        let world = world("");
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        let before = palette_x(&bridge, hero);
        bridge.apply([AnimationRequest::Play {
            object: hero,
            motion: "jump".to_owned(),
            fade: 0.0,
            looping: None,
            then: None,
        }]);
        let warnings = bridge.take_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("jump"), "{warnings:?}");
        assert_eq!(palette_x(&bridge, hero), before);
    }

    #[test]
    fn requests_for_objects_without_animator_are_ignored() {
        let world = world("");
        let mut bridge = build(&world);
        let camera = world.handle("camera").unwrap();
        bridge.apply([AnimationRequest::Stop { object: camera }]);
        assert!(bridge.take_warnings().is_empty());
        assert!(bridge.palette(camera).is_none());
    }

    #[test]
    fn requests_to_an_animator_that_did_not_build_warn_once_per_object() {
        let world = world("");
        let model = Arc::new(Model {
            lods: Vec::new(),
            skeleton: None,
            ..walk_model()
        });
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        let hero = world.handle("hero").unwrap();
        bridge.take_warnings();
        for _ in 0..2 {
            bridge.apply([AnimationRequest::Stop { object: hero }]);
        }
        let warnings = bridge.take_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("hero:"), "{warnings:?}");
    }

    #[test]
    fn model_without_skeleton_keeps_the_object_static_with_a_warning() {
        let world = world("");
        let model = Arc::new(Model {
            lods: Vec::new(),
            skeleton: None,
            ..walk_model()
        });
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        let hero = world.handle("hero").unwrap();
        assert!(bridge.palette(hero).is_none());
        let warnings = bridge.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("нет скелета")),
            "{warnings:?}"
        );
    }

    #[test]
    fn loader_errors_affect_only_their_object() {
        let world = world("");
        let mut bridge = AnimationBridge::build(
            &world,
            |_| Err("файл не найден".to_owned()),
            |_| Ok(Arc::new(Vec::new())),
        );
        let hero = world.handle("hero").unwrap();
        assert!(!bridge.has_animator(hero));
        let warnings = bridge.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("файл не найден"))
        );
    }

    #[test]
    fn repeated_request_errors_are_reported_once_until_taken() {
        let world = world("");
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        bridge.take_warnings();
        for _ in 0..3 {
            bridge.apply([AnimationRequest::Play {
                object: hero,
                motion: "Missing".to_owned(),
                fade: 0.0,
                looping: None,
                then: None,
            }]);
        }
        let warnings = bridge.take_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("Missing"), "{warnings:?}");
        bridge.apply([AnimationRequest::Play {
            object: hero,
            motion: "Missing".to_owned(),
            fade: 0.0,
            looping: None,
            then: None,
        }]);
        assert!(bridge.take_warnings().is_empty(), "повтор уже показан");
    }

    #[test]
    fn blend_tree_with_unknown_clip_is_skipped_with_a_warning() {
        let world = world(
            "\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"missing\"\nthreshold = 1.0\n",
        );
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        let warnings = bridge.take_warnings();
        assert!(
            warnings.iter().any(|warning| warning.contains("missing")),
            "{warnings:?}"
        );
        let names: Vec<&str> = bridge.animator(hero).unwrap().motion_names().collect();
        assert_eq!(names, ["Walk"]);
    }

    #[test]
    fn blend_tree_takes_precedence_over_a_clip_with_the_same_name() {
        let world = world(
            "\n[[objects.animator.blend_trees]]\nname = \"Walk\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"Walk\"\nthreshold = 1.0\n",
        );
        let mut bridge = build(&world);
        let hero = world.handle("hero").unwrap();
        let warnings = bridge.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("побеждает tree")),
            "{warnings:?}"
        );
        let names: Vec<&str> = bridge.animator(hero).unwrap().motion_names().collect();
        assert_eq!(names, ["Walk"], "имя остаётся одним движением");
    }

    /// `Walk` из [`walk_model`] и неподвижный `Idle` с костью в x = 5.
    fn matching_model() -> Model {
        let mut model = walk_model();
        let mut idle = model.animations[0].clone();
        idle.name = "Idle".to_owned();
        for key in &mut idle.tracks[0].translation {
            key.value = [5.0, 0.0, 0.0];
        }
        model.animations.push(idle);
        model
    }

    const MATCHING: &str = "default_motion = \"loco\"\n\n[[objects.animator.matching]]\nname = \"loco\"\nbones = [\"bone\"]\nblend_time = 0.0\n\n[[objects.animator.matching.clips]]\nclip = \"Walk\"\nvelocity = [2.0, 0.0, 0.0]\ntag = \"move\"\n\n[[objects.animator.matching.clips]]\nclip = \"Idle\"\ntag = \"rest\"\n";

    #[test]
    fn spawned_instances_match_distinct_goals_using_external_clips() {
        let mut world = World::from_document(
            &SceneDocument::parse(
                "scene.rvescene",
                "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
            )
            .unwrap(),
        )
        .unwrap();
        let path = engine_files::VirtualPath::parse("actor.rveprefab").unwrap();
        let text = format!(
            "[[assets]]\npath = \"/actor.fbx\"\n[[assets]]\npath = \"/clips.fbx\"\n[[objects]]\nid = \"actor\"\n[objects.mesh_renderer]\nmodel = \"/actor.fbx\"\n[objects.animator]\nclips = [\"/clips.fbx\"]\n{MATCHING}"
        );
        let template =
            engine_scene::PrefabTemplate::load(&path, &mut |_| Ok(text.clone())).unwrap();
        let mut spawn = || {
            world
                .spawn(vec![world.reserve_object()], &template, Default::default())
                .unwrap()[0]
        };
        let a = spawn();
        let b = spawn();
        let mut model = matching_model();
        let clips = Arc::new(std::mem::take(&mut model.animations));
        let mut bridge = AnimationBridge::default();
        bridge.sync_spawned(
            &world,
            |_| Ok(Arc::new(model.clone())),
            |_| Ok(clips.clone()),
        );
        bridge.apply(
            [(a, "rest"), (b, "move")].map(|(object, tag)| AnimationRequest::MatchGoal {
                object,
                velocity: [0.; 3],
                tag: tag.into(),
            }),
        );
        bridge.advance(0.1);
        assert!(bridge.take_warnings().is_empty());
        let frames = bridge.matches();
        assert_eq!(
            frames
                .iter()
                .map(|(h, frame)| (*h, frame.clip.as_str()))
                .collect::<Vec<_>>(),
            [(a, "Idle"), (b, "Walk")]
        );
        assert!((palette_x(&bridge, a) - 5.0).abs() < 1e-5);
        assert!(palette_x(&bridge, b) <= 2.0);
    }

    #[test]
    fn match_goal_requests_drive_motion_matching_and_matches_report_the_frame() {
        let world = world(MATCHING);
        let model = Arc::new(matching_model());
        let mut bridge =
            AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
        assert!(bridge.take_warnings().is_empty());
        let hero = world.handle("hero").unwrap();
        assert!(bridge.matches().is_empty(), "до продвижения кадра нет");

        let goal = |tag: &str| AnimationRequest::MatchGoal {
            object: hero,
            velocity: [0.0; 3],
            tag: tag.to_owned(),
        };
        bridge.apply([goal("rest")]);
        bridge.advance(0.05);
        let matches = bridge.matches();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].0, hero);
        assert_eq!(
            (matches[0].1.motion.as_str(), matches[0].1.clip.as_str()),
            ("loco", "Idle")
        );
        assert!((palette_x(&bridge, hero) - 5.0).abs() < 1e-5);

        bridge.apply([goal("move")]);
        bridge.advance(0.01);
        assert_eq!(bridge.matches()[0].1.clip, "Walk");
        assert!(
            palette_x(&bridge, hero) <= 2.0,
            "без смешивания поза берётся из Walk"
        );

        bridge.apply([AnimationRequest::MatchGoal {
            object: hero,
            velocity: [f32::NAN, 0.0, 0.0],
            tag: "rest".to_owned(),
        }]);
        assert!(bridge.take_warnings()[0].contains("скорость цели"));
    }

    #[test]
    fn unresolved_motion_matching_is_skipped_with_a_warning() {
        let model = Arc::new(matching_model());
        for (from, to, expected) in [
            (
                "bones = [\"bone\"]",
                "bones = [\"nope\"]",
                "кость `nope` не найдена",
            ),
            ("clip = \"Idle\"", "clip = \"Run\"", "клип `Run` не найден"),
        ] {
            let animator = MATCHING
                .replace(from, to)
                .replace("default_motion = \"loco\"", "default_motion = \"Walk\"");
            let world = world(&animator);
            let mut bridge =
                AnimationBridge::build(&world, |_| Ok(model.clone()), |_| Ok(Arc::new(Vec::new())));
            let warnings = bridge.take_warnings();
            assert!(
                warnings
                    .iter()
                    .any(|warning| warning.contains(expected) && warning.contains("`loco`")),
                "{warnings:?}"
            );
            let hero = world.handle("hero").unwrap();
            let names: Vec<&str> = bridge.animator(hero).unwrap().motion_names().collect();
            assert_eq!(names, ["Walk", "Idle"]);
        }
    }
}
