-- One timeline drives the whole scene. Every pose depends only on the time `t` of the cycle, so
-- the cycle can be restarted at any moment and looks the same at any frame rate.
local Scenario = {}

local CYCLE = 12
local DRAG_END = 4.8          -- the groove belongs to the walk, not to the strike
local SWING, HIT = 5.86, 6.0
local CRACK_CLOSE, CRACK_GONE = 9.8, 10.6
local FLOOR = 4               -- layer mask of the "Floor" layer, bit 2
local BLADE = 1.95            -- from the right hand to the tip
local WALK, STRIDE = 7.6, 1.52 -- metres of walking, metres per pair of steps
local RAY_STEP, REACH, TOUCH = 0.05, 0.3, 0.02
local GRIND_SPEED = 0.3       -- slower contact throws no crumbs
local BITE = 0.05             -- how deep the tip goes into the floor
local LINE_COUNT, FRONT_COUNT = 110, 70

local vec = rve.vec3
local UP = vec(0, 1, 0)

local function plain(v) return { x = v.x, y = v.y, z = v.z } end
local function wrap(v) return vec(v.x, v.y, v.z) end

local EASE = {
  smooth = function(k) return k * k * (3 - 2 * k) end,
  linear = function(k) return k end,
  start = function(k) return k * k end,
  stop = function(k) return k * (2 - k) end,
}

-- Keys are { time, value, ease }: the ease shapes the way to this key from the previous one.
-- Values are numbers or vectors.
local function sample(keys, t)
  local from = keys[1]
  for i = 2, #keys do
    local to = keys[i]
    if t < to[1] then
      local k = EASE[to[3] or "smooth"](math.max(0, (t - from[1]) / (to[1] - from[1])))
      return from[2] * (1 - k) + to[2] * k
    end
    from = to
  end
  return from[2]
end

-- Metres along the spline: the walk, then the lunge of the strike.
local DISTANCE = {
  { 0, 0 }, { 0.6, 0 }, { 1.0, 0.4, "start" }, { 4.4, 7.2, "linear" }, { 4.8, WALK, "stop" },
  { 5.76, WALK }, { 5.98, 8.2 },
}
-- 0 is the tip on the floor behind the sentinel, 1 is the tip in the floor in front.
local SWORD = {
  { 0, 0 }, { 2.4, 0 }, { 2.6, 0.075 }, { 2.8, 0.075 }, { 3.0, 0 }, { DRAG_END, 0 },
  { 5.45, 0.33 }, { SWING, 0.28 }, { HIT, 1, "start" }, { 10.2, 1 }, { 11.2, 0.93 },
}
local SWORD_YAW = { { 0, 20 }, { DRAG_END, 20 }, { 5.45, 4 }, { SWING, 0 } }
-- Right hand in the space of the sentinel: +Z is forward, -X is the right side.
local HAND = {
  { 0, vec(-0.5, 0.86, -0.12) }, { DRAG_END, vec(-0.5, 0.86, -0.12) }, { 5.45, vec(-0.14, 1.9, -0.02) },
  { SWING, vec(-0.12, 1.96, -0.1) }, { HIT, vec(-0.04, 0.72, 0.85), "start" },
  { 10.2, vec(-0.04, 0.72, 0.85) }, { 11.2, vec(-0.25, 0.95, 0.55) },
}
local STEP_UP = { { 0, 0 }, { 10.3, 0 }, { 11.0, 1 } } -- the rear foot returns under the body
local LEFT_GRIP = { { 0, 0 }, { 4.7, 0 }, { 5.2, 1 } }
-- Pitch, yaw and roll of the body; the crouch lowers the hips.
local BODY = {
  { 0, vec(8, -14, 0) }, { 0.6, vec(12, -18, 2) }, { 1.1, vec(24, -26, 4) }, { 4.4, vec(24, -26, 4) },
  { 4.8, vec(8, -20, 2) }, { 5.45, vec(-14, -12, 0) }, { SWING, vec(-18, -10, 0) },
  { HIT, vec(40, 6, 0), "start" }, { 6.14, vec(50, 8, -2), "stop" }, { 6.7, vec(38, 5, 0) },
  { 10.2, vec(36, 5, 0) }, { 11.2, vec(12, -4, 0) },
}
local CROUCH = {
  { 0, 0.06 }, { 0.6, 0.12 }, { 1.1, 0.14 }, { 4.8, 0.12 }, { 5.45, 0.02 }, { SWING, 0.05 },
  { HIT, 0.3, "start" }, { 6.14, 0.38, "stop" }, { 6.7, 0.3 }, { 10.2, 0.3 }, { 11.2, 0.06 },
}
-- The camera follows the walk and stands still from the wind-up until the crack is gone:
-- debris collides only with the floor that this camera sees.
local FOLLOW = { { 0, 1 }, { 3.4, 1 }, { 5.4, 0 } }
local CAMERA = {
  { 0, vec(2.4, 1.8, 4.6) }, { 2.4, vec(-0.2, 3.5, 6.2) }, { 4.2, vec(0.2, 3.9, 7.0) },
  { 5.4, vec(-0.5, 3.4, 6.9) },
}
-- Offset of the look point from the sentinel: it moves back to keep the groove in the frame.
local LOOK = { { 0, vec(-0.6, 0.8, 0) }, { 2.4, vec(-1.5, 0.4, 0.3) } }
local STRIKE_VIEW = vec(4.3, 1.05, 0)

local function set_pose(id, position, rotation, length)
  local object = rve.find(id)
  local transform = object:get_transform()
  if position then transform.position = plain(position) end
  if rotation then transform.rotation = plain(rotation) end
  if length then
    local scale = transform.scale
    transform.scale = { x = scale.x, y = scale.y, z = length }
  end
  object:set_transform(transform)
end

local function size_of(v) return math.sqrt(v:dot(v)) end

-- Stretches a limb between two joints.
local function limb(id, from, to)
  local along = to - from
  set_pose(id, (from + to) * 0.5, rve.quat_to_euler(rve.look_rotation(along, vec(0, 0, 1))), size_of(along) + 0.08)
end

-- Position of the elbow or knee for two bones of the same length that bends towards `pole`.
local function middle_joint(from, to, bone, pole)
  local along = to - from
  local half = size_of(along) * 0.5
  local axis = along:normalize()
  local side = (pole - axis * pole:dot(axis)):normalize()
  return from + along * 0.5 + side * math.sqrt(math.max(0, bone * bone - half * half))
end

function Scenario:on_start()
  self:reset()
end

function Scenario:reset()
  self.t, self.previous_t = 0, 0
  self.tip = nil
  rve.find("groove"):trail_clear()
  local arc = rve.find("arc")
  arc:set_trail({ emitting = false })
  arc:trail_clear()
  self:set_crumbs(false)
  for _, id in ipairs({ "crumbs", "debris_line", "debris_front" }) do
    rve.find(id):particles_restart()
  end
  self:remove_crack()
end

-- The crack has one owner and one way to disappear, so a replay never leaves a second request.
function Scenario:remove_crack()
  if self.crack then
    self.crack:destroy()
    self.crack = nil
  end
end

function Scenario:set_crumbs(on)
  if self.grinding == on then return end
  self.grinding = on
  local crumbs = rve.find("crumbs")
  if on then crumbs:particles_play() else crumbs:particles_stop() end
end

function Scenario:on_update(dt)
  self.previous_t, self.t = self.t, self.t + dt
  if rve.input.key_pressed("R") then
    self:reset()
  elseif self.t >= CYCLE then
    local rest = self.t - CYCLE
    self:reset()
    self.t = rest
  end
  local t = self.t
  self:pose_hero(t)
  self:pose_camera(t)

  -- The tick after the hit switches the arc off: the trail must still record the last pose.
  local swinging = t > SWING and self.previous_t < HIT
  if swinging ~= self.swinging then
    self.swinging = swinging
    rve.find("arc"):set_trail({ emitting = swinging })
  end

  if self.crack and t >= CRACK_GONE then
    self:remove_crack()
  elseif self.crack and t >= CRACK_CLOSE then
    local open = 1 - (t - CRACK_CLOSE) / (CRACK_GONE - CRACK_CLOSE)
    local transform = self.crack:get_transform()
    transform.scale = { x = math.max(0.02, open), y = 1, z = 1 }
    self.crack:set_transform(transform)
  end
end

function Scenario:pose_hero(t)
  local distance = sample(DISTANCE, t)
  local place = rve.find("path"):spline_sample_distance(distance)
  set_pose("hero", place.position, rve.quat_to_euler(rve.look_rotation(wrap(place.tangent), UP)))

  -- Steps follow the distance, so planted feet do not slide.
  local walked = math.min(distance, WALK)
  local lunge = distance - walked
  local phase = walked / STRIDE + 0.05
  local swing = 2 * math.pi * phase
  local moving = sample({ { 0, 0 }, { 0.6, 0 }, { 1.0, 1 }, { 4.3, 1 }, { 4.9, 0 } }, t)
  local breath = math.sin(t * 2.2) * 0.012
  local hips = vec(0.06 * math.sin(swing) * moving,
    0.92 - sample(CROUCH, t) + 0.035 * math.cos(2 * swing) * moving + breath, lunge * 0.2)
  local angles = sample(BODY, t) + vec(0, 7 * math.cos(swing), 3 * math.sin(swing)) * moving
  local body = rve.quat(angles)
  set_pose("torso", hips, angles)
  set_pose("head", nil, vec(-angles.x * 0.75, -angles.y * 0.8, -angles.z))
  local flutter = math.sin(t * 9) * 5 * moving
  set_pose("cloak", nil, vec(-angles.x + 22 * moving + flutter + 4, 0, 0))
  set_pose("apron", nil, vec(-angles.x - 8 * moving - flutter, 0, 0))

  for _, leg in ipairs({ { "left", 1, 0 }, { "right", -1, 0.5 } }) do
    local name, side = leg[1], leg[2]
    local step = (phase + leg[3]) % 1
    local z, lift = STRIDE * (0.3 - step), 0
    if step > 0.6 then
      local k = (step - 0.6) / 0.4
      z, lift = STRIDE * 0.3 * (2 * EASE.smooth(k) - 1), 0.17 * math.sin(math.pi * k)
    end
    if side < 0 then
      local up = sample(STEP_UP, t)
      z = z - 0.4 * lunge + 0.42 * up  -- the rear foot is dragged after the body
      lift = lift + 0.1 * math.sin(math.pi * up)
    elseif lunge > 0 then
      z = z + 0.22 * lunge / 0.6       -- the front foot stamps ahead
      lift = 0.2 * math.sin(math.pi * lunge / 0.6)
    end
    local ankle = vec(side * 0.25, 0.16 + lift, z - 0.06)
    local hip = hips + rve.quat(vec(0, angles.y * 0.4, 0)) * vec(side * 0.19, -0.1, 0)
    local knee = middle_joint(hip, ankle, 0.44, vec(side * 0.3, 0, 1))
    limb("leg_upper_" .. name, hip, knee)
    limb("leg_lower_" .. name, knee, ankle)
    set_pose("foot_" .. name, vec(side * 0.26, 0.08 + lift, z), vec(lift * 90, side * 8, 0))
  end

  -- Both ends of the swing are found from the height of the hand, so the tip always meets the
  -- floor exactly, no matter how the body moves. A raised hand is higher than the blade is long.
  local hand = sample(HAND, t) + vec(0, 0.03 * math.cos(2 * swing) * moving, 0)
  local behind = -180 - math.deg(math.asin(math.min(1, hand.y / BLADE)))
  local ahead = math.deg(math.asin(math.min(1, (hand.y + BITE) / BLADE)))
  local blend = sample(SWORD, t)
  local aim = vec(behind * (1 - blend) + ahead * blend, sample(SWORD_YAW, t), 0)
  set_pose("sword_pivot", hand, aim)

  local free = hips + body * vec(0.72, 0.18, 0.12 - 0.3 * math.cos(swing) * moving)
  local held = hand + rve.quat(aim) * vec(0, 0, -0.27)
  local left = free:lerp(held, sample(LEFT_GRIP, t))
  set_pose("hand_left", left, aim)
  for _, arm in ipairs({ { "left", 1, left }, { "right", -1, hand } }) do
    local shoulder = hips + body * vec(arm[2] * 0.46, 0.64, 0)
    local elbow = middle_joint(shoulder, arm[3], 0.46, vec(arm[2], -0.4, -0.5))
    limb("arm_upper_" .. arm[1], shoulder, elbow)
    limb("arm_lower_" .. arm[1], elbow, arm[3])
  end
end

function Scenario:pose_camera(t)
  local hero = rve.find("path"):spline_sample_distance(sample(DISTANCE, t)).position
  local target = STRIKE_VIEW:lerp(wrap(hero) + sample(LOOK, t), sample(FOLLOW, t))
  local offset = sample(CAMERA, t)
  -- A camera looks along its local -Z.
  set_pose("camera", target + offset, rve.quat_to_euler(rve.look_rotation(offset, UP)))
end

-- World matrices already contain the pose that on_update set in this tick.
function Scenario:on_late_update(dt)
  local tip = wrap(rve.find("sword_tip"):get_world_position())
  local touching = self.t <= DRAG_END and self:cut_groove(self.tip or tip, tip)
  if touching then rve.find("crumbs"):set_world_position(plain(tip)) end
  self:set_crumbs(touching and dt > 0 and size_of(tip - self.tip) / dt > GRIND_SPEED or false)
  self.tip = tip
  if self.previous_t < HIT and self.t >= HIT then self:strike(tip) end
end

-- Casts a ray every few centimetres between two places of the tip. Returns whether the tip
-- touches the floor and has moved.
function Scenario:cut_groove(from, to)
  local groove = rve.find("groove")
  local length = size_of(to - from)
  if length < 0.0001 then return false end
  local touching = false
  local count = math.ceil(length / RAY_STEP)
  for i = 1, count do
    local point = from:lerp(to, i / count)
    local hit = rve.physics.raycast_all(plain(point + UP * REACH), { x = 0, y = -1, z = 0 },
      REACH + TOUCH, { layer_mask = FLOOR })[1]
    touching = hit ~= nil
    if hit then groove:trail_add_point(hit.point, hit.normal) else groove:trail_break() end
  end
  return touching
end

function Scenario:strike(tip)
  local hit = rve.physics.raycast_all(plain(tip + UP * REACH), { x = 0, y = -1, z = 0 }, 2 * REACH,
    { layer_mask = FLOOR })[1]
  if not hit then return end
  local point, normal = wrap(hit.point), wrap(hit.normal)
  local along = tip - wrap(rve.find("sword_pivot"):get_world_position())
  along = (along - normal * along:dot(normal)):normalize()
  local side = along:cross(normal)

  -- The hit is at 78% of the image height, counted from the top.
  self.crack = rve.spawn("/prefabs/crack.rveprefab", {
    position = plain(point + along * 1.0),
    rotation = plain(rve.quat_to_euler(rve.look_rotation(normal, along))),
  })

  -- The line throws around its +Y and lies along its X. It starts at the tip: the part of the
  -- blade that is already in the floor must not catch the pieces.
  local line = rve.find("debris_line")
  line:set_world_position(plain(point + along * 1.35 + normal * 0.12))
  line:set_world_rotation(plain(rve.quat_to_euler(rve.look_rotation(side, normal))))
  line:particles_emit(LINE_COUNT)

  local lift = math.rad(35)
  local throw = along * math.cos(lift) + normal * math.sin(lift)
  local front = rve.find("debris_front")
  front:set_world_position(plain(point + along * 0.15 + normal * 0.15))
  front:set_world_rotation(plain(rve.quat_to_euler(rve.look_rotation(side, throw))))
  front:particles_emit(FRONT_COUNT)
end

return Scenario
