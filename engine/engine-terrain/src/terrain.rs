use crate::TerrainError;

pub fn quantize_height(meters: f64, height_step: f64) -> Result<i64, TerrainError> {
    if !meters.is_finite() || !height_step.is_finite() || height_step <= 0.0 {
        return Err(TerrainError::HeightOutOfRange);
    }
    let quanta = (meters / height_step).round();
    if !quanta.is_finite() || quanta < f64::from(i32::MIN) || quanta > f64::from(i32::MAX) {
        return Err(TerrainError::HeightOutOfRange);
    }
    Ok(quanta as i64)
}
