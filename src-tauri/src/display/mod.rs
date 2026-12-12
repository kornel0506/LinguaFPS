pub mod ai;
pub mod effects;
pub mod geometry;
pub mod settings;
pub mod style;
pub mod tracking;

use crate::config::Region;
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualData {
    pub anchor: Option<geometry::Anchor>,
    pub patch: Option<effects::Patch>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<effects::Cover>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protected: Vec<Region>,
    pub detected: Option<style::DetectedStyle>,
    pub viewport_pixels: f64,
    pub safe_area: Option<Region>,
    pub effective_mode: Option<settings::Mode>,
}
