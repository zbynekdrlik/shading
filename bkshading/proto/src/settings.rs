//! The venue's settings the operator changes in the panel (shading#98): today the shutter every
//! camera must run. `GET` / `PUT /api/settings`.

use serde::{Deserialize, Deserializer, Serialize};

/// The route.
pub const SETTINGS_URL: &str = "/api/settings";

/// The refusal word of a `PUT` that is not a [`SettingsPut`].
pub const MALFORMED: &str = "malformed";

/// Who says what the venue's shutter must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingSource {
    /// Chosen in the panel, stored by the service.
    Panel,
    /// The service's config.
    Config,
    /// Nobody: not checked.
    #[default]
    None,
    /// A newer service's word.
    #[serde(other)]
    Unknown,
}

/// The answer of `GET /api/settings`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VenueSettings {
    /// The venue's shutter as a denominator (`60` = 1/60 s); `None` = not checked.
    pub expected_shutter: Option<i64>,
    pub source: SettingSource,
    /// The cameras with their own `expected_shutter` in the config: the venue's does not apply.
    #[serde(default)]
    pub own_cameras: Vec<String>,
}

/// The body of `PUT /api/settings`: a positive denominator, or `null` = do not check. The key must
/// be there: a body without it is no choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPut {
    #[serde(deserialize_with = "shutter_or_off")]
    pub expected_shutter: Option<i64>,
}

/// The answer of a taken `PUT`: the settings now, who asked, and the venue's shutter before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsChanged {
    #[serde(flatten)]
    pub settings: VenueSettings,
    pub caller: String,
    pub previous: Option<i64>,
}

/// A positive denominator or `null`. With `deserialize_with` a missing key is an error, unlike a
/// plain `Option`: "no word" must never read as "do not check".
pub fn shutter_or_off<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<i64>::deserialize(d)?;
    match value {
        Some(v) if v <= 0 => Err(serde::de::Error::custom(format!(
            "shutter {v} must be a positive denominator (60 = 1/60 s)"
        ))),
        _ => Ok(value),
    }
}
