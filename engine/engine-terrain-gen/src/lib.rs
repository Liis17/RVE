pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub type Error = String;

mod areas;
mod budget;
pub use budget::GenerationEstimate;
mod geo;
#[cfg(test)]
mod geo_tests;
mod heightmap;
mod noise;
#[cfg(test)]
mod road_tests;
mod settings;

pub(crate) use geo::check_area;
pub use geo::*;
pub use heightmap::Heightmap;
pub use noise::Noise;
pub use settings::*;
pub(crate) use settings::{image_size, range};

mod erosion;
pub use erosion::{
    Coarse, Draft, Generated, ITERATION_RADIUS, Invalidated, Plan, Relief, Tile, prepare,
};

mod rules;
pub use erosion::Progress;
pub use rules::{RuleTarget, apply_foliage, apply_layers, apply_streamed};
