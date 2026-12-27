//! Очередь команд эмиттеров между тиком скриптов и кадром рендера.

use engine_scene::world::ParticleCommand;
use engine_scene::{World, WorldPoint};

/// Сколько выбросов одного эмиттера из разных мест ждёт кадра; более новые отбрасываются.
const MAX_PENDING_BURSTS: usize = 64;

/// Команда эмиттеру, точная позиция и мировая матрица объекта в тике, где скрипт её отдал.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedParticleCommand {
    pub command: ParticleCommand,
    pub position: WorldPoint,
    pub transform: [[f32; 4]; 4],
}

/// Команды, которые ждут кадра. Матрица берётся в конце тика, поэтому объект, который успел
/// сдвинуться до кадра, выбрасывает частицы из прежнего места.
///
/// Очередь ограничена, пока кадров нет: перезапуск отменяет прежние команды эмиттера, выбросы
/// подряд из одного места складываются, а мест не больше [`MAX_PENDING_BURSTS`] на эмиттер.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParticleCommandQueue(Vec<PlacedParticleCommand>);

impl ParticleCommandQueue {
    /// Добавляет команды тика; мировые матрицы `world` уже пересчитаны. Команды уничтоженных
    /// объектов удаляются вместе с их эмиттерами.
    pub fn push_tick(
        &mut self,
        world: &World,
        commands: impl IntoIterator<Item = ParticleCommand>,
    ) {
        self.0
            .retain(|placed| world.object(target(placed.command)).is_some());
        for command in commands {
            let object = target(command);
            if let Some(matrix) = world.world_matrix(object)
                && let Some(position) = world.world_point(object)
            {
                self.push(PlacedParticleCommand {
                    command,
                    position,
                    transform: matrix.to_cols_array_2d(),
                });
            }
        }
    }

    /// Ставит `newer` после своих команд.
    pub fn append(&mut self, newer: &Self) {
        for &placed in &newer.0 {
            self.push(placed);
        }
    }

    fn push(&mut self, placed: PlacedParticleCommand) {
        let object = target(placed.command);
        let same = |other: &PlacedParticleCommand| target(other.command) == object;
        match placed.command {
            ParticleCommand::Restart { .. } => self.0.retain(|other| !same(other)),
            ParticleCommand::Burst { count, .. } => {
                if let Some(last) = self.0.iter_mut().rev().find(|other| same(other))
                    && last.position == placed.position
                    && last.transform == placed.transform
                    && let ParticleCommand::Burst { count: total, .. } = &mut last.command
                {
                    *total = total.saturating_add(count);
                    return;
                }
                let bursts = self
                    .0
                    .iter()
                    .filter(|other| {
                        same(other) && matches!(other.command, ParticleCommand::Burst { .. })
                    })
                    .count();
                if bursts >= MAX_PENDING_BURSTS {
                    return;
                }
            }
        }
        self.0.push(placed);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PlacedParticleCommand> {
        self.0.iter()
    }
}

fn target(command: ParticleCommand) -> engine_scene::ObjectHandle {
    match command {
        ParticleCommand::Restart { object } | ParticleCommand::Burst { object, .. } => object,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::{ObjectHandle, SceneDocument, WorldPosition};
    use glam::Vec3;

    fn world() -> (World, ObjectHandle) {
        let text = "[[objects]]\nid = \"camera\"\n[objects.camera]\n\
                    [[objects]]\nid = \"fx\"\n[objects.particle_emitter]\n";
        let mut world =
            World::from_document(&SceneDocument::parse("test.rvescene", text).unwrap()).unwrap();
        world.recalculate_world_matrices();
        let fx = world.handle("fx").unwrap();
        (world, fx)
    }

    fn burst_at(queue: &mut ParticleCommandQueue, world: &mut World, fx: ObjectHandle, x: f32) {
        world
            .set_world_position(fx, Vec3::new(x, 0.0, 0.0))
            .unwrap();
        world.recalculate_world_matrices();
        queue.push_tick(
            world,
            [ParticleCommand::Burst {
                object: fx,
                count: 3,
            }],
        );
    }

    fn places(queue: &ParticleCommandQueue) -> Vec<(ParticleCommand, f32)> {
        queue
            .iter()
            .map(|placed| (placed.command, placed.transform[3][0]))
            .collect()
    }

    #[test]
    fn bursts_keep_the_matrix_of_their_tick() {
        let (mut world, fx) = world();
        let mut queue = ParticleCommandQueue::default();
        burst_at(&mut queue, &mut world, fx, 1.0);
        burst_at(&mut queue, &mut world, fx, 1.0);
        burst_at(&mut queue, &mut world, fx, 5.0);
        let burst = |count| ParticleCommand::Burst { object: fx, count };
        assert_eq!(places(&queue), [(burst(6), 1.0), (burst(3), 5.0)]);

        // f32 на 10 000 км не различает сантиметр, точная позиция — различает.
        let far = WorldPosition::from_meters([1e7, 0.0, 0.0]).unwrap();
        let mut exact = ParticleCommandQueue::default();
        for shift in [0.0, 0.01] {
            let place = far.translated([shift, 0.0, 0.0]).unwrap();
            world.set_exact_world_position(fx, place).unwrap();
            world.recalculate_world_matrices();
            exact.push_tick(&world, [burst(1)]);
        }
        assert_eq!(exact.iter().count(), 2);
        burst_at(&mut queue, &mut world, fx, 5.0);

        let restart = ParticleCommand::Restart { object: fx };
        queue.push_tick(&world, [restart, burst(2)]);
        assert_eq!(places(&queue), [(restart, 5.0), (burst(2), 5.0)]);
    }

    #[test]
    fn queue_stays_bounded_without_frames() {
        let (mut world, fx) = world();
        let mut queue = ParticleCommandQueue::default();
        for tick in 0..10 * MAX_PENDING_BURSTS {
            burst_at(&mut queue, &mut world, fx, tick as f32);
        }
        assert_eq!(places(&queue).len(), MAX_PENDING_BURSTS);
        assert_eq!(places(&queue)[0].1, 0.0, "лишними считаются новые выбросы");

        let mut newer = ParticleCommandQueue::default();
        burst_at(&mut newer, &mut world, fx, -1.0);
        queue.append(&newer);
        assert_eq!(places(&queue).len(), MAX_PENDING_BURSTS);

        world.despawn_many(&[fx]).unwrap();
        queue.push_tick(&world, []);
        assert!(queue.is_empty());
    }
}
