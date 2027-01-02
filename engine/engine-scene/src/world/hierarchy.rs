//! Иерархия, действующая активность, теги, слои и мировые трансформации объектов [`World`].
//!
//! Мировые геттеры и сеттеры читают состояние, пересчитанное по локальным трансформациям
//! на момент вызова, а не кэш последнего кадра. Изменения активности поддерева копятся в
//! очереди [`World::take_activity_changes`]: по ней физика и звук переключают тела и источники.

use super::{LocalPose, LocalTransform, ObjectHandle, World, WorldObject, topological_order};
use crate::document::{LAYER_COUNT, RigidBodyKind, SceneError, valid_ascii_name};
use crate::params::ComponentKind;
use crate::position::{ExactFrame, ScenePosition, local_basis, merge_axes};
use engine_core::position::WorldPosition;
use glam::{DMat3, DVec3, EulerRot, Mat4, Quat, Vec3};
use std::collections::HashSet;

/// Изменение мира, которое скрипт ставит в очередь транзакции. Применяется через
/// [`World::apply_edit`] строго в порядке записи.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectEdit {
    SetActive {
        object: ObjectHandle,
        active: bool,
    },
    SetKeepOnLoad {
        object: ObjectHandle,
        keep: bool,
    },
    SetTag {
        object: ObjectHandle,
        tag: String,
    },
    SetLayer {
        object: ObjectHandle,
        layer: u8,
    },
    SetParent {
        object: ObjectHandle,
        parent: Option<ObjectHandle>,
        keep_world: bool,
    },
    SetWorldPosition {
        object: ObjectHandle,
        position: Vec3,
    },
    SetExactWorldPosition {
        object: ObjectHandle,
        position: WorldPosition,
    },
    SetScriptWorldPosition {
        object: ObjectHandle,
        position: Vec3,
        shown: Vec3,
        exact: WorldPosition,
    },
    SetWorldRotation {
        object: ObjectHandle,
        rotation_deg: Vec3,
    },
}

impl World {
    /// Прямые потомки в порядке документа и spawn; `None`, если хендл не жив.
    pub fn children(&self, handle: ObjectHandle) -> Option<Vec<ObjectHandle>> {
        self.dense(handle)?;
        Some(
            self.objects
                .iter()
                .filter(|object| object.parent == Some(handle))
                .map(|object| object.handle)
                .collect(),
        )
    }

    /// Собственный флаг активности объекта, без учёта родителей.
    pub fn is_active(&self, handle: ObjectHandle) -> Option<bool> {
        self.object(handle).map(|object| object.active)
    }

    /// Действующая активность: объект и все его предки активны.
    pub fn active_in_hierarchy(&self, handle: ObjectHandle) -> Option<bool> {
        let index = self.dense(handle)?;
        Some(self.active_in_hierarchy_at(index))
    }

    /// Действующая активность по плотным индексам; цикл parent в мире невозможен.
    pub(crate) fn active_in_hierarchy_at(&self, index: usize) -> bool {
        let mut current = Some(index);
        while let Some(index) = current {
            if !self.objects[index].active {
                return false;
            }
            current = self.parent_index(index);
        }
        true
    }

    /// Действующая активность всех объектов по плотным индексам.
    pub(crate) fn active_flags(&self) -> Vec<bool> {
        let mut active = vec![false; self.objects.len()];
        for &index in &self.topological_order {
            active[index] = self.objects[index].active
                && self.parent_index(index).is_none_or(|parent| active[parent]);
        }
        active
    }

    /// Объекты, у которых действующая активность изменилась с последнего вызова. Мёртвые хендлы
    /// и повторы пропускаются.
    pub fn take_activity_changes(&mut self) -> Vec<ObjectHandle> {
        let changes = std::mem::take(&mut self.activity_changes);
        let mut seen = HashSet::with_capacity(changes.len());
        changes
            .into_iter()
            .filter(|&handle| self.is_alive(handle) && seen.insert(handle))
            .collect()
    }

    /// Меняет собственный флаг активности. Нельзя скрыть объект, внутри поддерева которого
    /// находится активная камера.
    pub fn set_active(&mut self, handle: ObjectHandle, active: bool) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if self.objects[index].active == active {
            return Ok(());
        }
        if !active && self.subtree(&[handle]).contains(&self.active_camera) {
            return Err(self.object_error(index, "нельзя скрыть объект с активной камерой"));
        }
        let before = self.subtree_activity(handle);
        self.objects[index].active = active;
        self.record_activity(&before);
        Ok(())
    }

    /// Меняет родителя. `keep_world` сохраняет точную мировую позицию объекта и локальные позиции
    /// всех потомков. Если базисы поворота и масштаба прежнего и нового родителя равны, локальные
    /// поворот и масштаб не меняются ни в одном бите. Иначе они пересчитываются из матрицы `f32`:
    /// округление и сдвиг, вызванный неравномерным масштабом родителя, могут сместить дальних
    /// потомков в мире.
    ///
    /// Отказывает для циклов, родителя-самого объекта, dynamic rigid body и character controller
    /// (они остаются корнями), сохраняемого объекта (`keep_on_load` только у корней) и для переноса
    /// активной камеры под неактивного родителя.
    pub fn set_parent(
        &mut self,
        handle: ObjectHandle,
        parent: Option<ObjectHandle>,
        keep_world: bool,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let parent_index = match parent {
            Some(parent) => Some(self.live_index_or_error(parent)?),
            None => None,
        };
        if self.objects[index].parent == parent {
            return Ok(());
        }
        self.reject_static(index)?;
        if let Some(parent_index) = parent_index {
            if self.objects[index].keep_on_load {
                return Err(self.object_error(index, "keep_on_load is only valid on a root object"));
            }
            let mut cursor = Some(parent_index);
            while let Some(current) = cursor {
                if current == index {
                    return Err(self.object_error(index, "обнаружен цикл в иерархии parent"));
                }
                cursor = self.parent_index(current);
            }
            let object = &self.objects[index];
            let dynamic = object
                .rigid_body
                .as_ref()
                .is_some_and(|body| matches!(body.kind, RigidBodyKind::Dynamic));
            if dynamic || object.character_controller.is_some() {
                return Err(self.object_error(
                    index,
                    "dynamic rigid_body и character_controller остаются корневыми объектами",
                ));
            }
        }
        crate::animation::validate_pose_parent(
            &self.source_label,
            &self.objects[index].id,
            self.objects[index].animator.as_ref(),
            parent.and_then(|handle| self.animator(handle)),
        )?;
        let parent_active = parent_index.is_none_or(|parent| self.active_in_hierarchy_at(parent));
        let effective_active = self.objects[index].active && parent_active;
        if !effective_active && self.subtree(&[handle]).contains(&self.active_camera) {
            return Err(self.object_error(index, "нельзя скрыть объект с активной камерой"));
        }

        let pose = if keep_world {
            Some(self.pose_under_parent(index, parent_index)?)
        } else {
            None
        };

        let mut parents = self
            .objects
            .iter()
            .map(|object| object.parent.and_then(|parent| self.dense(parent)))
            .collect::<Vec<_>>();
        parents[index] = parent_index;
        let ids = self
            .objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<Vec<_>>();
        let order = topological_order(&parents, &ids, &self.source_label)?;

        let before = self.subtree_activity(handle);
        self.objects[index].parent = parent;
        if let Some(pose) = pose {
            self.write_pose(index, pose);
        }
        self.topological_order = order;
        self.exact_caches[index].forget_basis();
        self.mark_dirty(index);
        self.recalculate_world_matrices();
        self.record_activity(&before);
        Ok(())
    }

    /// Локальная поза, сохраняющая мировую позу объекта под родителем `parent`.
    fn pose_under_parent(
        &self,
        index: usize,
        parent: Option<usize>,
    ) -> Result<LocalPose, SceneError> {
        let parent_matrix = parent.map_or(Mat4::IDENTITY, |parent| self.fresh_world_matrix(parent));
        let inverse = parent_matrix.inverse();
        if !inverse.is_finite() {
            return Err(self.object_error(index, "мировая матрица родителя вырождена"));
        }
        let old_parent = self
            .parent_index(index)
            .map(|old| self.fresh_exact_frame(old));
        let new_parent = parent.map(|new| self.fresh_exact_frame(new));
        let basis = |frame: &Option<ExactFrame>| frame.map_or(DMat3::IDENTITY, |f| f.basis);
        let same_basis = basis(&old_parent) == basis(&new_parent);
        let current = self.pose_at(index);
        if same_basis {
            let origin = ExactFrame::origin();
            let shift = new_parent
                .unwrap_or(origin)
                .relative_to(&old_parent.unwrap_or(origin));
            if shift == Some(DVec3::ZERO) {
                return Ok(current);
            }
        }

        let mut local = local_from_matrix(inverse * self.fresh_world_matrix(index));
        if same_basis {
            local.rotation_deg = current.transform.rotation_deg;
            local.scale = current.transform.scale;
        }
        if !transform_is_finite(local) {
            return Err(self.object_error(index, "мировая поза объекта не переносится в локальную"));
        }
        let object = self.fresh_exact_frame(index);
        let known = object.position().is_some()
            && new_parent.is_none_or(|parent| parent.position().is_some());
        let position = match object.local_position(new_parent.as_ref()) {
            Some(position) => position.into(),
            None if known => {
                return Err(self.object_error(
                    index,
                    "локальная позиция объекта вне диапазона точных координат",
                ));
            }
            // Позиция f32 вне диапазона точных координат переносится прежним расчётом.
            None => local.position.into(),
        };
        Ok(current.with_transform(local).with_position(position))
    }

    /// Точная локальная позиция; `None`, если хендл не жив или `f32` вне диапазона точных
    /// координат.
    pub fn exact_local_position(&self, handle: ObjectHandle) -> Option<WorldPosition> {
        self.object(handle)?.exact_position.exact()
    }

    /// Точная мировая позиция из кеша, как [`World::world_matrix`]. От переноса матрицы `f32`
    /// она может отличаться. `None`, если хендл не жив или позиция не вычислима.
    pub fn exact_world_position(&self, handle: ObjectHandle) -> Option<WorldPosition> {
        self.exact_caches[self.dense(handle)?].position()
    }

    /// Точная мировая позиция по текущим локальным трансформациям, без ожидания пересчёта кеша.
    pub fn current_exact_world_position(&self, handle: ObjectHandle) -> Option<WorldPosition> {
        self.fresh_exact_frame(self.dense(handle)?).position()
    }

    /// Мировая позиция и линейная часть преобразования без переноса f32.
    pub fn current_exact_frame(&self, handle: ObjectHandle) -> Option<(WorldPosition, DMat3)> {
        let frame = self.fresh_exact_frame(self.dense(handle)?);
        Some((frame.position()?, frame.basis))
    }

    /// Явно задаёт точную локальную позицию, даже если её `f32` совпадает с текущим. Отказывает,
    /// если мировая позиция объекта после этого не вычислима; мир при отказе не меняется.
    pub fn set_exact_local_position(
        &mut self,
        handle: ObjectHandle,
        position: WorldPosition,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.reject_static(index)?;
        let local = self.checked_exact_position(index, position)?;
        self.write_pose(index, self.pose_at(index).with_position(local));
        Ok(())
    }

    /// Явно задаёт точную мировую позицию, пересчитывая локальную через точный базис родителя.
    /// Мир при отказе не меняется.
    pub fn set_exact_world_position(
        &mut self,
        handle: ObjectHandle,
        position: WorldPosition,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let local = self.exact_local_for_world(index, position)?;
        self.write_pose(index, self.pose_at(index).with_position(local));
        Ok(())
    }

    pub fn check_exact_world_position(
        &self,
        handle: ObjectHandle,
        position: WorldPosition,
    ) -> Result<(), SceneError> {
        self.exact_local_for_world(self.live_index_or_error(handle)?, position)
            .map(|_| ())
    }

    fn exact_local_for_world(
        &self,
        index: usize,
        position: WorldPosition,
    ) -> Result<ScenePosition, SceneError> {
        self.reject_static(index)?;
        let parent = self.parent_index(index).map(|p| self.fresh_exact_frame(p));
        let local = ExactFrame::at(position)
            .local_position(parent.as_ref())
            .ok_or_else(|| {
                self.object_error(index, "мировая позиция не переносится в систему родителя")
            })?;
        self.checked_exact_position(index, local)
    }

    fn checked_exact_position(
        &self,
        index: usize,
        position: WorldPosition,
    ) -> Result<ScenePosition, SceneError> {
        let parent = self.parent_index(index).map(|p| self.fresh_exact_frame(p));
        let position = ScenePosition::from(position);
        if ExactFrame::new(parent.as_ref(), position, DMat3::IDENTITY)
            .position()
            .is_none()
        {
            return Err(self.object_error(index, "точная мировая позиция объекта не вычислима"));
        }
        Ok(position)
    }

    /// Ставит мировую позицию, пересчитывая локальную относительно родителя. Ось, которая не
    /// отличается от [`World::world_position`], сохраняет точное мировое значение.
    pub fn set_world_position(
        &mut self,
        handle: ObjectHandle,
        position: Vec3,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let position = self.local_position_for_world(index, position, None)?;
        let pose = self.pose_at(index).with_position(position);
        self.write_pose(index, pose);
        Ok(())
    }

    /// Проверяет, что [`World::set_world_position`] примет эту позицию, и не меняет мир.
    pub fn check_world_position(
        &self,
        handle: ObjectHandle,
        position: Vec3,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.local_position_for_world(index, position, None)
            .map(|_| ())
    }

    fn local_position_for_world(
        &self,
        index: usize,
        position: Vec3,
        staged: Option<(Vec3, WorldPosition)>,
    ) -> Result<ScenePosition, SceneError> {
        self.reject_static(index)?;
        if !position.is_finite() {
            return Err(self.object_error(index, "мировая позиция должна быть конечной"));
        }
        let parent_matrix = self
            .parent_index(index)
            .map_or(Mat4::IDENTITY, |parent| self.fresh_world_matrix(parent));
        let inverse = parent_matrix.inverse();
        if !inverse.is_finite() {
            return Err(self.object_error(index, "мировая матрица родителя вырождена"));
        }
        let local = inverse.transform_point3(position);
        if !local.is_finite() {
            return Err(self.object_error(index, "локальная позиция объекта не конечна"));
        }
        let shown = self.fresh_world_matrix(index).w_axis.truncate().to_array();
        let next = position.to_array();
        let current = self.fresh_exact_frame(index).position();
        // Скрипт видел подтверждённый мир до любых записей этого вызова.
        // Совпавшие с ним оси имеют приоритет над текущим положением.
        if let Some((before, original)) = staged
            && let Some(current) = current
        {
            let mut target = current.parts();
            let old = original.parts();
            let mut preserve = shown;
            for axis in 0..3 {
                if before[axis].to_bits() == next[axis].to_bits() {
                    target.0[axis] = old.0[axis];
                    target.1[axis] = old.1[axis];
                    preserve[axis] = next[axis];
                }
            }
            if let Some(target) = WorldPosition::from_parts(target.0, target.1)
                .and_then(|p| merge_axes(p, preserve, next))
            {
                if target == current {
                    return Ok(self.objects[index].exact_position);
                }
                let parent = self.parent_index(index).map(|p| self.fresh_exact_frame(p));
                return Ok(ExactFrame::at(target)
                    .local_position(parent.as_ref())
                    .map_or_else(|| local.into(), ScenePosition::from));
            }
        }
        if shown.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(self.objects[index].exact_position);
        }
        let parent = self.parent_index(index).map(|p| self.fresh_exact_frame(p));
        let exact = current
            .and_then(|current| merge_axes(current, shown, next))
            .and_then(|target| ExactFrame::at(target).local_position(parent.as_ref()));
        // Вне диапазона точных координат остаётся прежний расчёт f32.
        Ok(exact.map_or_else(|| local.into(), ScenePosition::from))
    }

    /// Мировая матрица по текущим локальным трансформациям. В отличие от [`World::world_matrix`] не
    /// ждёт пересчёта кеша.
    pub fn current_world_matrix(&self, handle: ObjectHandle) -> Option<Mat4> {
        Some(self.fresh_world_matrix(self.dense(handle)?))
    }

    /// Мировая позиция по текущим локальным трансформациям.
    pub fn world_position(&self, handle: ObjectHandle) -> Option<Vec3> {
        let index = self.dense(handle)?;
        Some(self.fresh_world_matrix(index).w_axis.truncate())
    }

    /// Ставит мировой поворот (углы Эйлера YXZ в градусах), пересчитывая локальный относительно родителя.
    pub fn set_world_rotation(
        &mut self,
        handle: ObjectHandle,
        rotation_deg: Vec3,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.objects[index].transform.rotation_deg =
            self.local_rotation_for_world(index, rotation_deg)?;
        self.mark_dirty(index);
        Ok(())
    }

    /// Проверяет, что [`World::set_world_rotation`] примет этот поворот, и не меняет мир.
    pub fn check_world_rotation(
        &self,
        handle: ObjectHandle,
        rotation_deg: Vec3,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.local_rotation_for_world(index, rotation_deg)
            .map(|_| ())
    }

    fn local_rotation_for_world(
        &self,
        index: usize,
        rotation_deg: Vec3,
    ) -> Result<Vec3, SceneError> {
        self.reject_static(index)?;
        if !rotation_deg.is_finite() {
            return Err(self.object_error(index, "мировой поворот должен быть конечным"));
        }
        let parent_rotation = self
            .parent_index(index)
            .map_or(Quat::IDENTITY, |parent| self.fresh_world_rotation(parent));
        let local = (parent_rotation.inverse() * quat_from_yxz_degrees(rotation_deg)).normalize();
        let rotation_deg = yxz_degrees_from_quat(local);
        if !rotation_deg.is_finite() {
            return Err(self.object_error(index, "локальный поворот объекта не конечен"));
        }
        Ok(rotation_deg)
    }

    /// Мировой поворот в градусах по текущим локальным трансформациям.
    pub fn world_rotation_deg(&self, handle: ObjectHandle) -> Option<Vec3> {
        let index = self.dense(handle)?;
        Some(yxz_degrees_from_quat(self.fresh_world_rotation(index)))
    }

    /// Применяет одно изменение; при ошибке мир не меняется.
    pub fn apply_edit(&mut self, edit: &ObjectEdit) -> Result<(), SceneError> {
        match edit {
            ObjectEdit::SetActive { object, active } => self.set_active(*object, *active),
            ObjectEdit::SetKeepOnLoad { object, keep } => {
                let index = self.live_index_or_error(*object)?;
                if self.objects[index].parent.is_some() && *keep {
                    return Err(SceneError::new(
                        &self.source_label,
                        Some(&self.objects[index].id),
                        "keep_on_load is only valid on a root object",
                    ));
                }
                self.objects[index].keep_on_load = *keep;
                Ok(())
            }
            ObjectEdit::SetTag { object, tag } => self.set_tag(*object, tag.clone()),
            ObjectEdit::SetLayer { object, layer } => self.set_layer(*object, *layer),
            ObjectEdit::SetParent {
                object,
                parent,
                keep_world,
            } => self.set_parent(*object, *parent, *keep_world),
            ObjectEdit::SetWorldPosition { object, position } => {
                self.set_world_position(*object, *position)
            }
            ObjectEdit::SetExactWorldPosition { object, position } => {
                self.set_exact_world_position(*object, *position)
            }
            ObjectEdit::SetScriptWorldPosition {
                object,
                position,
                shown,
                exact,
            } => {
                let index = self.live_index_or_error(*object)?;
                let local =
                    self.local_position_for_world(index, *position, Some((*shown, *exact)))?;
                self.write_pose(index, self.pose_at(index).with_position(local));
                Ok(())
            }
            ObjectEdit::SetWorldRotation {
                object,
                rotation_deg,
            } => self.set_world_rotation(*object, *rotation_deg),
        }
    }

    /// Первый объект с таким отображаемым именем (`name`, а без него `id`); неактивные тоже ищутся.
    pub fn find_by_name(&self, name: &str) -> Option<ObjectHandle> {
        self.objects
            .iter()
            .find(|object| object.name == name)
            .map(|object| object.handle)
    }

    /// Все живые объекты с таким отображаемым именем в порядке документа и spawn.
    pub fn find_all_by_name(&self, name: &str) -> Vec<ObjectHandle> {
        self.objects
            .iter()
            .filter(|object| object.name == name)
            .map(|object| object.handle)
            .collect()
    }

    /// Первый объект с тегом; пустой тег ничего не находит.
    pub fn find_with_tag(&self, tag: &str) -> Option<ObjectHandle> {
        if tag.is_empty() {
            return None;
        }
        self.objects
            .iter()
            .find(|object| object.tag == tag)
            .map(|object| object.handle)
    }

    /// Все живые объекты с тегом; пустой тег ничего не находит.
    pub fn find_all_with_tag(&self, tag: &str) -> Vec<ObjectHandle> {
        if tag.is_empty() {
            return Vec::new();
        }
        self.objects
            .iter()
            .filter(|object| object.tag == tag)
            .map(|object| object.handle)
            .collect()
    }

    /// Тег объекта; пустая строка означает отсутствие тега.
    pub fn tag(&self, handle: ObjectHandle) -> Option<&str> {
        self.object(handle).map(|object| object.tag.as_str())
    }

    /// Ставит тег `[A-Za-z0-9_-]{1,64}` или пустую строку для его снятия.
    pub fn set_tag(&mut self, handle: ObjectHandle, tag: String) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if !tag.is_empty() && !valid_ascii_name(&tag, true) {
            return Err(self.object_error(index, "tag должен соответствовать [A-Za-z0-9_-]{1,64}"));
        }
        self.objects[index].tag = tag;
        Ok(())
    }

    /// Слой объекта `0..32`.
    pub fn layer(&self, handle: ObjectHandle) -> Option<u8> {
        self.object(handle).map(|object| object.layer)
    }

    pub fn set_layer(&mut self, handle: ObjectHandle, layer: u8) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if layer >= LAYER_COUNT {
            return Err(self.object_error(
                index,
                format!("layer должен быть в диапазоне 0..{LAYER_COUNT}"),
            ));
        }
        self.objects[index].layer = layer;
        Ok(())
    }

    /// Есть ли у объекта компонент; `None`, если хендл не жив.
    pub fn has_component(&self, handle: ObjectHandle, kind: &ComponentKind) -> Option<bool> {
        self.object(handle)
            .map(|object| component_present(object, kind))
    }

    fn subtree_activity(&self, root: ObjectHandle) -> Vec<(ObjectHandle, bool)> {
        self.subtree(&[root])
            .into_iter()
            .filter_map(|handle| Some((handle, self.active_in_hierarchy(handle)?)))
            .collect()
    }

    /// Записывает объекты, у которых действующая активность отличается от `before`, и рвёт их
    /// следы: скрытие и показ между шагами следа иначе остались бы незамеченными.
    fn record_activity(&mut self, before: &[(ObjectHandle, bool)]) {
        for &(handle, was_active) in before {
            if self.active_in_hierarchy(handle) != Some(was_active) {
                self.activity_changes.push(handle);
                if let Some(index) = self.dense(handle) {
                    self.objects[index].trail.break_section();
                }
            }
        }
    }

    /// Мировая матрица по текущим локальным трансформациям, без кэша.
    fn fresh_world_matrix(&self, index: usize) -> Mat4 {
        let local = self.objects[index].transform.matrix();
        match self.parent_index(index) {
            Some(parent) => self.fresh_world_matrix(parent) * local,
            None => local,
        }
    }

    /// Точное положение по текущим локальным трансформациям, без кэша.
    fn fresh_exact_frame(&self, index: usize) -> ExactFrame {
        let object = &self.objects[index];
        let parent = self.parent_index(index).map(|p| self.fresh_exact_frame(p));
        ExactFrame::new(
            parent.as_ref(),
            object.exact_position,
            local_basis(object.transform.rotation_deg, object.transform.scale),
        )
    }

    fn fresh_world_rotation(&self, index: usize) -> Quat {
        let local = quat_from_yxz_degrees(self.objects[index].transform.rotation_deg);
        match self.parent_index(index) {
            Some(parent) => (self.fresh_world_rotation(parent) * local).normalize(),
            None => local,
        }
    }

    fn object_error(&self, index: usize, message: impl Into<String>) -> SceneError {
        SceneError::new(&self.source_label, Some(&self.objects[index].id), message)
    }
}

fn component_present(object: &WorldObject, kind: &ComponentKind) -> bool {
    match kind {
        ComponentKind::Transform => true,
        ComponentKind::Camera => object.camera.is_some(),
        ComponentKind::MeshRenderer => object.mesh_renderer.is_some(),
        ComponentKind::LodGroup => object.lod_group.is_some(),
        ComponentKind::DirectionalLight => object.directional_light.is_some(),
        ComponentKind::PointLight => object.point_light.is_some(),
        ComponentKind::SpotLight => object.spot_light.is_some(),
        ComponentKind::Projector => object.projector.is_some(),
        ComponentKind::Environment => object.environment.is_some(),
        ComponentKind::Collider => object.collider.is_some(),
        ComponentKind::RigidBody => object.rigid_body.is_some(),
        ComponentKind::Joint => object.joint.is_some(),
        ComponentKind::CharacterController => object.character_controller.is_some(),
        ComponentKind::PlayerController => object.player_controller.is_some(),
        ComponentKind::NpcController => object.npc_controller.is_some(),
        ComponentKind::Vision => object.vision.is_some(),
        ComponentKind::Hearing => object.hearing.is_some(),
        ComponentKind::AudioSource => object.audio_source.is_some(),
        ComponentKind::AudioZone => object.audio_zone.is_some(),
        ComponentKind::AcousticShape => object.acoustic_shape.is_some(),
        ComponentKind::AcousticProbes => object.acoustic_probes.is_some(),
        ComponentKind::Spline => object.spline.is_some(),
        ComponentKind::SplineMesh => object.spline_mesh.is_some(),
        ComponentKind::TrailRenderer => object.trail_renderer.is_some(),
        ComponentKind::Animator => object.animator.is_some(),
        ComponentKind::ParticleEmitter => object.particle_emitter.is_some(),
        ComponentKind::VolumetricFog => object.volumetric_fog.is_some(),
        ComponentKind::ReflectionProbe => object.reflection_probe.is_some(),
        ComponentKind::NetworkIdentity => object.network_identity.is_some(),
        ComponentKind::NetworkTransform => object.network_transform.is_some(),
        ComponentKind::UiCanvas => object.ui_canvas.is_some(),
        ComponentKind::Script(path) => object
            .lite_scripts
            .iter()
            .any(|script| script.path.as_str() == path.as_str()),
    }
}

fn transform_is_finite(transform: LocalTransform) -> bool {
    transform.position.is_finite()
        && transform.rotation_deg.is_finite()
        && transform.scale.is_finite()
}

/// Локальная трансформация из матрицы `T · R · S`; углы в градусах YXZ, как у `set_root_pose`.
fn local_from_matrix(matrix: Mat4) -> LocalTransform {
    let (scale, rotation, position) = matrix.to_scale_rotation_translation();
    LocalTransform {
        position,
        rotation_deg: yxz_degrees_from_quat(rotation),
        scale,
    }
}

/// Углы Эйлера YXZ в градусах (как `LocalTransform::rotation_deg`) → единичный кватернион.
pub fn quat_from_yxz_degrees(rotation_deg: Vec3) -> Quat {
    let rotation = rotation_deg * (std::f32::consts::PI / 180.0);
    Quat::from_euler(EulerRot::YXZ, rotation.y, rotation.x, rotation.z).normalize()
}

/// Кватернион → углы Эйлера YXZ в градусах. Углы не сохраняются: 190° может стать −170°.
pub fn yxz_degrees_from_quat(rotation: Quat) -> Vec3 {
    let (yaw, pitch, roll) = rotation.normalize().to_euler(EulerRot::YXZ);
    Vec3::new(pitch, yaw, roll) * (180.0 / std::f32::consts::PI)
}
