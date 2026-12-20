//! Translation from SDL gamepad event codes to engine gamepad events. The functions are pure, so
//! tests can drive them without hardware or an initialized SDL.

use crate::mapper::{TOUCH_FINGERS, TouchPoint};
use rve_sdk::{GamepadAxis, GamepadButton};
use sdl3_sys::gamepad::*;

/// Engine-side gamepad event for one pad. Stick and trigger values are raw; the mapper applies
/// the dead zone and the trigger threshold when it builds a snapshot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapperEvent {
    Connected,
    Disconnected,
    /// A digital button; `pressed` is `false` on release.
    Button {
        button: GamepadButton,
        pressed: bool,
    },
    /// An analog stick axis or trigger value: sticks in [-1, 1] with up positive, triggers in
    /// [0, 1].
    Axis {
        axis: GamepadAxis,
        value: f32,
    },
    /// A touchpad finger moved, touched or lifted.
    Touch {
        finger: u8,
        point: TouchPoint,
    },
}

/// Maps an SDL gamepad button press or release. Buttons the engine does not use give `None`.
/// Analog triggers are not SDL buttons, so they arrive only through [`axis_event`].
pub fn button_event(button: u8, pressed: bool) -> Option<MapperEvent> {
    let button = match SDL_GamepadButton(i32::from(button)) {
        SDL_GAMEPAD_BUTTON_SOUTH => GamepadButton::South,
        SDL_GAMEPAD_BUTTON_EAST => GamepadButton::East,
        SDL_GAMEPAD_BUTTON_WEST => GamepadButton::West,
        SDL_GAMEPAD_BUTTON_NORTH => GamepadButton::North,
        SDL_GAMEPAD_BUTTON_LEFT_SHOULDER => GamepadButton::LeftBumper,
        SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER => GamepadButton::RightBumper,
        SDL_GAMEPAD_BUTTON_BACK => GamepadButton::Select,
        SDL_GAMEPAD_BUTTON_START => GamepadButton::Start,
        SDL_GAMEPAD_BUTTON_GUIDE => GamepadButton::Mode,
        SDL_GAMEPAD_BUTTON_LEFT_STICK => GamepadButton::LeftStick,
        SDL_GAMEPAD_BUTTON_RIGHT_STICK => GamepadButton::RightStick,
        SDL_GAMEPAD_BUTTON_DPAD_UP => GamepadButton::DPadUp,
        SDL_GAMEPAD_BUTTON_DPAD_DOWN => GamepadButton::DPadDown,
        SDL_GAMEPAD_BUTTON_DPAD_LEFT => GamepadButton::DPadLeft,
        SDL_GAMEPAD_BUTTON_DPAD_RIGHT => GamepadButton::DPadRight,
        SDL_GAMEPAD_BUTTON_TOUCHPAD => GamepadButton::Touchpad,
        _ => return None,
    };
    Some(MapperEvent::Button { button, pressed })
}

/// Maps an SDL axis value. Stick axes become [-1, 1] with up positive on Y (SDL reports down as
/// positive), triggers become [0, 1].
pub fn axis_event(axis: u8, value: i16) -> Option<MapperEvent> {
    let unit = (f32::from(value) / f32::from(i16::MAX)).clamp(-1.0, 1.0);
    let (axis, value) = match SDL_GamepadAxis(i32::from(axis)) {
        SDL_GAMEPAD_AXIS_LEFTX => (GamepadAxis::LeftX, unit),
        SDL_GAMEPAD_AXIS_LEFTY => (GamepadAxis::LeftY, -unit),
        SDL_GAMEPAD_AXIS_RIGHTX => (GamepadAxis::RightX, unit),
        SDL_GAMEPAD_AXIS_RIGHTY => (GamepadAxis::RightY, -unit),
        SDL_GAMEPAD_AXIS_LEFT_TRIGGER => (GamepadAxis::LeftTrigger, unit.max(0.0)),
        SDL_GAMEPAD_AXIS_RIGHT_TRIGGER => (GamepadAxis::RightTrigger, unit.max(0.0)),
        _ => return None,
    };
    Some(MapperEvent::Axis { axis, value })
}

/// Maps a finger on the first touchpad. Other touchpads and fingers past [`TOUCH_FINGERS`] are
/// ignored; coordinates are clamped to [0, 1].
pub fn touch_event(touchpad: i32, finger: i32, down: bool, x: f32, y: f32) -> Option<MapperEvent> {
    if touchpad != 0 || !(0..TOUCH_FINGERS as i32).contains(&finger) {
        return None;
    }
    let unit = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    Some(MapperEvent::Touch {
        finger: finger as u8,
        point: TouchPoint {
            down,
            x: unit(x),
            y: unit(y),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(code: SDL_GamepadButton, pressed: bool) -> Option<MapperEvent> {
        button_event(code.0 as u8, pressed)
    }

    fn axis(code: SDL_GamepadAxis, value: i16) -> Option<MapperEvent> {
        axis_event(code.0 as u8, value)
    }

    #[test]
    fn presses_and_releases_map_to_engine_buttons() {
        assert_eq!(
            button(SDL_GAMEPAD_BUTTON_SOUTH, true),
            Some(MapperEvent::Button {
                button: GamepadButton::South,
                pressed: true,
            })
        );
        assert_eq!(
            button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, false),
            Some(MapperEvent::Button {
                button: GamepadButton::LeftBumper,
                pressed: false,
            })
        );
        assert_eq!(
            button(SDL_GAMEPAD_BUTTON_GUIDE, true),
            Some(MapperEvent::Button {
                button: GamepadButton::Mode,
                pressed: true,
            })
        );
        assert_eq!(
            button(SDL_GAMEPAD_BUTTON_DPAD_LEFT, true),
            Some(MapperEvent::Button {
                button: GamepadButton::DPadLeft,
                pressed: true,
            })
        );
    }

    #[test]
    fn stick_y_is_flipped_so_up_is_positive_and_triggers_stay_non_negative() {
        assert_eq!(
            axis(SDL_GAMEPAD_AXIS_LEFTY, i16::MIN),
            Some(MapperEvent::Axis {
                axis: GamepadAxis::LeftY,
                value: 1.0,
            })
        );
        assert_eq!(
            axis(SDL_GAMEPAD_AXIS_RIGHTX, i16::MAX),
            Some(MapperEvent::Axis {
                axis: GamepadAxis::RightX,
                value: 1.0,
            })
        );
        assert_eq!(
            axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER, i16::MAX),
            Some(MapperEvent::Axis {
                axis: GamepadAxis::RightTrigger,
                value: 1.0,
            })
        );
        assert_eq!(
            axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER, -5),
            Some(MapperEvent::Axis {
                axis: GamepadAxis::LeftTrigger,
                value: 0.0,
            })
        );
    }

    #[test]
    fn unused_buttons_and_axes_are_ignored() {
        for code in [
            SDL_GAMEPAD_BUTTON_MISC1,
            SDL_GAMEPAD_BUTTON_LEFT_PADDLE1,
            SDL_GAMEPAD_BUTTON_INVALID,
        ] {
            assert_eq!(button(code, true), None);
        }
        assert_eq!(axis_event(200, 100), None);
    }

    #[test]
    fn touchpad_click_is_a_button_and_fingers_are_clamped_and_limited() {
        assert_eq!(
            button(SDL_GAMEPAD_BUTTON_TOUCHPAD, true),
            Some(MapperEvent::Button {
                button: GamepadButton::Touchpad,
                pressed: true,
            })
        );
        assert_eq!(
            touch_event(0, 1, true, 1.5, f32::NAN),
            Some(MapperEvent::Touch {
                finger: 1,
                point: TouchPoint {
                    down: true,
                    x: 1.0,
                    y: 0.0,
                },
            })
        );
        assert_eq!(touch_event(0, 2, true, 0.5, 0.5), None);
        assert_eq!(touch_event(1, 0, true, 0.5, 0.5), None);
    }
}
