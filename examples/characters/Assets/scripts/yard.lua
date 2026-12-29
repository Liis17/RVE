-- The native player controller owns input, movement and the active camera.
local Yard = {}

-- Stops use floor coordinates. Spawn positions use the centre of the capsule.
local CIRCUIT = {
  { x = 5, y = 0, z = -3, wait = 1.0 },
  { x = 5, y = 0, z = -9, wait = 1.5 },
  { x = 0, y = 0, z = -9, wait = 1.0 },
  { x = 0, y = 0, z = -3, wait = 1.5 },
}
local LANE = {
  { x = 8, y = 0, z = -9, wait = 1.5 },
  { x = 8, y = 0, z = -3, wait = 1.5 },
}

function Yard:on_start()
  self.player = assert(rve.find("player"))
  self.guard = assert(rve.find("npc"))
  self.guard:watch(self.player)
  rve.log("Yard | P patrol, H chase, X stop, N spawn, M remove, F smile, O observe, B/G noise")
end

function Yard:observe()
  local sample = self.guard:observation(self.player)
  local status = self.guard:npc_status()
  if sample and status then
    rve.log(string.format("Guard %s | visible %s | distance %.1f m | light %.2f | range %.1f m",
      status.state, tostring(sample.visible), sample.distance, sample.light, sample.effective_range))
  end
end

function Yard:on_update()
  local pressed = rve.input.key_pressed
  local guard = self.guard
  if pressed("P") then
    guard:run(false)
    guard:patrol(CIRCUIT)
  elseif pressed("H") then
    guard:run(true)
    guard:chase(self.player)
  elseif pressed("X") then
    guard:character_stop()
  end

  if pressed("N") and not self.runner then
    self.runner = rve.spawn("/prefabs/npc.rveprefab", { position = { x = 8, y = 0.86, z = -3 } })
    self.runner:patrol(LANE)
  elseif pressed("M") and self.runner then
    self.runner:destroy()
    self.runner = nil
  end

  if pressed("F") then
    self.smiling = not self.smiling
    if self.smiling then
      guard:look_at_object(self.player)
      guard:set_face({ smile = 1, brow = 0.5, jaw = 0.25 })
    else
      guard:clear_look()
      guard:set_face({})
    end
  end

  if pressed("B") then self.player:emit_noise(12) end
  if pressed("G") then rve.emit_noise(5, 1, -3, 12) end
  if pressed("O") then self:observe() end

  -- Report transitions and explicit noises. Footsteps do not drive decisions or fill the log.
  for _, event in ipairs(guard:character_events()) do
    if event.event == "appeared" or event.event == "lost" then
      self:observe()
    elseif event.event == "heard" and event.noise_kind == "custom" then
      rve.log(event.source and "Guard heard the player" or "Guard heard the east marker")
    elseif event.kind == "navigation" then
      rve.log("Guard " .. event.event .. " " .. (event.reason or event.index or ""))
    end
  end
end

return Yard
