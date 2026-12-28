# Navigation

Find paths over the navigation mesh baked for the current scene.

## Concepts

Bake the [navigation mesh](../../scenes/navigation.md) first. A path is a list of world points on the surface; walk from one to the next in straight lines. On a small mesh the query returns its result in the same call. A [large mesh](../../scenes/navigation.md#concepts) is read in the background: until the answer is ready the query returns `"unavailable"`, and a later call with the same points returns the path. It works on the dedicated server.

## Precise path points

`rve.nav.find_path64(from, to)` takes two XYZ tables in metres. The result has the same `status` and `points` fields as `find_path`. Every path point retains double precision. Failures return `nil, reason`.

The 256-point limit and complete and partial statuses still apply. For a streamed map, repeat the request with the same endpoints while the result is unavailable. A manually installed single-precision `NavGraph` always reports unavailable for this method. Use `find_path` for that graph.

## Reference

### `rve.nav.find_path`

`rve.nav.find_path(from, to) -> path | nil, reason`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `from` | vector table | required | Finite world position near the feet of the agent |
| `to` | vector table | required | Finite world position |

On success returns one table.

| Field | Type | Meaning |
|---|---|---|
| `status` | string | `"complete"` reaches `to`; `"partial"` ends at the reachable point closest to `to`, because `to` is unreachable or off the mesh |
| `points` | array | 1–256 tables `{x, y, z}` from the start to the end, both included, placed on the surface |

Otherwise returns `nil` and a reason.

| Reason | Meaning |
|---|---|
| `"unavailable"` | The scene has no usable mesh, a large mesh has no answer yet, reading it failed, or the script is still being created. Query from `on_start` or later and repeat the call with the same points |
| `"start_off_mesh"` | No surface under `from` within the baked agent height |
| `"search_limit"` | The search made 65,536 steps without an answer |
| `"invalid_point"` | A coordinate is finite but far outside any possible world |
| `"path_too_long"` | The path needs more than 256 points |

Missing or nonfinite coordinates, other argument types and calls outside a callback raise Lua errors.

During a scene change `on_destroy` of the old scene still sees the old mesh, and `on_start` of the new scene sees the new one.

## Examples

### Check whether a point is reachable

Save as `Assets/scripts/reach.lua` and attach [as a lite script](lifecycle.md) to an object standing on the mesh.

```lua
local S = {}
function S:on_start()
  local path, reason = rve.nav.find_path(self.object:get_world_position(), {x=6, y=0, z=0})
  if not path then
    rve.log("No path: " .. reason)
  else
    rve.log(path.status .. ", points: " .. #path.points)
  end
end
return S
```

### Collect the answer on a large mesh

Save as `Assets/scripts/route.lua` and attach to an object standing on the mesh. The start and the goal are remembered once. Passing the current position of a moving object on every call would start a new search each time.

```lua
local Route = {}

function Route:on_start()
  self.from = self.object:get_world_position()
  self.to = {x=50000, y=0, z=0}
  self.waited = 0
end

function Route:on_update(dt)
  if not self.from then return end
  local path, reason = rve.nav.find_path(self.from, self.to)
  self.waited = self.waited + dt
  if path then
    rve.log(path.status .. ", points: " .. #path.points)
  elseif reason == "unavailable" and self.waited < 10 then
    return
  else
    rve.log("No path: " .. reason)
  end
  self.from = nil
end

return Route
```

### Follow a path

Save as `Assets/scripts/patrol.lua` and attach to the guard in the [scene example](../../scenes/navigation.md#large-agent-around-a-wall-with-a-patrol-script). The guard follows the object `target`, looking for a new path twice a second.

```lua
local Patrol = {}

function Patrol:on_start()
  self.wait = 0
  self.points = {}
  self.index = 1
end

function Patrol:repath(position)
  local target = rve.find("target")
  if not target then return end
  local path, reason = rve.nav.find_path(position, target:get_world_position())
  if path then
    self.points = path.points
    self.index = 2
  elseif reason ~= self.reported then
    self.reported = reason
    rve.log("Guard has no path: " .. reason)
  end
end

function Patrol:on_update(dt)
  local position = self.object:get_world_position()
  self.wait = self.wait - dt
  if self.wait <= 0 then
    self.wait = 0.5
    self:repath(position)
  end
  local step = 2 * dt
  local goal = self.points[self.index]
  while goal and step > 0 do
    local dx, dy, dz = goal.x - position.x, goal.y - position.y, goal.z - position.z
    local distance = math.sqrt(dx * dx + dy * dy + dz * dz)
    if distance <= step then
      position = {x=goal.x, y=goal.y, z=goal.z}
      step = step - distance
      self.index = self.index + 1
      goal = self.points[self.index]
    else
      local scale = step / distance
      position = {x=position.x + dx * scale, y=position.y + dy * scale, z=position.z + dz * scale}
      step = 0
    end
  end
  self.object:set_world_position(position)
end

return Patrol
```

The same calls in the [Rust SDK](../rust/navigation.md).

## Pitfalls

- An object pivot in the middle of a tall body can be higher above the floor than the agent height. Subtract the pivot offset before the query.
- A path is a snapshot. Moving bodies and spawned objects are not on the mesh; combine paths with [character movement](physics.md#objectmove) for collisions.
- Each query costs time on the scripts thread. Spread queries of many agents over several frames.
- On a large mesh a moving agent must not ask from a new position before the previous answer arrives: a long search may then never deliver it. Keep the points of the pending query and walk the received path from its nearest point.
- `"unavailable"` does not tell a mesh that is still being read from a missing one. Limit the wait; a missing or stale mesh is reported in the log when the scene loads.
- Points are 32-bit numbers. 10,000 km from the origin they are rounded to about 1 metre, although the search itself is exact.

## See also

[Navigation mesh](../../scenes/navigation.md) · [Physics](physics.md) · [World and objects](world-and-objects.md)
