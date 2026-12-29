//! Одна запись локомоции за кадр между последним callback и продвижением анимации.
use super::*;
use crate::npc::{NpcCommand, NpcState};
use crate::perception::{Noise, PerceptionEvent};
use crate::transaction::characters::{
    CharacterCommand, CharacterData, CharacterEvent, CharacterMotor, Request, local_motor,
};
use engine_locomotion::{
    Frame, Intent, Locomotion,
    pose::{Face, Pose},
};
use engine_scene::{CharacterControllerComponent, LocomotionSettings, PlayerCameraMode};
use glam::{DVec3, Vec3};

#[cfg(test)]
mod tests;
mod view;

#[derive(Default)]
pub(super) struct Characters {
    object_stamp: Option<(usize, Option<ObjectHandle>)>,
    handles: Vec<ObjectHandle>,
    sensors: bool,
    bodies: HashMap<ObjectHandle, Body>,
    npcs: HashMap<ObjectHandle, NpcState>,
    players: HashMap<ObjectHandle, view::View>,
    controlled: Option<ObjectHandle>,
    overflow_reported: bool,
    pub(super) animation: Vec<AnimationRequest>,
    pub(super) fresh_input: bool,
}

struct Body {
    standing: CharacterControllerComponent,
    motor: Locomotion,
    pose: Pose,
    pose_origin: Option<engine_physics::ExactPosition>,
    control: Control,
}

#[derive(Default)]
struct Control {
    movement: Option<Vec3>,
    run: bool,
    crouch: bool,
    jump: bool,
    look: Option<Look>,
    face: Face,
}

enum Look {
    Point(Vec3),
    Object(ObjectHandle),
}

impl Control {
    fn command(&mut self, command: CharacterCommand, motor: &mut Locomotion) {
        match command {
            CharacterCommand::Move(direction) => self.movement = Some(direction.with_y(0.0)),
            CharacterCommand::Run(run) => self.run = run,
            CharacterCommand::Crouch(crouch) => self.crouch = crouch,
            CharacterCommand::Jump => self.jump = true,
            CharacterCommand::Stop => {
                motor.cancel_windup();
                self.movement = Some(Vec3::ZERO);
                self.jump = false;
                self.run = false;
            }
            CharacterCommand::LookAt(point) => self.look = Some(Look::Point(point)),
            CharacterCommand::LookAtObject(target) => self.look = Some(Look::Object(target)),
            CharacterCommand::ClearLook => self.look = None,
            CharacterCommand::Face(face) => self.face = face,
            _ => unreachable!("role-specific command"),
        }
    }
}

impl ScriptHost {
    pub(super) fn reset_characters(&mut self, world: &World, queued_before_teardown: usize) {
        let mut queue = std::mem::take(&mut self.transaction.characters).queue;
        if self.destroyed {
            if self.characters.controlled.is_some() {
                self.cursor = ScriptCursor::default();
            }
            self.characters = Characters::default();
            return;
        }
        // cancel_requests_of уже освободил резервы удалённых владельцев.
        // Сохраняем порядок команд для ещё загружающихся префабов.
        queue.truncate(queued_before_teardown);
        queue.retain(|request| match request {
            Request::Command(h, command) => {
                world.is_reserved(*h)
                    && command
                        .target()
                        .is_none_or(|t| world.is_alive(t) || world.is_reserved(t))
            }
            Request::Noise(_) => false,
        });
        self.transaction.characters.queue = queue;
        self.characters.invalidate_objects();
        self.characters.npcs.clear();
        self.characters.players.clear();
        self.sync_player_control(world, true);
        self.characters.animation.clear();
        self.characters.bodies.retain(|&handle, body| {
            if !world.is_alive(handle) {
                return false;
            }
            body.pose.clear(&mut self.characters.animation);
            body.motor
                .suspend(world.local_transform(handle).unwrap().rotation_deg.y);
            body.control = Control::default();
            true
        });
    }

    // При загрузке назначаем курсор до on_start. Дальше не перезаписываем
    // настройки скриптов и Esc, пока не сменился управляемый игрок.
    pub(super) fn sync_player_control(&mut self, world: &World, loading: bool) {
        let player = world.object(world.active_camera()).and_then(|camera| {
            let parent = camera.parent?;
            let player = world.object(parent)?.player_controller.as_deref()?;
            (player.camera == camera.id).then_some(parent)
        });
        let controlled = player.filter(|&parent| {
            let net = self.net.borrow();
            world.active_in_hierarchy(world.active_camera()) == Some(true)
                && local_motor(world, &net, parent)
                && net.mode() != NetMode::Server
                && net
                    .object(parent)
                    .and_then(|state| state.owner)
                    .is_none_or(|owner| Some(owner) == net.local_peer())
        });
        if self.characters.controlled != controlled || (loading && player.is_some()) {
            self.cursor = if player.is_some() && controlled.is_none() {
                ScriptCursor::default()
            } else {
                world.active_camera_cursor().into()
            };
            self.characters.controlled = controlled;
        }
    }

    pub(super) fn update_characters(&mut self, world: &mut World, dt: f32) {
        self.sync_player_control(world, false);
        self.transaction.characters.events.clear();
        if !dt.is_finite() || dt <= 0.0 {
            self.characters.fresh_input = false;
            return;
        }
        let mut characters = std::mem::take(&mut self.characters);
        characters.tick(self, world, dt);
        self.characters = characters;
    }

    fn move_native(
        &mut self,
        world: &mut World,
        handle: ObjectHandle,
        motor: &mut Locomotion,
        settings: &LocomotionSettings,
        intent: Intent,
        dt: f32,
    ) -> Result<Frame, String> {
        let binding = self.physics.borrow().binding(handle)?;
        let scale = world.local_transform(handle).unwrap().scale;
        self.transaction.begin(ScriptTransactionInit {
            world,
            self_object: Some(handle),
            source: &self.scene_name,
            writable: true,
            actions: self.actions.frame(),
            queued_messages: (self.queued_messages.len(), self.queued_bytes),
            queued_audio: self.audio_requests.len(),
            queued_animation: self.animation_requests.len(),
            queued_rumble: self.rumble_requests.len(),
            queued_net: self.net_requests.len(),
            physics: self.physics.clone(),
            physics_phase_dt: Some(dt),
            net: self.net.clone(),
            lifecycle: self.lifecycle.clone(),
            lifecycle_writes: false,
            instance_serial: 0,
            instance_enabled: true,
            cursor: self.cursor,
        });
        let mut next = *motor;
        let frame = match next.tick(
            settings,
            intent,
            dt,
            &mut CharacterMotor {
                tx: &mut self.transaction,
                object: handle,
                body: binding.body,
                scale,
            },
        ) {
            Ok(frame) => frame,
            Err(message) => {
                self.transaction.discard();
                return Err(message);
            }
        };
        let mut transform = self.transaction.local_transform(handle).unwrap();
        transform.rotation = [0.0, frame.yaw_deg, 0.0];
        self.transaction.set_local_transform(handle, transform);
        self.transaction.commit(
            world,
            &mut self.queued_messages,
            &mut self.queued_bytes,
            &self.events,
            &mut self.audio_requests,
            &mut self.animation_requests,
            &mut self.net_requests,
            &mut self.rumble_requests,
            &mut self.particle_requests,
        )?;
        *motor = next;
        Ok(frame)
    }
}

impl CharacterData {
    fn publish(&mut self, handle: ObjectHandle, event: CharacterEvent) {
        self.events.entry(handle).or_default().push(event);
    }

    fn commands(
        &mut self,
        world: &World,
        physics: &PhysicsScriptState,
        overflow: &mut bool,
    ) -> HashMap<ObjectHandle, Vec<CharacterCommand>> {
        let mut commands = HashMap::<_, Vec<_>>::new();
        for request in std::mem::take(&mut self.queue) {
            match request {
                Request::Noise(mut noise) => {
                    if let Some(source) = noise.source {
                        if world.is_reserved(source) {
                            self.queue.push(Request::Noise(noise));
                            continue;
                        }
                        let Some(position) = world.world_point(source) else {
                            continue;
                        };
                        noise.position = DVec3::from_array(position.to_meters());
                    }
                    *overflow |= !self.perception.emit(noise);
                }
                Request::Command(handle, command) => {
                    if world.is_reserved(handle) {
                        self.queue.push(Request::Command(handle, command));
                        continue;
                    }
                    let Some(object) = world.object(handle).filter(|o| command.accepts(o)) else {
                        continue;
                    };
                    match command {
                        CharacterCommand::Watch(target) if !world.is_reserved(target) => {
                            *overflow |= !self.perception.watch(handle, target);
                        }
                        CharacterCommand::Unwatch(target) => {
                            self.queue.retain(|r| !matches!(r, Request::Command(h, CharacterCommand::Watch(t)) if *h==handle && *t==target));
                            self.perception.unwatch(handle, target);
                        }
                        _ if matches!(command, CharacterCommand::Watch(_))
                            || (object.character_controller.is_some()
                                && physics.optional_binding(handle).is_none()
                                && world.active_in_hierarchy(handle) == Some(true)) =>
                        {
                            self.queue.push(Request::Command(handle, command));
                        }
                        _ => commands.entry(handle).or_default().push(command),
                    }
                }
            }
        }
        commands
    }

    fn sense(&mut self, world: &World, physics: &PhysicsScriptState, dt: f32) {
        self.perception.tick(world, physics, dt, |handle| {
            self.frames
                .get(&handle)
                .map_or((Vec3::ZERO, 0.0), |f| (f.velocity, f.crouch))
        });
        for event in self.perception.take_events() {
            let handle = match event {
                PerceptionEvent::Appeared { observer, .. }
                | PerceptionEvent::Lost { observer, .. } => observer,
                PerceptionEvent::Heard { listener, .. } => listener,
            };
            self.publish(handle, CharacterEvent::Perception(event));
        }
    }
}

impl Characters {
    pub(super) fn invalidate_objects(&mut self) {
        self.object_stamp = None;
    }

    // Роли и датчики заданы документом. Перестройка нужна только при смене
    // состава мира, в том числе после spawn и despawn с тем же количеством объектов.
    fn refresh_objects(&mut self, world: &World) {
        // World::spawn добавляет в конец. Поколение последнего объекта меняется
        // и при замене поддерева в обход ScriptHost с тем же количеством объектов.
        let stamp = (
            world.objects().len(),
            world.objects().last().map(|o| o.handle),
        );
        if self.object_stamp == Some(stamp) {
            return;
        }
        self.handles.clear();
        self.sensors = false;
        for object in world.objects() {
            if object.player_controller.is_some() || object.npc_controller.is_some() {
                self.handles.push(object.handle);
            }
            self.sensors |= object.vision.is_some() || object.hearing.is_some();
        }
        self.object_stamp = Some(stamp);
        self.bodies.retain(|&h, _| world.is_alive(h));
        self.npcs.retain(|&h, _| world.is_alive(h));
        self.players.retain(|&h, _| world.is_alive(h));
    }

    fn tick(&mut self, host: &mut ScriptHost, world: &mut World, dt: f32) {
        self.refresh_objects(world);
        let fresh = std::mem::take(&mut self.fresh_input);
        let data = &mut host.transaction.characters;
        data.frames.clear();
        data.statuses.clear();
        if self.handles.is_empty() && !self.sensors && data.queue.is_empty() {
            data.perception = Default::default();
            return;
        }
        world.recalculate_world_matrices();
        let input = host.player_input();
        let controlled = self.controlled;
        let data = &mut host.transaction.characters;
        let mut overflow = false;
        let mut commands = data.commands(world, &host.physics.borrow(), &mut overflow);
        let graph = host.transaction.navigation();
        for &h in &self.handles {
            let Some(object) = world.object(h) else {
                continue;
            };
            if world.active_in_hierarchy(h) != Some(true)
                || !local_motor(world, &host.net.borrow(), h)
                || host.physics.borrow().optional_binding(h).is_none()
            {
                self.npcs.remove(&h);
                self.players.remove(&h);
                if let Some(body) = self.bodies.get_mut(&h) {
                    body.control = Control::default();
                    body.motor.suspend(object.transform.rotation_deg.y);
                    body.pose.clear(&mut self.animation);
                }
                continue;
            }
            let mut first_step = false;
            let body = self.bodies.entry(h).or_insert_with(|| {
                first_step = true;
                let standing = object.character_controller.unwrap();
                Body {
                    standing,
                    motor: Locomotion::new(
                        standing,
                        object.transform.rotation_deg.y,
                        host.physics.borrow().grounded(h),
                    ),
                    pose: Pose::default(),
                    pose_origin: None,
                    control: Control::default(),
                }
            });
            let control = &mut body.control;
            let mut direction = Vec3::ZERO;
            let mut yaw = body.motor.yaw_deg();
            let mut run = false;
            let settings;
            if let Some(npc) = &object.npc_controller {
                settings = npc.locomotion;
                let nav = self.npcs.entry(h).or_default();
                for command in commands.remove(&h).unwrap_or_default() {
                    let next = match command {
                        CharacterCommand::Navigate(next) => {
                            control.movement = None;
                            next
                        }
                        CharacterCommand::Move(_) | CharacterCommand::Stop => {
                            control.command(command, &mut body.motor);
                            NpcCommand::Stop
                        }
                        _ => {
                            control.command(command, &mut body.motor);
                            continue;
                        }
                    };
                    if let Ok(Some(event)) = nav.replace(next) {
                        host.transaction
                            .characters
                            .publish(h, CharacterEvent::Navigation(event));
                    }
                }
                let waiting =
                    matches!(nav.command(), Some(NpcCommand::Chase(t)) if world.is_reserved(*t));
                if !waiting {
                    let step = nav.tick(world, &host.physics.borrow(), graph.as_ref(), h, dt);
                    direction = step.direction;
                    if let Some(event) = step.event {
                        host.transaction
                            .characters
                            .publish(h, CharacterEvent::Navigation(event));
                    }
                }
                host.transaction.characters.statuses.insert(h, nav.status());
                direction = control.movement.unwrap_or(direction);
                if direction.length_squared() > 0.0 {
                    yaw = (-direction.x).atan2(-direction.z).to_degrees();
                }
            } else {
                let player = object.player_controller.as_ref().unwrap();
                settings = player.locomotion;
                let view = self
                    .players
                    .entry(h)
                    .or_insert_with(|| view::View::new(yaw, player.initial_pitch_deg));
                let mut mode = player.mode;
                if controlled == Some(h) && fresh {
                    if input.crouch_pressed {
                        control.crouch = !control.crouch;
                    }
                    control.jump |= input.jump_pressed;
                    if input.view_pressed {
                        mode = match mode {
                            PlayerCameraMode::FirstPerson => PlayerCameraMode::ThirdPerson,
                            PlayerCameraMode::ThirdPerson => PlayerCameraMode::FirstPerson,
                        };
                    }
                }
                for command in commands.remove(&h).unwrap_or_default() {
                    if let CharacterCommand::Camera(next) = command {
                        mode = next;
                    } else {
                        control.command(command, &mut body.motor);
                    }
                }
                if mode != player.mode && mode == PlayerCameraMode::FirstPerson {
                    view.reset_yaw(yaw);
                }
                if controlled == Some(h) {
                    direction = view.input(input, player, &mut host.cursor, fresh, dt);
                    run = input.run;
                }
                direction = control.movement.take().unwrap_or(direction);
                // Пока сценой управляет другая камера, сценарий может поворачивать
                // стоящего игрока к предмету, не меняя направление его камеры.
                yaw = if controlled != Some(h) && direction == Vec3::ZERO {
                    object.transform.rotation_deg.y
                } else {
                    view.facing(mode, direction, yaw)
                };
                if mode != player.mode {
                    world.set_player_camera_mode(h, mode).expect("live player");
                }
            }
            // До первого sweep у только что загруженного объекта ещё нет опоры.
            let first_jump = first_step && control.jump && !body.motor.grounded();
            let intent = Intent {
                direction,
                yaw_deg: yaw,
                jump: std::mem::take(&mut control.jump) && !first_jump,
                run: run || control.run,
                crouch: control.crouch,
            };
            match host.move_native(world, h, &mut body.motor, &settings, intent, dt) {
                Ok(frame) => {
                    control.jump = first_jump && frame.grounded;
                    let data = &mut host.transaction.characters;
                    for &event in &frame.events {
                        data.publish(h, CharacterEvent::Motion(event));
                        overflow |= !data.perception.emit(Noise::locomotion(
                            h,
                            DVec3::from_array(
                                world.current_exact_world_position(h).unwrap().to_meters(),
                            ),
                            event,
                        ));
                    }
                    data.frames.insert(h, frame);
                }
                Err(message) => host.events.borrow_mut().push(ScriptEvent {
                    level: ScriptEventLevel::Error,
                    source: world.object(h).unwrap().id.clone(),
                    message,
                }),
            }
        }
        if overflow && !self.overflow_reported {
            host.events.borrow_mut().push(ScriptEvent {
                level: ScriptEventLevel::Warn,
                source: host.scene_name.clone(),
                message: "perception queue full, additional watches or noises dropped".into(),
            });
        }
        self.overflow_reported = overflow;
        // Обновить точные позиции капсул перед лучами IK и камеры.
        world.recalculate_world_matrices();
        self.pose(host, world, dt);
        host.transaction
            .characters
            .sense(world, &host.physics.borrow(), dt);
    }
}
