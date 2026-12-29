# Player, NPC and sensors

Control native characters and react to motion, navigation, sight and hearing events.

## Concepts

Use the [character components](../../scenes/characters.md) to give a root object a Player or NPC controller. Either can take movement and pose commands. Any object can carry vision or hearing. Seeing or hearing a target never starts a chase by itself.

A successful command queues work for the next native step. The callback must finish successfully for the commands to survive. The host applies them in order after late update and before animation. A zero time step defers commands. Reads use the last published snapshot, so a command cannot change a query result in the same callback. You can command a pending prefab root immediately after spawning it. The host waits for the object and its physics binding, then checks its role. A failed spawn or incompatible root cannot execute the command.

Use finite numbers, world positions in metres and game seconds. Y points up. At yaw zero, forward is −Z and right is +X. Navigation destinations are ground points at the feet. Supply another object as a target, never the caller itself.

Commands below return `true` when accepted. A wrong argument count or type, an unknown field, a nonfinite or out-of-range value, a stale handle, a wrong component, a remote motor, a read-only callback or a full command queue raises an error. Use `pcall` to handle rejection. For queries, a missing snapshot returns `nil` and an invalid object raises an error.

## Reference

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `x`, `y`, `z` | number | required | Finite coordinates or direction components |
| `enabled` | boolean | required | `true` or `false` |
| `target` | object | required | A different live or pending object |
| `radius` | number | required | Positive metres at hearing threshold 1 without occlusion |

### `object:character_move`

`object:character_move(x, y, z)`

Supply a world direction. The motor ignores Y and limits the horizontal length to 1. This overrides Player movement input for one step. An NPC keeps moving until you change direction, start navigation or stop it. Manual movement cancels active navigation.

### `object:run`

`object:run(enabled)`

Set the persistent run request. Holding the Player run input also requests running.

### `object:crouch`

`object:crouch(enabled)`

Request crouching or standing. An overhead obstruction can keep the character crouched. Player input can toggle this state.

### `object:character_jump`

`object:character_jump()`

Request one jump. The motor decides whether it can take off. Repeated requests in the same step coalesce.

### `object:character_stop`

`object:character_stop()`

Request zero movement, clear the pending jump and script run request, and cancel active navigation. Crouch, gaze and expression stay in place. Player movement input resumes on the next step.

### `object:look_at`

`object:look_at(x, y, z)`

Aim the model’s gaze at a world point until replaced or cleared.

### `object:look_at_object`

`object:look_at_object(target)`

Track the target’s world position with the model’s gaze. This does not steer the motor.

### `object:clear_look`

`object:clear_look()`

Remove the gaze override and restore the default pose.

### `object:set_face`

`object:set_face(fields)`

Replace all facial weights. The model profile determines which channels are visible. Pass a table. Omitted weights default to 0. `blink` and `jaw` range from 0 to 1. `brow`, `anger` and `smile` range from −1 to 1. Use `{}` to reset.

### `object:set_camera_mode`

`object:set_camera_mode(mode)`

Switch the Player’s view. This does not activate another camera. NPCs reject this command. Pass `"first_person"` or `"third_person"`.

### `object:go_to`

`object:go_to(x, y, z)`

Send an NPC to a world point on the [navigation mesh](../../scenes/navigation.md). The command ends on arrival, partial progress to the closest reachable endpoint, or failure.

### `object:patrol`

`object:patrol(route)`

Loop over 1–256 stops in order. Wait at each stop before advancing. An invalid route leaves the previous command intact. Pass a dense array of tables such as `{{x=1,y=0,z=2,wait=1.5},{x=4,y=0,z=2}}`. Each stop needs three numbers. `wait` defaults to 0 and must be nonnegative.

### `object:chase`

`object:chase(target)`

Follow an active object and replan at the configured interval when it moves. The NPC pauses within reach and resumes if the target moves away. Losing sight alone does not end the chase. Destruction or deactivation of the target ends it.

### `object:watch`

`object:watch(target)`

Start sampling a target with the observer’s vision component. Repeating the request preserves the sampling timer.

### `object:unwatch`

`object:unwatch(target)`

Remove the vision subscription and cached observation. This does not cancel navigation.

### `object:emit_noise`

`object:emit_noise(radius)`

Emit a custom noise from the object’s world position when the host applies the command. The source ignores its own noise. `radius` is a positive number in metres at threshold 1 without occlusion.

### `rve.emit_noise`

`rve.emit_noise(x, y, z, radius)`

Emit a custom noise at a world point without a source object. Returns `true` on acceptance.

### `object:character_frame`

`object:character_frame() -> table?`

Read the last successful motor step. A missing snapshot means the motor has not produced a frame, for example before the first step or on a remote replica.

| Field | Meaning |
|---|---|
| `state` | `grounded`, `windup`, `rising`, `falling`, `light_landing` or `heavy_landing` |
| `grounded`, `yaw_deg` | Ground contact boolean and body yaw in degrees |
| `crouch`, `compression` | Crouch fraction and landing compression |
| `velocity` | World vector in metres per second |
| `local_displacement`, `local_velocity` | Actual displacement and velocity in body axes |
| `direction` | `forward`, `forward_right`, `right`, `back_right`, `back`, `back_left`, `left`, `forward_left` or nil near rest |
| `phase`, `rate` | Gait cycle fraction in [0, 1) and cycles per second |

### `object:npc_status`

`object:npc_status() -> table?`

Read the last navigation status. A missing snapshot means there is no active local NPC status for this object. The `state` field is `idle`, `moving`, `waiting` at a patrol stop or while a path request is pending, `in_reach` during chase or `finished`. A finished status includes `result` with the navigation outcome and `reason` on failure.

### `object:observation`

`object:observation(target) -> table?`

Read the most recent vision sample. A missing snapshot means the pair has no sample yet or is no longer watched. The table has a boolean `visible`, `distance` in metres, a light fraction `light` and `effective_range` in metres. The last two fields can be zero outside the view sector or behind cover. The sample can remain unchanged between sensor ticks.

### `object:character_events`

`object:character_events() -> array`

Read an ordered snapshot for this object. Reading does not consume events. Read events once per update. Every script sees the same batch until the next character step replaces it. Only the first fixed substep can see the batch. Later fixed substeps in that frame return an empty array. An update and a late update can both see the same events.

An identical active navigation request keeps its progress. A different navigation command replaces the old one. Both manual movement and stopping cancel navigation and return the navigator to idle. Reaching a patrol stop or entering chase range produces an event while the command continues.

| `kind` | `event` | Extra fields and meaning |
|---|---|---|
| `motion` | `left_step`, `right_step`, `jump`, `light_landing`, `heavy_landing` | `noise` is the hearing radius in metres |
| `navigation` | `arrived`, `patrol_stop`, `partial`, `failed`, `target_lost`, `stopped`, `replaced` | `index` starts at 1 for patrol stops. A failure gives `reason` as `unavailable`, `start_off_mesh`, `search_limit`, `path_too_long` or `invalid_point` |
| `perception` | `appeared`, `lost` | Visibility changed. `target` is nil if it was destroyed |
| `perception` | `heard` | Optional `source`, world vector `position`, `radius`, received `strength` and `noise_kind` of `footstep`, `jump`, `landing` or `custom` |

## Examples

Attach this class to an NPC with vision. Give the scene a `player` object and bake the patrol area. The script explicitly switches from patrol to chase on sight.

```lua
local Guard = {}
function Guard:on_start()
    local g = self.object
    g:patrol({{x=1,y=0,z=2,wait=1.5}, {x=4,y=0,z=2}})
    g:watch(assert(rve.find("player")))
end
function Guard:on_update(dt)
    local g = self.object
    for _, e in ipairs(g:character_events()) do
        if e.event == "appeared" and e.target then
            g:look_at_object(e.target)
            g:chase(e.target)
        elseif e.event == "lost" then
            g:character_stop()
            g:clear_look()
        end
    end
end
return Guard
```

Use a loaded NPC prefab and a Player named `player` in a second script.

```lua
return {on_start = function(self)
    local npc = rve.spawn("prefabs/guard.rveprefab", {})
    npc:go_to(3, 0, -2)
    local player = assert(rve.find("player"))
    player:set_camera_mode("third_person")
    player:set_face({smile=0.5})
    player:emit_noise(5)
    rve.emit_noise(1, 0, -3, 8)
end}
```

## Pitfalls

Use `character_move` and `character_jump` on native roles. The [physics](physics.md) methods `move_character` and `jump` operate on script-driven controllers. The shared command queue holds 1,024 requests including pending spawns’ commands and noises. The sensor system supports 4,096 watch pairs and 256 queued noises. If those sensor limits are reached the host can drop new requests and log a warning. Hearing samples noise according to range, threshold, occlusion and interval. It works independently of audio playback.

## See also

[Scene setup](../../scenes/characters.md) · [Rust characters](../rust/characters.md) · [Path queries](navigation.md)
