//! Команды навигации одного NPC. Движение, прыжок и реакции принадлежат вызывающему коду.

use std::task::Poll;

use engine_nav::{MAX_PATH_POINTS, NavPath, NavQueryError, PathError, PathStatus};
use engine_scene::{ObjectHandle, World};
use glam::{DVec3, Vec3};

use crate::navigation::{NavFailure, Navigation};
use crate::physics::PhysicsScriptState;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PatrolStop {
    pub point: Vec3,
    pub wait: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NpcCommand {
    Stop,
    GoTo(Vec3),
    Patrol(Vec<PatrolStop>),
    Chase(ObjectHandle),
}

impl NpcCommand {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::GoTo(point) if !point.is_finite() => Err("invalid destination"),
            Self::Patrol(route) if !(1..=MAX_PATH_POINTS).contains(&route.len()) => {
                Err("invalid patrol length")
            }
            Self::Patrol(route)
                if route
                    .iter()
                    .any(|s| !s.point.is_finite() || !s.wait.is_finite() || s.wait < 0.0) =>
            {
                Err("invalid patrol stop")
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NpcResult {
    Arrived,
    PatrolStop(usize),
    Partial,
    Failed(NavFailure),
    TargetLost,
    Stopped,
    Replaced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NpcStatus {
    #[default]
    Idle,
    Moving,
    Waiting,
    InReach,
    Finished(NpcResult),
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NpcStep {
    /// Единичное направление в мировом XZ или ноль, если нужно тормозить.
    pub direction: Vec3,
    pub event: Option<NpcResult>,
}

#[derive(Default)]
pub(crate) struct NpcState {
    command: Option<NpcCommand>,
    status: NpcStatus,
    stop: usize,
    wait: f32,
    path: Option<NavPath>,
    next: usize,
    planned: DVec3,
    pending: Option<(DVec3, DVec3)>,
    cooldown: f32,
}

impl NpcState {
    pub(crate) fn status(&self) -> NpcStatus {
        if self.pending.is_some() {
            NpcStatus::Waiting
        } else {
            self.status
        }
    }

    pub(crate) fn command(&self) -> Option<&NpcCommand> {
        self.command.as_ref()
    }

    /// Невалидный маршрут не прерывает прежнюю команду. Событие отмены синхронное.
    pub(crate) fn replace(
        &mut self,
        command: NpcCommand,
    ) -> Result<Option<NpcResult>, &'static str> {
        command.validate()?;
        if command == NpcCommand::Stop {
            let event = self.command.is_some().then_some(NpcResult::Stopped);
            *self = Self::default();
            return Ok(event);
        }
        if self.command() == Some(&command) {
            return Ok(None);
        }
        let event = self.command.is_some().then_some(NpcResult::Replaced);
        *self = Self {
            command: Some(command),
            status: NpcStatus::Moving,
            ..Self::default()
        };
        Ok(event)
    }

    fn finish(&mut self, result: NpcResult) -> NpcStep {
        *self = Self {
            status: NpcStatus::Finished(result),
            ..Self::default()
        };
        NpcStep {
            direction: Vec3::ZERO,
            event: Some(result),
        }
    }

    pub(crate) fn tick(
        &mut self,
        world: &World,
        physics: &PhysicsScriptState,
        navigation: Option<&Navigation>,
        npc: ObjectHandle,
        dt: f32,
    ) -> NpcStep {
        let Some(command) = &self.command else {
            return NpcStep::default();
        };
        let Some(settings) = world.object(npc).and_then(|o| o.npc_controller.as_deref()) else {
            return self.finish(NpcResult::Stopped);
        };
        if world.active_in_hierarchy(npc) != Some(true) {
            return NpcStep::default();
        }
        let Some(navigation) = navigation else {
            return self.finish(NpcResult::Failed(NavFailure::Unavailable));
        };
        self.cooldown = (self.cooldown - dt).max(0.0);
        if self.status == NpcStatus::Waiting {
            self.wait -= dt;
            if self.wait > 0.0 {
                return NpcStep::default();
            }
            self.status = NpcStatus::Moving;
        }

        let (start, radius) = feet(world, physics, navigation, npc);
        let mut arrival = settings.arrival_radius;
        let goal = match command {
            NpcCommand::Stop => unreachable!(),
            NpcCommand::GoTo(point) => point.as_dvec3(),
            NpcCommand::Patrol(route) => route[self.stop].point.as_dvec3(),
            NpcCommand::Chase(target) => {
                if world.active_in_hierarchy(*target) != Some(true) {
                    return self.finish(NpcResult::TargetLost);
                }
                let (point, other_radius) = feet(world, physics, navigation, *target);
                // Две физические капсулы не могут совместить центры.
                if other_radius > 0.0 {
                    arrival += radius + other_radius;
                }
                point
            }
        };
        let config = match navigation {
            Navigation::Graph(graph) => graph.mesh().config,
            Navigation::Map(map) => map.config(),
        };
        let vertical = config.max_climb + config.cell_height;
        let moved = |planned| {
            goal.distance(planned) > f64::from(settings.arrival_radius.min(vertical)) * 0.5
        };
        if self.pending.is_some()
            || (self.cooldown == 0.0 && (self.path.is_none() || moved(self.planned)))
        {
            // Ключ фонового поиска включает обе точки, даже если за это время цель ушла.
            let (from, to) = self.pending.take().unwrap_or((start, goal));
            let result = match navigation {
                Navigation::Graph(graph) => graph
                    .find_path(from.as_vec3(), to.as_vec3())
                    .map(|path| NavPath {
                        status: path.status,
                        points: path.points.iter().map(|point| point.as_dvec3()).collect(),
                    })
                    .map_err(NavQueryError::Path),
                Navigation::Map(map) => match map.poll_path(from, to) {
                    Poll::Ready(result) => result,
                    Poll::Pending => {
                        self.pending = Some((from, to));
                        return NpcStep::default();
                    }
                },
            };
            let mut path = match result {
                Ok(path) => path,
                Err(NavQueryError::Path(e)) => {
                    return self.finish(NpcResult::Failed(NavFailure::Path(e)));
                }
                Err(NavQueryError::Unavailable) => {
                    return self.finish(NpcResult::Failed(NavFailure::Unavailable));
                }
            };
            // locate допускает по Y целый рост агента. Не переносим персонажа на соседний этаж.
            if (path.points[0].y - from.y).abs() > f64::from(vertical) {
                return self.finish(NpcResult::Failed(NavFailure::Path(PathError::StartOffMesh)));
            }
            if (path.points.last().unwrap().y - to.y).abs() > f64::from(vertical) {
                path.status = PathStatus::Partial;
            }
            self.planned = to;
            self.cooldown = settings.repath_interval;
            self.next = 1.min(path.points.len() - 1);
            self.path = Some(path);
        }

        let Some(path) = &self.path else {
            return NpcStep::default();
        };
        let partial = path.status == PathStatus::Partial;
        loop {
            let delta = path.points[self.next] - start;
            let planar = delta.with_y(0.0);
            let last = self.next + 1 == path.points.len();
            let tolerance = if last && !partial {
                arrival
            } else {
                settings.arrival_radius.min(config.cell_size)
            };
            if planar.length() > f64::from(tolerance) || delta.y.abs() > f64::from(vertical) {
                self.status = NpcStatus::Moving;
                return NpcStep {
                    direction: planar.normalize_or_zero().as_vec3(),
                    event: None,
                };
            }
            if last {
                break;
            }
            self.next += 1;
        }
        // Даже малый сдвиг цели за время поиска может вывести её за радиус захвата.
        let delta = goal - start;
        if !partial
            && matches!(command, NpcCommand::Chase(_))
            && (delta.with_y(0.0).length() > f64::from(arrival)
                || delta.y.abs() > f64::from(vertical))
        {
            self.status = NpcStatus::Moving;
            self.path = None;
            return NpcStep::default();
        }
        // Дошли до устаревшего конца раньше следующего разрешённого поиска.
        if moved(self.planned) {
            return NpcStep::default();
        }
        if partial {
            return self.finish(NpcResult::Partial);
        }
        let event = match command {
            NpcCommand::Stop => unreachable!(),
            NpcCommand::GoTo(_) => return self.finish(NpcResult::Arrived),
            NpcCommand::Chase(_) => {
                let entered = self.status != NpcStatus::InReach;
                self.status = NpcStatus::InReach;
                entered.then_some(NpcResult::Arrived)
            }
            NpcCommand::Patrol(route) => {
                let current = self.stop;
                self.wait = route[current].wait;
                self.stop = (current + 1) % route.len();
                self.status = NpcStatus::Waiting;
                self.path = None;
                self.cooldown = 0.0;
                Some(NpcResult::PatrolStop(current))
            }
        };
        NpcStep {
            direction: Vec3::ZERO,
            event,
        }
    }
}

/// Позиции точек маршрута уже на земле. Для объектов с капсулой используем
/// актуальную высоту физической привязки (в том числе в приседе).
fn feet(
    world: &World,
    physics: &PhysicsScriptState,
    navigation: &Navigation,
    object: ObjectHandle,
) -> (DVec3, f32) {
    let controller = physics
        .optional_binding(object)
        .and_then(|b| b.character_controller)
        .or_else(|| {
            let obj = world.object(object)?;
            engine_physics::character_controller_scaled(
                obj.character_controller?,
                obj.transform.scale,
            )
            .ok()
        });
    let (offset, radius) = controller.map_or((0.0, 0.0), |c| (c.radius + c.height * 0.5, c.radius));
    let position = match navigation {
        Navigation::Graph(_) => {
            (world.world_matrix(object).unwrap().w_axis.truncate() - Vec3::Y * offset).as_dvec3()
        }
        Navigation::Map(_) => {
            DVec3::from_array(world.world_point(object).unwrap().to_meters())
                - DVec3::Y * f64::from(offset)
        }
    };
    (position, radius)
}

#[cfg(test)]
mod tests;
