use super::resolve_particle_commands;
use engine_scene::world::ParticleCommand;
use engine_scene::{ObjectHandle, SceneDocument, World, WorldPoint};
use engine_scene_render::ParticleCommandQueue;
use std::collections::HashMap;

const SCENE: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n\
[[objects]]\nid = \"fire\"\n[objects.particle_emitter]\n\
[[objects]]\nid = \"crate\"\n";

#[test]
fn commands_resolve_to_their_emitter_and_skip_objects_without_one() {
    let mut world =
        World::from_document(&SceneDocument::parse("test.rvescene", SCENE).unwrap()).unwrap();
    let fire: ObjectHandle = world.handle("fire").unwrap();
    let crate_handle: ObjectHandle = world.handle("crate").unwrap();
    let emitters = HashMap::from([(fire, 7_u32)]);
    world.recalculate_world_matrices();
    let transform = world.world_matrix(fire).unwrap().to_cols_array_2d();
    let mut commands = ParticleCommandQueue::default();
    commands.push_tick(
        &world,
        [
            ParticleCommand::Restart { object: fire },
            ParticleCommand::Burst {
                object: fire,
                count: 4,
            },
            ParticleCommand::Burst {
                object: crate_handle,
                count: 9,
            },
        ],
    );
    assert_eq!(
        resolve_particle_commands(&emitters, &commands),
        vec![(7, None), (7, Some((4, WorldPoint::default(), transform)))]
    );
}
