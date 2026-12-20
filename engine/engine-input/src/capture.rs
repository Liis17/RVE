//! Raw controls are available even when SDL has no gamepad mapping.
use sdl3_sys::joystick::*;
use std::{ffi::CStr, ptr::NonNull};

pub struct JoystickInfo {
    pub id: u32,
    pub name: String,
    pub guid: String,
}

pub(crate) fn devices() -> Vec<JoystickInfo> {
    let mut count = 0;
    // SAFETY: SDL returns count identifiers and transfers ownership of the array.
    unsafe {
        let ids = SDL_GetJoysticks(&mut count);
        if ids.is_null() {
            return vec![];
        }
        let result = std::slice::from_raw_parts(ids, count as usize)
            .iter()
            .map(|&id| {
                let name = SDL_GetJoystickNameForID(id);
                JoystickInfo {
                    id: id.0,
                    name: if name.is_null() {
                        format!("Joystick {}", id.0)
                    } else {
                        CStr::from_ptr(name)
                            .to_string_lossy()
                            .replace([',', '\r', '\n'], " ")
                    },
                    guid: SDL_GetJoystickGUIDForID(id)
                        .data
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                }
            })
            .collect();
        sdl3_sys::stdinc::SDL_free(ids.cast());
        result
    }
}

pub(crate) struct Capture {
    pad: NonNull<SDL_Joystick>,
    axes: Vec<i16>,
    buttons: Vec<bool>,
    hats: Vec<u8>,
}
impl Capture {
    pub fn open(id: u32) -> Option<Self> {
        // SAFETY: a successful open retains a reference until Drop.
        unsafe {
            let pad = NonNull::new(SDL_OpenJoystick(SDL_JoystickID(id)))?;
            let p = pad.as_ptr();
            Some(Self {
                pad,
                axes: (0..SDL_GetNumJoystickAxes(p))
                    .map(|i| SDL_GetJoystickAxis(p, i))
                    .collect(),
                buttons: (0..SDL_GetNumJoystickButtons(p))
                    .map(|i| SDL_GetJoystickButton(p, i))
                    .collect(),
                hats: (0..SDL_GetNumJoystickHats(p))
                    .map(|i| SDL_GetJoystickHat(p, i))
                    .collect(),
            })
        }
    }
    pub fn read(&mut self, axis: bool, trigger: bool) -> Result<Option<String>, String> {
        let p = self.pad.as_ptr();
        // SAFETY: the joystick is retained and indices come from its control counts.
        unsafe {
            if !SDL_JoystickConnected(p) {
                return Err("Joystick disconnected".into());
            }
            if !axis || trigger {
                for (i, old) in self.buttons.iter_mut().enumerate() {
                    let down = SDL_GetJoystickButton(p, i as i32);
                    if down && !*old {
                        return Ok(Some(format!("b{i}")));
                    }
                    *old = down;
                }
                for (i, old) in self.hats.iter_mut().enumerate() {
                    let hat = SDL_GetJoystickHat(p, i as i32);
                    if hat.is_power_of_two() && *old == 0 {
                        return Ok(Some(format!("h{i}.{hat}")));
                    }
                    *old = hat;
                }
            }
            for (i, &rest) in self.axes.iter().enumerate() {
                if let Some(binding) =
                    axis_binding(i, rest, SDL_GetJoystickAxis(p, i as i32), axis && !trigger)
                {
                    return Ok(Some(binding));
                }
            }
        }
        Ok(None)
    }
}
fn axis_binding(index: usize, rest: i16, value: i16, stick: bool) -> Option<String> {
    let delta = i32::from(value) - i32::from(rest);
    if delta.abs() < 16000 {
        return None;
    }
    if stick || rest.unsigned_abs() > 24000 {
        Some(format!("a{index}{}", if delta < 0 { "~" } else { "" }))
    } else {
        Some(format!("{}a{index}", if delta < 0 { "-" } else { "+" }))
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: release exactly the reference acquired by open.
        unsafe { SDL_CloseJoystick(self.pad.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_filters_noise_and_distinguishes_sticks_and_split_triggers() {
        assert_eq!(axis_binding(0, 20, 200, true), None);
        for (rest, value, stick, expected) in [
            (0, -25000, true, "a2~"),
            (0, 25000, true, "a2"),
            (0, -25000, false, "-a2"),
            (0, 25000, false, "+a2"),
            (i16::MIN, i16::MAX, false, "a2"),
        ] {
            assert_eq!(
                axis_binding(2, rest, value, stick).as_deref(),
                Some(expected)
            );
        }
    }
}
