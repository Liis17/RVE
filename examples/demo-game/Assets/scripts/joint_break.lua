local JointBreak = {}

-- Соединение к этому моменту уже удалено: get_joint() вернёт nil.
function JointBreak:on_joint_break(other, force, torque)
  local partner = other and other.name or "world"
  rve.log_info(string.format("%s broke off %s: %.0f N, %.0f N*m", self.object.name, partner, force, torque))
end

return JointBreak
