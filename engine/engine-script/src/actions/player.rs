use super::{ActionValue, InputActions};
use engine_project::InputActionKind;

/// One frame of the active player's actions, after UI capture and input suppression.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerInput {
    /// Right and forward, with a maximum length of one.
    pub movement: [f32; 2],
    pub run: bool,
    pub crouch_pressed: bool,
    pub jump_pressed: bool,
    pub view_pressed: bool,
    pub release_cursor_pressed: bool,
    pub capture_cursor_pressed: bool,
    mouse_delta: [f32; 2],
    look_rate: [f32; 2],
}

impl PlayerInput {
    /// Returns [right, down] in the sensitivity units supplied by the controller.
    /// Only the stick and digital directions are rates. Mouse motion requires pointer lock.
    pub fn look_delta(
        &self,
        dt: f32,
        mouse_sensitivity: f32,
        stick_speed: f32,
        cursor_locked: bool,
    ) -> [f32; 2] {
        let mouse = if cursor_locked {
            mouse_sensitivity
        } else {
            0.0
        };
        let rate = stick_speed * dt;
        [
            self.mouse_delta[0] * mouse + self.look_rate[0] * rate,
            self.mouse_delta[1] * mouse - self.look_rate[1] * rate,
        ]
    }
}

impl InputActions {
    pub(crate) fn player_input(&self) -> PlayerInput {
        let get = |name: &str, kind| -> ActionValue {
            if self.catalog.action_kinds.get(name) == Some(&kind) {
                self.frame.values[self.catalog.action_indices[name]]
            } else {
                ActionValue::default()
            }
        };
        let button = |name| get(name, InputActionKind::Button);
        let vector = |name| get(name, InputActionKind::Vector2);
        let mut movement = vector("PlayerMove").value;
        let length = movement[0].hypot(movement[1]);
        if length > 1.0 {
            movement = movement.map(|v| v / length);
        }
        let mut input = PlayerInput {
            movement,
            run: button("PlayerRun").down,
            crouch_pressed: button("PlayerCrouch").pressed,
            jump_pressed: button("PlayerJump").pressed,
            view_pressed: button("PlayerView").pressed,
            release_cursor_pressed: button("PlayerReleaseCursor").pressed,
            capture_cursor_pressed: button("PlayerCaptureCursor").pressed,
            ..PlayerInput::default()
        };
        // Rebinding can swap the sources. Use the units of each contribution, not its action name.
        for look in [vector("PlayerLookMouse"), vector("PlayerLookStick")] {
            for i in 0..2 {
                input.mouse_delta[i] += look.delta[i];
                input.look_rate[i] += look.value[i] - look.delta[i];
            }
        }
        input
    }
}
