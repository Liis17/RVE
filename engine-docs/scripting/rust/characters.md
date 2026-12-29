# Player, NPC and sensors

Control native characters and read movement, navigation and sensor snapshots with `rve-sdk` 0.43.0 or later.

## Concepts

Use the [character components](../../scenes/characters.md) to give a root object a Player or NPC controller. Either can take movement and pose commands. Any object can carry vision or hearing. Seeing or hearing a target never starts a chase by itself.

A successful command queues work for the next native step. The callback must finish successfully for the commands to survive. The host applies them in order after late update and before animation. A zero time step defers commands. Reads use the last published snapshot, so a command cannot change a query result in the same callback. You can command a pending prefab root immediately after spawning it. The host waits for the object and its physics binding, then checks its role. A failed spawn or incompatible root cannot execute the command.

Use finite numbers, world positions in metres and game seconds. Y points up. At yaw zero, forward is −Z and right is +X. Navigation destinations are ground points at the feet. Supply another object as a target, never the caller itself.

These methods require [script ABI 43](abi.md). Import the types from `rve_sdk` and `NavError` from `rve_sdk::navigation`. Commands return `Ok(())` on acceptance. Queries return owned data.

## Reference

### CharacterError

```rust
pub enum CharacterError { Unavailable, Rejected }
```

`Unavailable` means the host omitted the callback. `Rejected` covers wrong roles, remote motors, invalid arguments or handles, read-only callbacks, command overflow and unknown ABI codes. A valid query with no snapshot returns `Ok(None)`.

### PlayerCameraMode

```rust
pub enum PlayerCameraMode { FirstPerson = 0, ThirdPerson = 1 }
```

Select a view for the Player’s configured camera.

### Face

```rust
pub struct Face {
    pub blink: f32,
    pub brow: f32,
    pub anger: f32,
    pub smile: f32,
    pub jaw: f32,
}
```

`blink` and `jaw` range from 0 to 1. The other weights range from −1 to 1. `Face::default()` resets all five values to zero.

### PatrolStop

```rust
pub struct PatrolStop { pub point: Vec3, pub wait: f32 }
```

`point` is a world position on the ground. `wait` is a nonnegative duration in game seconds.

### CharacterFrame

```rust
pub struct CharacterFrame {
    pub state: MotionState,
    pub grounded: bool,
    pub yaw_deg: f32,
    pub crouch: f32,
    pub compression: f32,
    pub velocity: Vec3,
    pub local_displacement: Vec3,
    pub local_velocity: Vec3,
    pub direction: Option<Direction>,
    pub phase: f32,
    pub rate: f32,
}
```

`velocity` is world velocity in metres per second. Local values use body axes. `crouch` is the crouch fraction and `compression` is landing compression. `phase` measures one full gait cycle in [0, 1) and `rate` counts cycles per second.

### MotionState

```rust
pub enum MotionState {
    Grounded = 1,
    Windup = 2,
    Rising = 3,
    Falling = 4,
    LightLanding = 5,
    HeavyLanding = 6,
}
```

The current motor state. Use `grounded` for actual ground contact.

### Direction

```rust
pub enum Direction {
    Forward = 1,
    ForwardRight = 2,
    Right = 3,
    BackRight = 4,
    Back = 5,
    BackLeft = 6,
    Left = 7,
    ForwardLeft = 8,
}
```

Direction in body axes. `None` means little or no horizontal motion.

### MotionEvent

```rust
pub enum MotionEvent {
    LeftStep = 1,
    RightStep = 2,
    Jump = 3,
    LightLanding = 4,
    HeavyLanding = 5,
}
```

A foot contact, jump or landing. The associated `noise` is a radius in metres.

### NoiseKind

```rust
pub enum NoiseKind {
    Footstep = 1,
    Jump = 2,
    Landing = 3,
    Custom = 4,
}
```

The sound category. Scripted noise is `Custom`.

### NpcStatus

```rust
pub enum NpcStatus { Idle, Moving, Waiting, InReach, Finished(NpcResult) }
```

`Waiting` means the NPC has paused at a patrol stop or is waiting for a path request to finish. `InReach` means the chase target is close enough. `Finished` stores the terminal outcome.

### NpcResult

```rust
pub enum NpcResult {
    Arrived,
    PatrolStop(usize),
    Partial,
    Failed(NavError),
    TargetLost,
    Stopped,
    Replaced,
}
```

`Arrived` finishes a point command or marks entry into chase range. `PatrolStop` carries a zero-based index. `Partial` means the NPC reached the reachable endpoint short of its goal. `Failed` carries a [navigation error](navigation.md#naverror). `TargetLost` ends a chase. `Stopped` and `Replaced` report cancellation.

### Observation

```rust
pub struct Observation {
    pub visible: bool,
    pub distance: f32,
    pub light: f32,
    pub effective_range: f32,
}
```

Distance and range are in metres. The last two fields can be zero outside the view sector or behind cover. The cached sample can remain unchanged between sensor ticks.

### CharacterEvent

```rust
pub enum CharacterEvent {
    Motion { event: MotionEvent, noise: f32 },
    Navigation(NpcResult),
    Perception(PerceptionEvent),
}
```

Read events once per update. Every script sees the same batch until the next character step replaces it. Only the first fixed substep can see the batch. Later fixed substeps in that frame return an empty vector. An update and a late update can both see the same events.

An identical active navigation request keeps its progress. A different navigation command replaces the old one. Both manual movement and stopping cancel navigation and return the navigator to idle. Reaching a patrol stop or entering chase range produces an event while the command continues.

### PerceptionEvent

```rust
pub enum PerceptionEvent {
    Appeared { target: Object },
    Lost { target: Object },
    Heard {
        source: Option<Object>,
        position: Vec3,
        radius: f32,
        kind: NoiseKind,
        strength: f32,
    },
}
```

Sight events mark visibility changes. A lost target may have been destroyed. Check its lifetime before issuing commands. Heard noise includes the world position and received strength. Positional noise has no source.

### Object::character_move

```rust
pub fn character_move(&self, ctx: &mut Context<'_>, direction: Vec3) -> Result<(), CharacterError>;
```

Supply a world direction. The motor ignores Y and limits the horizontal length to 1. This overrides Player movement input for one step. An NPC keeps moving until you change direction, start navigation or stop it. Manual movement cancels active navigation.

### Object::run

```rust
pub fn run(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), CharacterError>;
```

Set the persistent run request. Holding the Player run input also requests running.

### Object::crouch

```rust
pub fn crouch(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), CharacterError>;
```

Request crouching or standing. An overhead obstruction can keep the character crouched. Player input can toggle this state.

### Object::character_jump

```rust
pub fn character_jump(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError>;
```

Request one jump. The motor decides whether it can take off. Repeated requests in the same step coalesce.

### Object::character_stop

```rust
pub fn character_stop(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError>;
```

Request zero movement, clear the pending jump and script run request, and cancel active navigation. Crouch, gaze and expression stay in place. Player movement input resumes on the next step.

### Object::look_at

```rust
pub fn look_at(&self, ctx: &mut Context<'_>, point: Vec3) -> Result<(), CharacterError>;
```

Aim the model’s gaze at a world point until replaced or cleared.

### Object::look_at_object

```rust
pub fn look_at_object(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError>;
```

Track the target’s world position with the model’s gaze. This does not steer the motor.

### Object::clear_look

```rust
pub fn clear_look(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError>;
```

Remove the gaze override and restore the default pose.

### Object::set_face

```rust
pub fn set_face(&self, ctx: &mut Context<'_>, face: Face) -> Result<(), CharacterError>;
```

Replace all facial weights. The model profile determines which channels are visible.

### Object::set_camera_mode

```rust
pub fn set_camera_mode(&self, ctx: &mut Context<'_>, mode: PlayerCameraMode) -> Result<(), CharacterError>;
```

Switch the Player’s view. This does not activate another camera. NPCs reject this command.

### Object::go_to

```rust
pub fn go_to(&self, ctx: &mut Context<'_>, point: Vec3) -> Result<(), CharacterError>;
```

Send an NPC to a world point on the [navigation mesh](../../scenes/navigation.md). The command ends on arrival, partial progress to the closest reachable endpoint, or failure.

### Object::patrol

```rust
pub fn patrol(&self, ctx: &mut Context<'_>, route: &[PatrolStop]) -> Result<(), CharacterError>;
```

Loop over 1–256 stops in order. Wait at each stop before advancing. An invalid route leaves the previous command intact.

### Object::chase

```rust
pub fn chase(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError>;
```

Follow an active object and replan at the configured interval when it moves. The NPC pauses within reach and resumes if the target moves away. Losing sight alone does not end the chase. Destruction or deactivation of the target ends it.

### Object::watch

```rust
pub fn watch(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError>;
```

Start sampling a target with the observer’s vision component. Repeating the request preserves the sampling timer.

### Object::unwatch

```rust
pub fn unwatch(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError>;
```

Remove the vision subscription and cached observation. This does not cancel navigation.

### Object::emit_noise

```rust
pub fn emit_noise(&self, ctx: &mut Context<'_>, radius: f32) -> Result<(), CharacterError>;
```

Emit a custom noise from the object’s world position when the host applies the command. The source ignores its own noise. Use a positive radius in metres at threshold 1 without occlusion.

### Object::character_frame

```rust
pub fn character_frame(&self, ctx: &Context<'_>) -> Result<Option<CharacterFrame>, CharacterError>;
```

Read the last successful motor step. A missing snapshot means the motor has not produced a frame, for example before the first step or on a remote replica.

### Object::npc_status

```rust
pub fn npc_status(&self, ctx: &Context<'_>) -> Result<Option<NpcStatus>, CharacterError>;
```

Read the last navigation status. A missing snapshot means there is no active local NPC status for this object.

### Object::observation

```rust
pub fn observation(&self, ctx: &Context<'_>, target: Object) -> Result<Option<Observation>, CharacterError>;
```

Read the most recent vision sample. A missing snapshot means the pair has no sample yet or is no longer watched.

### Object::character_events

```rust
pub fn character_events(&self, ctx: &Context<'_>) -> Result<Vec<CharacterEvent>, CharacterError>;
```

Read an ordered snapshot for this object. Reading does not consume events.

### Context::emit_noise

```rust
pub fn emit_noise(&mut self, position: Vec3, radius: f32) -> Result<(), CharacterError>;
```

Emit custom noise at a world point without a source object. Supply a positive radius in metres at threshold 1 without occlusion.

## Examples

Attach this script to an NPC with vision. Give the scene a `player` object and bake the patrol area. The script chooses when to start and stop chasing.

```rust
use rve_sdk::{CharacterError, CharacterEvent, Context, PatrolStop, PerceptionEvent, Script, Vec3};

struct Guard;

fn react(ctx: &mut Context<'_>) -> Result<(), CharacterError> {
    let guard = ctx.object();
    for event in guard.character_events(ctx)? {
        match event {
            CharacterEvent::Perception(PerceptionEvent::Appeared { target }) => {
                guard.look_at_object(ctx, target)?;
                guard.chase(ctx, target)?;
            }
            CharacterEvent::Perception(PerceptionEvent::Lost { .. }) => {
                guard.character_stop(ctx)?;
                guard.clear_look(ctx)?;
            }
            _ => {}
        }
    }
    Ok(())
}

impl Script for Guard {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let guard = ctx.object();
        let route = [
            PatrolStop { point: Vec3::new(1., 0., 2.), wait: 1.5 },
            PatrolStop { point: Vec3::new(4., 0., 2.), wait: 0. },
        ];
        if let Err(e) = guard.patrol(ctx, &route) {
            ctx.log_error(e.to_string());
        }
        if let Some(player) = ctx.find("player") {
            if let Err(e) = guard.watch(ctx, player) {
                ctx.log_error(e.to_string());
            }
        }
    }

    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if let Err(e) = react(ctx) {
            ctx.log_error(e.to_string());
        }
    }
}
```

Call this helper from a Player callback with a loaded NPC prefab.

```rust
use rve_sdk::{CharacterError, Context, Face, PlayerCameraMode, SpawnOptions, Vec3};

fn start_encounter(ctx: &mut Context<'_>) -> Result<(), CharacterError> {
    if let Some(npc) = ctx.spawn("prefabs/guard.rveprefab", &SpawnOptions::default()) {
        npc.go_to(ctx, Vec3::new(3., 0., -2.))?;
    }
    let player = ctx.object();
    player.set_camera_mode(ctx, PlayerCameraMode::ThirdPerson)?;
    player.set_face(ctx, Face { smile: 0.5, ..Face::default() })?;
    player.emit_noise(ctx, 5.)?;
    ctx.emit_noise(Vec3::new(1., 0., -3.), 8.)
}
```

## Pitfalls

Use `character_move` and `character_jump` on native roles. The [physics](physics.md) methods `move_character` and `jump` operate on script-driven controllers. The shared command queue holds 1,024 requests including pending spawns’ commands and noises. The sensor system supports 4,096 watch pairs and 256 queued noises. If those sensor limits are reached the host can drop new requests and log a warning. Hearing samples noise according to range, threshold, occlusion and interval. It works independently of audio playback.

## See also

[Scene setup](../../scenes/characters.md) · [Lua characters](../lua/characters.md) · [Path queries](navigation.md)
