use super::*;
use crate::scene::{PhysicsSceneDesc, ShapeCache};
use crate::{PhysicsCommand, StepDriver};
use engine_scene::{RigidBodyKind, SceneDocument};

const CAMERA: &str = "[[objects]]\nid='camera'\n[objects.camera]\n";

struct Rig {
    world: World,
    sync: PhysicsSceneSync,
    driver: StepDriver,
    cache: ShapeCache,
    changes: Vec<BodyChange>,
    client: bool,
}

impl Rig {
    fn new(objects: &str) -> Self {
        let document =
            SceneDocument::parse("joints.rvescene", &format!("{CAMERA}{objects}")).unwrap();
        let world = World::from_document(&document).unwrap();
        let desc =
            PhysicsSceneDesc::from_world(&world, &[], Vec3::new(0.0, -9.81, 0.0), 60, 8).unwrap();
        let mut cache = ShapeCache::default();
        let (driver, sync) = desc.build_with_terrains(&world, &mut cache).unwrap();
        Self {
            world,
            sync,
            driver,
            cache,
            changes: Vec::new(),
            client: false,
        }
    }

    fn handle(&self, id: &str) -> ObjectHandle {
        self.world.handle(id).unwrap()
    }

    /// Кадр runtime: тела, позы, соединения, шаг, разрывы.
    fn frame(&mut self, mut commands: Vec<PhysicsCommand>) -> Vec<BodyChange> {
        commands.extend(self.sync.sync_world_commands(&mut self.world).unwrap());
        let joints = self.sync.sync_joints(&self.world, self.client);
        self.changes.extend(joints.iter().cloned());
        let changes = std::mem::take(&mut self.changes);
        let dt = self.driver.fixed_dt();
        let result = self
            .driver
            .advance_step_with_changes(dt, changes, commands)
            .unwrap();
        assert_eq!(result.skipped_commands, 0);
        self.sync
            .apply_physics_poses(&mut self.world, &result.poses)
            .unwrap();
        self.sync
            .apply_joint_breaks(&mut self.world, &result.events);
        joints
    }

    fn set_active(&mut self, id: &str, active: bool) {
        let object = self.handle(id);
        self.world.set_active(object, active).unwrap();
        self.world.take_activity_changes();
        self.changes.extend(if active {
            self.sync
                .insert_objects(&self.world, &[object], &[], &mut self.cache)
                .unwrap()
        } else {
            self.sync.remove_objects(&[object])
        });
    }

    fn edit(&mut self, id: &str, edit: impl FnOnce(&mut JointComponent)) {
        let object = self.handle(id);
        let mut joint = self.world.joint(object).unwrap().clone();
        edit(&mut joint);
        self.world.set_joint(object, Some(joint)).unwrap();
    }
}

fn body(id: &str, kind: &str, x: f32, extra: &str) -> String {
    format!(
        "[[objects]]\nid='{id}'\n{extra}transform={{position=[{x:?},0.0,0.0]}}\n\
         [objects.collider]\nshape='sphere'\nradius=0.25\n[objects.rigid_body]\nkind='{kind}'\n"
    )
}

fn pair(joint: &str) -> String {
    format!(
        "{}{}[objects.joint]\nconnected='base'\n{joint}",
        body("base", "static", 0.0, ""),
        body("arm", "dynamic", 1.0, ""),
    )
}

fn inserted(changes: &[BodyChange]) -> Vec<(JointHandle, JointDesc)> {
    changes
        .iter()
        .filter_map(|change| match change {
            BodyChange::InsertJoint { handle, desc } => Some((*handle, *desc)),
            _ => None,
        })
        .collect()
}

fn removed(changes: &[BodyChange]) -> usize {
    changes
        .iter()
        .filter(|change| matches!(change, BodyChange::RemoveJoint { .. }))
        .count()
}

#[test]
fn scene_joint_is_created_once_and_holds_the_body() {
    let mut rig = Rig::new(&pair("kind='ball_socket'\nanchor=[-1.0,0.0,0.0]\n"));
    let first = inserted(&rig.frame(Vec::new()));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1.connected_anchor, Vec3::ZERO);
    assert_eq!(rig.sync.joint_owner(first[0].0), Some(rig.handle("arm")));
    for _ in 0..120 {
        assert!(rig.frame(Vec::new()).is_empty());
    }
    let arm = rig.world.world_matrix(rig.handle("arm")).unwrap();
    let length = arm.w_axis.truncate().length();
    assert!((length - 1.0).abs() < 0.01, "{length}");
}

#[test]
fn anchors_follow_object_scale_and_explicit_anchors_are_used() {
    let objects = format!(
        "[[objects]]\nid='base'\ntransform={{scale=[2.0,2.0,2.0]}}\n[objects.collider]\n\
         [[objects]]\nid='arm'\ntransform={{position=[5.0,0.0,0.0],scale=[3.0,1.0,1.0]}}\n\
         [objects.collider]\n[objects.rigid_body]\n[objects.joint]\nkind='distance'\n\
         connected='base'\nanchor=[1.0,0.0,0.0]\nconnected_anchor=[0.0,1.0,0.0]\n\
         min_distance=1.0\nmax_distance=9.0\n{}[objects.joint]\nconnected_anchor=[7.0,8.0,9.0]\n",
        body("lone", "dynamic", -9.0, "")
    );
    let joints = inserted(&Rig::new(&objects).frame(Vec::new()));
    assert_eq!(joints[0].1.anchor, Vec3::new(3.0, 0.0, 0.0));
    assert_eq!(joints[0].1.connected_anchor, Vec3::new(0.0, 2.0, 0.0));
    assert_eq!(joints[0].1.kind, JointKind::Distance { min: 1.0, max: 9.0 });
    // Без второго объекта якорь задан в мировых координатах.
    assert_eq!(joints[1].1.connected, None);
    assert_eq!(joints[1].1.connected_anchor, Vec3::new(7.0, 8.0, 9.0));
}

#[test]
fn deactivation_suspends_the_joint_and_keeps_its_frame() {
    let mut rig = Rig::new(&pair(
        "kind='hinge'\nanchor=[-1.0,0.0,0.0]\naxis=[0.0,0.0,1.0]\n",
    ));
    let original = inserted(&rig.frame(Vec::new()))[0];
    for _ in 0..20 {
        rig.frame(Vec::new());
    }
    rig.set_active("base", false);
    let changes = rig.frame(Vec::new());
    assert_eq!((removed(&changes), inserted(&changes).len()), (1, 0));
    assert!(rig.world.joint(rig.handle("arm")).is_some());
    assert!(rig.frame(Vec::new()).is_empty());

    rig.set_active("base", true);
    let (handle, desc) = inserted(&rig.frame(Vec::new()))[0];
    assert_ne!(handle, original.0);
    assert_eq!(desc.relative_rotation, original.1.relative_rotation);
    assert_eq!(desc.connected_anchor, original.1.connected_anchor);

    rig.set_active("arm", false);
    assert_eq!(removed(&rig.frame(Vec::new())), 1);
    rig.set_active("arm", true);
    let desc = inserted(&rig.frame(Vec::new()))[0].1;
    assert_eq!(desc.relative_rotation, original.1.relative_rotation);
}

#[test]
fn settings_update_in_place_and_structure_recreates_the_joint() {
    let mut rig = Rig::new(&pair("kind='hinge'\n"));
    let handle = inserted(&rig.frame(Vec::new()))[0].0;
    rig.edit("arm", |joint| {
        joint.motor_speed_deg = 90.0;
        joint.motor_max_torque = 5.0;
        joint.break_force = Some(1000.0);
    });
    let changes = rig.frame(Vec::new());
    let [BodyChange::UpdateJoint { handle: same, desc }] = changes.as_slice() else {
        panic!("expected one update, got {changes:?}");
    };
    assert_eq!(*same, handle);
    assert_eq!(desc.break_force, Some(1000.0));
    assert_eq!(rig.sync.joint_owner(handle), Some(rig.handle("arm")));

    rig.edit("arm", |joint| joint.kind = JointType::Fixed);
    let changes = rig.frame(Vec::new());
    assert_eq!(removed(&changes), 1);
    assert_ne!(inserted(&changes)[0].0, handle);

    let arm = rig.handle("arm");
    rig.world.set_joint(arm, None).unwrap();
    assert_eq!(removed(&rig.frame(Vec::new())), 1);
    assert_eq!(rig.driver.world().joint_count(), 0);
}

#[test]
fn target_despawn_removes_the_joint_for_good() {
    let mut rig = Rig::new(&pair(""));
    rig.frame(Vec::new());
    let base = rig.handle("base");
    rig.world.despawn_many(&[base]).unwrap();
    let changes = rig.sync.remove_objects(&[base]);
    rig.changes.extend(changes);
    rig.frame(Vec::new());
    assert_eq!(rig.driver.world().joint_count(), 0);
    assert_eq!(rig.world.joint(rig.handle("arm")), None);
}

#[test]
fn break_removes_the_component_but_not_a_replacement() {
    let mut rig = Rig::new(&pair("kind='ball_socket'\nbreak_force=1.0\n"));
    let arm = rig.handle("arm");
    let handle = inserted(&rig.frame(Vec::new()))[0].0;
    assert_eq!(rig.world.joint(arm), None, "9.81 N exceeds the limit");
    assert!(
        rig.frame(Vec::new()).is_empty(),
        "the joint is not recreated"
    );

    let mut rig = Rig::new(&pair("kind='ball_socket'\n"));
    let joint = inserted(&rig.frame(Vec::new()))[0].0;
    assert_eq!(joint, handle);
    let event = PhysicsEvent::JointBreak {
        joint,
        body: BodyHandle(1),
        connected: None,
        force: 1.0,
        torque: 0.0,
    };
    // Скрипт уже заменил соединение, когда пришло событие старого.
    rig.edit("arm", |joint| joint.kind = JointType::Fixed);
    rig.sync
        .apply_joint_breaks(&mut rig.world, std::slice::from_ref(&event));
    assert_eq!(rig.world.joint(arm).unwrap().kind, JointType::Fixed);
    let changes = rig.frame(Vec::new());
    let replacement = inserted(&changes)[0].0;
    assert_ne!(replacement, joint);
    rig.sync.apply_joint_breaks(&mut rig.world, &[event]);
    assert_eq!(rig.sync.joint_owner(replacement), Some(arm));
}

#[test]
fn swapping_body_kinds_in_one_frame_recreates_the_joint() {
    let mut rig = Rig::new(&pair(""));
    rig.frame(Vec::new());
    let (arm, base) = (rig.handle("arm"), rig.handle("base"));
    let mut commands = Vec::new();
    for (object, kind) in [(base, RigidBodyKind::Dynamic), (arm, RigidBodyKind::Static)] {
        let mut component = rig.world.object(object).unwrap().rigid_body.unwrap();
        component.kind = kind;
        rig.world.set_rigid_body(object, component).unwrap();
    }
    // Команды в порядке, который по отдельности оставил бы пару без dynamic-тела.
    for (object, kind) in [(arm, BodyKind::Static), (base, BodyKind::Dynamic)] {
        let body = rig
            .sync
            .bindings()
            .iter()
            .find(|binding| binding.object == object)
            .unwrap()
            .body;
        commands.push(PhysicsCommand::SetBodyProperties {
            body,
            kind,
            mass: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.05,
            ccd: Default::default(),
            gravity_scale: 1.0,
            lock_rotation: false,
        });
    }
    let changes = rig.frame(commands);
    assert_eq!((removed(&changes), inserted(&changes).len()), (1, 1));
    assert_eq!(rig.driver.world().joint_count(), 1);
}

#[test]
fn network_client_skips_joints_of_replicated_objects() {
    let replicated = "[objects.network_identity]\n[objects.network_transform]\n";
    let objects = format!(
        "{}{replicated}{}[objects.joint]\nconnected='base'\n{}[objects.joint]\n",
        body("base", "kinematic", 0.0, ""),
        body("arm", "dynamic", 1.0, ""),
        body("local", "dynamic", 5.0, ""),
    );
    let mut rig = Rig::new(&objects);
    rig.client = true;
    let joints = inserted(&rig.frame(Vec::new()));
    assert_eq!(joints.len(), 1);
    assert_eq!(rig.sync.joint_owner(joints[0].0), Some(rig.handle("local")));
    let mut server = Rig::new(&objects);
    assert_eq!(inserted(&server.frame(Vec::new())).len(), 2);
}

#[test]
fn zero_scale_owner_warns_once() {
    let mut rig = Rig::new(&pair(""));
    let arm = rig.handle("arm");
    let mut transform = *rig.world.local_transform(arm).unwrap();
    transform.scale = Vec3::ZERO;
    rig.world.set_local_transform(arm, transform).unwrap();
    rig.world.recalculate_world_matrices();
    assert!(rig.sync.sync_joints(&rig.world, false).is_empty());
    assert_eq!(rig.sync.take_warnings().len(), 1);
    assert!(rig.sync.sync_joints(&rig.world, false).is_empty());
    assert!(rig.sync.take_warnings().is_empty());
}
