//! Finding a place by name or address: the request, the places found, and the view that
//! frames each.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::view::{DEFAULT_RANGE_M, MAX_RANGE_M, View};

/// The longest query, in characters.
pub const MAX_QUERY_CHARS: usize = 200;
/// The most places a search answers.
pub const MAX_PLACES: usize = 5;
/// A place's view stands back this many times the diagonal of its area.
const RANGE_PER_DIAGONAL: f64 = 1.5;
/// The nearest a place's view stands, metres.
const NEAREST_PLACE_M: f64 = 300.0;
/// The farthest: the whole Earth.
const FARTHEST_PLACE_M: f64 = 20_000_000.0;
/// Beyond this range a place's view looks straight down.
const OBLIQUE_UP_TO_M: f64 = 100_000.0;

/// The arguments of `find_place`: a place's name or address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[veoveo_hub_sdk::tool(provider = super::EarthProvider, output = FoundPlaces, name = "find_place")]
pub struct FindPlaceRequest {
    /// A place's name or address, 1 to 200 characters, such as "Eiffel Tower" or
    /// "Stortorget 2, Stockholm".
    #[schemars(length(min = 1, max = 200))]
    pub query: String,
}

impl FindPlaceRequest {
    /// The query, trimmed and checked.
    pub fn query(&self) -> Result<&str, PlaceError> {
        let query = self.query.trim();
        let chars = query.chars().count();
        if chars == 0 || chars > MAX_QUERY_CHARS || query.chars().any(char::is_control) {
            return Err(PlaceError::Query);
        }
        Ok(query)
    }
}

/// A request outside its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error("query must be 1 to 200 characters of text")]
    Query,
}

/// A place found: its address as the place search writes it, its point, and a view that
/// frames it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub address: String,
    pub lat: f64,
    pub lon: f64,
    /// A view of the point, `alt` left to the globe, to pass to `open_view`.
    pub view: View,
}

impl Place {
    /// The place at `lat`, `lon`, framed for an area whose diagonal is `diagonal_m`.
    pub fn framed(address: String, lat: f64, lon: f64, diagonal_m: Option<f64>) -> Option<Self> {
        let view = View::new(lat, lon, None, framing_range(diagonal_m), 0.0, 0.0).ok()?;
        let pitch = if view.range > OBLIQUE_UP_TO_M {
            -90.0
        } else {
            -45.0
        };
        Some(Self {
            address,
            lat,
            lon,
            view: View { pitch, ..view },
        })
    }
}

/// The range that frames an area: one and a half times its diagonal, within bounds.
pub fn framing_range(diagonal_m: Option<f64>) -> f64 {
    diagonal_m
        .filter(|diagonal| diagonal.is_finite() && *diagonal > 0.0)
        .map_or(DEFAULT_RANGE_M, |diagonal| {
            (diagonal * RANGE_PER_DIAGONAL).clamp(NEAREST_PLACE_M, FARTHEST_PLACE_M)
        })
        .min(MAX_RANGE_M)
}

/// What `find_place` returns: up to five places, the likeliest first; none when the place
/// search found nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[derive(veoveo_hub_sdk::SingleOutput)]
pub struct FoundPlaces {
    pub places: Vec<Place>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_trimmed_text_of_bounded_length() {
        let request = |query: &str| FindPlaceRequest {
            query: query.to_owned(),
        };
        assert_eq!(request("  Eiffel Tower ").query(), Ok("Eiffel Tower"));
        assert_eq!(request("   ").query(), Err(PlaceError::Query));
        assert_eq!(request(&"x".repeat(201)).query(), Err(PlaceError::Query));
        assert_eq!(request("a\u{0}b").query(), Err(PlaceError::Query));
        assert!(request(&"é".repeat(200)).query().is_ok());
    }

    #[test]
    fn a_place_is_framed_by_its_area() {
        let tower = Place::framed("Paris".to_owned(), 48.8584, 2.2945, Some(370.0)).unwrap();
        assert_eq!(tower.view.range, 555.0);
        assert_eq!(tower.view.pitch, -45.0);
        assert_eq!(tower.view.alt, None);
        let door = Place::framed("x".to_owned(), 0.0, 0.0, Some(10.0)).unwrap();
        assert_eq!(door.view.range, NEAREST_PLACE_M);
        let country = Place::framed("x".to_owned(), 62.0, 15.0, Some(1_700_000.0)).unwrap();
        assert_eq!(country.view.range, 2_550_000.0);
        assert_eq!(country.view.pitch, -90.0);
        let unknown = Place::framed("x".to_owned(), 1.0, 2.0, None).unwrap();
        assert_eq!(unknown.view.range, DEFAULT_RANGE_M);
        assert!(Place::framed("x".to_owned(), 91.0, 0.0, None).is_none());
    }
}
