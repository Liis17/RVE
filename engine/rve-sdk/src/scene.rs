//! Runtime wind shared by all scripts in the current scene.
pub use crate::abi::RveWind as Wind;
use crate::abi::{RveHost, RveStatus, RveWind};
/// Omitted fields preserve the current (including staged) value.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindUpdate {
    pub direction: Option<f32>,
    pub strength: Option<f32>,
    pub gust_strength: Option<f32>,
    pub gust_frequency: Option<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    Rejected,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "scene wind requires an ABI 34 host",
            Self::Rejected => "wind update rejected: direction must be finite, strength 0..=50, gust_strength 0..=1, gust_frequency 0..=4; all fields must be finite and the phase must allow writes",
        })
    }
}
impl std::error::Error for Error {}
pub struct Scene<'a> {
    pub(crate) host: &'a RveHost,
}
impl Scene<'_> {
    /// Reads staged wind. Panics without a supporting active host.
    pub fn wind(&self) -> Wind {
        let callback = self.host.scene_wind.expect("scene wind requires ABI 34");
        let mut wind = Wind::default();
        // SAFETY: the context and output live for this synchronous call.
        assert!(
            unsafe { callback(self.host.call_ctx(), &mut wind) },
            "scene wind requires an active world"
        );
        wind
    }
    /// Atomically stages selected fields. Empty updates preserve all values.
    pub fn set_wind(&self, update: WindUpdate) -> Result<(), Error> {
        let callback = self.host.scene_set_wind.ok_or(Error::Unavailable)?;
        let values = [
            update.direction,
            update.strength,
            update.gust_strength,
            update.gust_frequency,
        ];
        let mask = values
            .iter()
            .enumerate()
            .fold(0, |mask, (i, v)| mask | (u32::from(v.is_some()) << i));
        let wind = RveWind {
            direction: update.direction.unwrap_or_default(),
            strength: update.strength.unwrap_or_default(),
            gust_strength: update.gust_strength.unwrap_or_default(),
            gust_frequency: update.gust_frequency.unwrap_or_default(),
        };
        // SAFETY: the context and update live for this synchronous call.
        if unsafe { callback(self.host.call_ctx(), mask, &wind) } == RveStatus::Ok as u32 {
            Ok(())
        } else {
            Err(Error::Rejected)
        }
    }
}
