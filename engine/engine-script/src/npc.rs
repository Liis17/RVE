//! Команды навигации одного NPC. Движение, прыжок и реакции принадлежат вызывающему коду.

use engine_nav::{MAX_PATH_POINTS, NavGraph, PathError, PathResult, PathStatus};
use engine_scene::{ObjectHandle, World};
use glam::Vec3;

use crate::navigation::NavFailure;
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
    path: Option<PathResult>,
    next: usize,
    planned: Vec3,
    cooldown: f32,
}

impl NpcState {
    pub(crate) fn status(&self) -> NpcStatus {
        self.status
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
        graph: Option<&NavGraph>,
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
        let Some(graph) = graph else {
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

        let (start, radius) = feet(world, physics, npc);
        let mut arrival = settings.arrival_radius;
        let goal = match command {
            NpcCommand::Stop => unreachable!(),
            NpcCommand::GoTo(point) => *point,
            NpcCommand::Patrol(route) => route[self.stop].point,
            NpcCommand::Chase(target) => {
                if world.active_in_hierarchy(*target) != Some(true) {
                    return self.finish(NpcResult::TargetLost);
                }
                let (point, other_radius) = feet(world, physics, *target);
                // Две физические капсулы не могут совместить центры.
                if other_radius > 0.0 {
                    arrival += radius + other_radius;
                }
                point
            }
        };
        let config = graph.mesh().config;
        let vertical = config.max_climb + config.cell_height;
        let moved = goal.distance(self.planned) > settings.arrival_radius.min(vertical) * 0.5;
        let replan = self.path.is_none() || (moved && self.cooldown == 0.0);
        if replan {
            let mut path = match graph.find_path(start, goal) {
                Ok(path) => path,
                Err(e) => return self.finish(NpcResult::Failed(NavFailure::Path(e))),
            };
            // locate допускает по Y целый рост агента. Не переносим персонажа на соседний этаж.
            if (path.points[0].y - start.y).abs() > vertical {
                return self.finish(NpcResult::Failed(NavFailure::Path(PathError::StartOffMesh)));
            }
            if (path.points.last().unwrap().y - goal.y).abs() > vertical {
                path.status = PathStatus::Partial;
            }
            self.planned = goal;
            self.cooldown = settings.repath_interval;
            self.next = 1.min(path.points.len() - 1);
            self.path = Some(path);
        }

        let path = self.path.as_ref().unwrap();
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
            if planar.length() > tolerance || delta.y.abs() > vertical {
                self.status = NpcStatus::Moving;
                return NpcStep {
                    direction: planar.normalize_or_zero(),
                    event: None,
                };
            }
            if last {
                break;
            }
            self.next += 1;
        }
        // Дошли до устаревшего конца раньше следующего разрешённого поиска.
        if moved && !replan {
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
fn feet(world: &World, physics: &PhysicsScriptState, object: ObjectHandle) -> (Vec3, f32) {
    let center = world.world_matrix(object).unwrap().w_axis.truncate();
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
    match controller {
        Some(c) => (center - Vec3::Y * (c.radius + c.height * 0.5), c.radius),
        None => (center, 0.0),
    }
}

#[cfg(test)]
mod tests;
