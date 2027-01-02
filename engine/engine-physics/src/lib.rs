//! Столкновения и физическая симуляция игрового мира.

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod broad;
pub mod bvh;
pub mod character;
mod error;
pub mod heightfield;
pub mod hull;
mod island;
pub mod joint;
mod material;
pub mod narrow;
mod pending;
mod position;
pub mod query;
pub mod ray;
pub mod scene;
pub mod shape;
pub mod soft;
mod solver;
pub mod thread;
mod triangles;
pub mod world;

pub use broad::{
    BroadPhaseError, CandidatePair, MAX_BROADPHASE_COMPARISONS, MAX_BROADPHASE_ITEMS,
    MAX_BROADPHASE_PAIRS, sweep_and_prune,
};
pub use bvh::TriMesh;
pub use character::{
    CHARACTER_MOVE_ITERATIONS, CharacterController, CharacterError, CharacterHit,
    CharacterMoveResult, MAX_PUSH_SPEED,
};
pub use error::GeometryError;
pub use heightfield::HeightField;
pub use hull::{Hull, MAX_HULL_INPUT_POINTS, MAX_HULL_ITERATIONS, MAX_HULL_VERTICES, Plane};
pub use joint::{HingeMotor, JointDesc, JointHandle, JointKind};
pub use material::{CombineMode, CombinedMaterial, PhysicsMaterial, combine_materials};
pub use narrow::{
    ContactManifold, ContactPoint, DistanceResult, EPA_MAX_FACES, EPA_MAX_ITERATIONS,
    GJK_MAX_ITERATIONS, MAX_MANIFOLD_POINTS, MAX_MESH_CANDIDATES, ManifoldCache, NarrowphaseError,
    PairKey, collide, distance,
};
pub use pending::{PendingRegions, TerrainIndex};
pub use position::{ExactPose, ExactPosition, WorldBounds};
pub use query::{
    ExactRay, MAX_QUERY_CANDIDATES, MAX_SHAPE_CAST_ITERATIONS, QueryBodyState, QueryError,
    QueryFilter, QueryHit, QueryOverrides, QuerySnapshot,
};
pub use ray::{Ray, RayHit, raycast};
pub use scene::{
    MAX_TERRAIN_BODIES, ModelGeometry, ModelMesh, ObjectWorldTransform, PhysicsSceneBinding,
    PhysicsSceneBody, PhysicsSceneDesc, PhysicsSceneError, PhysicsSceneSync, PhysicsSceneSyncError,
    ShapeCache, TerrainChunkShape, TerrainFieldInfo, character_capsule_shape,
    character_controller_scaled, joint_kind, object_world_transform, primitive_collider_shape,
    streamed_terrain_digest, terrain_digest, terrain_digest_with,
};
pub use shape::{Aabb, MassProperties, Pose, Shape};
pub use thread::{
    PhysicsClient, PhysicsClientError, PhysicsInitialization, PhysicsReceive, PhysicsReply,
    PhysicsRequest, PhysicsServer, PhysicsServerError, PhysicsStepResult,
};
pub use world::{
    BodyChange, BodyDesc, BodyHandle, BodyKind, ColliderDesc, FixedStepClock, PHYSICS_LAYER_COUNT,
    PhysicsCommand, PhysicsEvent, PhysicsWorld, PhysicsWorldError, PrimitiveShape, StepDriver,
    StepResult,
};
