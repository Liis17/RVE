//! DualSense effect packets and slot default lights. Everything here is pure, so tests
//! check the exact bytes without a device.

use rve_sdk::abi::{RVE_PLAYER_LIGHTS_MASK, RVE_TRIGGER_ZONES};
use rve_sdk::{GamepadTrigger, GamepadTriggerEffect};

/// Strongest DualSense trigger force or amplitude.
pub const MAX_TRIGGER_STRENGTH: u8 = 8;

const MODE_OFF: u8 = 0x05;
const MODE_FEEDBACK: u8 = 0x21;
const MODE_WEAPON: u8 = 0x25;
const MODE_VIBRATION: u8 = 0x26;

/// Encodes an adaptive trigger effect as the 11 trigger bytes of the DualSense output report.
/// Values out of range are clamped.
pub fn encode_trigger_effect(effect: GamepadTriggerEffect) -> [u8; 11] {
    encode_range(effect, None)
}

fn encode_range(effect: GamepadTriggerEffect, last_zone: Option<u8>) -> [u8; 11] {
    let end = usize::from(last_zone.unwrap_or(9).min(9));
    let mut bytes = [0; 11];
    match effect {
        GamepadTriggerEffect::Off => bytes[0] = MODE_OFF,
        GamepadTriggerEffect::Feedback { start, strength } => {
            let mut zones = [0; RVE_TRIGGER_ZONES];
            let start = usize::from(start.min(9));
            zones[start..=end.max(start)].fill(strength.clamp(1, MAX_TRIGGER_STRENGTH));
            return encode_trigger_effect(GamepadTriggerEffect::Zones { zones });
        }
        GamepadTriggerEffect::Zones { zones } => {
            let (active, forces) = zone_bits(zones);
            if active == 0 {
                return encode_trigger_effect(GamepadTriggerEffect::Off);
            }
            bytes[0] = MODE_FEEDBACK;
            bytes[1..3].copy_from_slice(&active.to_le_bytes());
            bytes[3..7].copy_from_slice(&forces.to_le_bytes());
        }
        GamepadTriggerEffect::Weapon {
            start,
            end,
            strength,
        } => {
            let start = start.clamp(2, 7);
            let end = end.clamp(start + 1, 8);
            let zones: u16 = (1 << start) | (1 << end);
            bytes[0] = MODE_WEAPON;
            bytes[1..3].copy_from_slice(&zones.to_le_bytes());
            bytes[3] = strength.clamp(1, MAX_TRIGGER_STRENGTH) - 1;
        }
        GamepadTriggerEffect::Vibration {
            start,
            strength,
            frequency,
        } => {
            let mut zones = [0; RVE_TRIGGER_ZONES];
            let start = usize::from(start.min(9));
            zones[start..=end.max(start)].fill(strength.clamp(1, MAX_TRIGGER_STRENGTH));
            let (active, amplitudes) = zone_bits(zones);
            bytes[0] = MODE_VIBRATION;
            bytes[1..3].copy_from_slice(&active.to_le_bytes());
            bytes[3..7].copy_from_slice(&amplitudes.to_le_bytes());
            bytes[9] = frequency.max(1);
        }
    }
    bytes
}

/// Packs per-zone strengths into the active-zone mask and 3-bit values (strength - 1).
fn zone_bits(strengths: [u8; RVE_TRIGGER_ZONES]) -> (u16, u32) {
    let mut active = 0_u16;
    let mut values = 0_u32;
    for (zone, strength) in strengths.into_iter().enumerate() {
        if strength == 0 {
            continue;
        }
        active |= 1 << zone;
        values |= u32::from(strength.min(MAX_TRIGGER_STRENGTH) - 1) << (3 * zone);
    }
    (active, values)
}

/// Size of the DualSense effect state SDL accepts through `SDL_SendGamepadEffect`.
pub const DUALSENSE_EFFECT_SIZE: usize = 47;

const ENABLE1_RIGHT_TRIGGER: u8 = 0x04;
const ENABLE1_LEFT_TRIGGER: u8 = 0x08;
const ENABLE2_PLAYER_LIGHTS: u8 = 0x10;
const RIGHT_TRIGGER_OFFSET: usize = 10;
const LEFT_TRIGGER_OFFSET: usize = 21;
const PLAYER_LIGHTS_OFFSET: usize = 43;
/// Player light flag: switch at once instead of fading.
const PLAYER_LIGHTS_INSTANT: u8 = 0x20;

/// Builds the DualSense effect state that sets one trigger effect. Other fields stay disabled,
/// so the pad keeps its rumble, light and player lights.
pub fn dualsense_trigger_packet(
    trigger: GamepadTrigger,
    effect: GamepadTriggerEffect,
    last_zone: Option<u8>,
) -> [u8; DUALSENSE_EFFECT_SIZE] {
    let mut packet = [0; DUALSENSE_EFFECT_SIZE];
    let (flag, offset) = match trigger {
        GamepadTrigger::Right => (ENABLE1_RIGHT_TRIGGER, RIGHT_TRIGGER_OFFSET),
        GamepadTrigger::Left => (ENABLE1_LEFT_TRIGGER, LEFT_TRIGGER_OFFSET),
    };
    packet[0] = flag;
    packet[offset..offset + 11].copy_from_slice(&encode_range(effect, last_zone));
    packet
}

/// Builds the DualSense effect state that lights the player lights in `mask` (bits 0..=4).
pub fn dualsense_player_lights_packet(mask: u8) -> [u8; DUALSENSE_EFFECT_SIZE] {
    let mut packet = [0; DUALSENSE_EFFECT_SIZE];
    packet[1] = ENABLE2_PLAYER_LIGHTS;
    packet[PLAYER_LIGHTS_OFFSET] = (mask & RVE_PLAYER_LIGHTS_MASK as u8) | PLAYER_LIGHTS_INSTANT;
    packet
}

/// Light colour and player lights SDL gives slot `slot` (0-based) by default, so the engine can
/// restore them after scripts changed them. The values follow SDL's PS5 driver.
pub fn default_slot_lights(slot: usize) -> ([u8; 3], u8) {
    const COLORS: [[u8; 3]; 4] = [
        [0x00, 0x00, 0x40],
        [0x40, 0x00, 0x00],
        [0x00, 0x40, 0x00],
        [0x20, 0x00, 0x20],
    ];
    const LIGHTS: [u8; 4] = [0x04, 0x0A, 0x15, 0x1B];
    let slot = slot % COLORS.len();
    (COLORS[slot], LIGHTS[slot])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_effect_uses_the_off_mode_and_no_parameters() {
        assert_eq!(
            encode_trigger_effect(GamepadTriggerEffect::Off),
            [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn feedback_marks_zones_from_start_with_strength_minus_one() {
        let bytes = encode_trigger_effect(GamepadTriggerEffect::Feedback {
            start: 8,
            strength: 8,
        });
        // Zones 8 and 9 active; each zone carries 7 in its 3-bit slot.
        let forces = (7_u32 << 24) | (7 << 27);
        assert_eq!(bytes[0], 0x21);
        assert_eq!(u16::from_le_bytes([bytes[1], bytes[2]]), 0b11 << 8);
        assert_eq!(
            u32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]),
            forces
        );
        assert_eq!(&bytes[7..], &[0; 4]);
    }

    #[test]
    fn zone_profile_skips_zero_zones_and_an_empty_profile_is_off() {
        let mut strengths = [0; RVE_TRIGGER_ZONES];
        strengths[0] = 1;
        strengths[5] = 4;
        let bytes = encode_trigger_effect(GamepadTriggerEffect::Zones { zones: strengths });
        assert_eq!(u16::from_le_bytes([bytes[1], bytes[2]]), 1 | (1 << 5));
        assert_eq!(
            u32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]),
            3 << 15
        );
        assert_eq!(
            encode_trigger_effect(GamepadTriggerEffect::Zones {
                zones: [0; RVE_TRIGGER_ZONES]
            }),
            encode_trigger_effect(GamepadTriggerEffect::Off)
        );
    }

    #[test]
    fn weapon_sets_start_and_end_zone_bits_and_clamps_the_range() {
        let bytes = encode_trigger_effect(GamepadTriggerEffect::Weapon {
            start: 2,
            end: 6,
            strength: 8,
        });
        assert_eq!(bytes[..4], [0x25, 0b0100_0100, 0, 7]);
        let clamped = encode_trigger_effect(GamepadTriggerEffect::Weapon {
            start: 9,
            end: 1,
            strength: 0,
        });
        // start clamps to 7, end to start + 1 = 8, strength to 1.
        assert_eq!(clamped[..4], [0x25, 0b1000_0000, 0b1, 0]);
    }

    #[test]
    fn range_masks_are_inclusive_for_resistance_and_vibration() {
        for effect in [
            GamepadTriggerEffect::Feedback {
                start: 3,
                strength: 6,
            },
            GamepadTriggerEffect::Vibration {
                start: 3,
                strength: 6,
                frequency: 120,
            },
        ] {
            let bytes = encode_range(effect, Some(5));
            assert_eq!(&bytes[1..3], &[0b111000, 0]);
            assert_eq!(encode_range(effect, Some(3))[1], 8);
            assert_eq!(encode_range(effect, Some(9)), encode_trigger_effect(effect));
        }
    }

    #[test]
    fn vibration_keeps_frequency_in_byte_nine() {
        let bytes = encode_trigger_effect(GamepadTriggerEffect::Vibration {
            start: 9,
            strength: 3,
            frequency: 40,
        });
        assert_eq!(bytes[0], 0x26);
        assert_eq!(u16::from_le_bytes([bytes[1], bytes[2]]), 1 << 9);
        assert_eq!(
            u32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]),
            2 << 27
        );
        assert_eq!(bytes[9], 40);
    }

    #[test]
    fn trigger_packets_enable_only_their_trigger() {
        let right =
            dualsense_trigger_packet(GamepadTrigger::Right, GamepadTriggerEffect::Off, None);
        assert_eq!((right[0], right[1]), (0x04, 0));
        assert_eq!(right[10], 0x05);
        assert_eq!(right[21], 0);
        let left = dualsense_trigger_packet(GamepadTrigger::Left, GamepadTriggerEffect::Off, None);
        assert_eq!((left[0], left[21], left[10]), (0x08, 0x05, 0));
    }

    #[test]
    fn player_lights_packet_masks_five_lights_and_switches_instantly() {
        let packet = dualsense_player_lights_packet(0xFF);
        assert_eq!((packet[0], packet[1]), (0, 0x10));
        assert_eq!(packet[43], 0x1F | 0x20);
    }
}
