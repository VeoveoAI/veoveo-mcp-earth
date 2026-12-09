//! The server's resource addresses under the `earth` scheme. The route declaration owns
//! each shape and its typed parameters; the shared URI machinery owns encoding and
//! parsing, so no address is built or split by hand.
use std::{borrow::Cow, error::Error, fmt};

use veoveo_types::{ResourceFieldCodec, ResourceRouteError, ResourceUriError, Vocabulary};

/// A resource address that failed admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarthResourceError {
    Uri(ResourceUriError),
    UnknownResource,
}

impl fmt::Display for EarthResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uri(error) => error.fmt(f),
            Self::UnknownResource => f.write_str("unknown or noncanonical earth resource address"),
        }
    }
}

impl Error for EarthResourceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Uri(error) => Some(error),
            Self::UnknownResource => None,
        }
    }
}

impl From<ResourceUriError> for EarthResourceError {
    fn from(error: ResourceUriError) -> Self {
        Self::Uri(error)
    }
}

/// A document the server embeds and serves under `earth://docs/{doc_id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Vocabulary)]
pub enum EarthDocument {
    /// The agent work manual, `AGENTS.md`.
    Agents,
    /// The design, `DESIGN.md`.
    Design,
}

/// A resource of the server.
#[veoveo_types::resource_address(routes(EarthAddresses), schema = derived, wire, parse = borrowed, display)]
pub enum EarthResource {
    #[resource(template = "earth://docs")]
    Docs,
    #[resource(template = "earth://docs/{doc_id}")]
    Document(#[resource(variable = "doc_id", codec = EarthFieldCodec)] EarthDocument),
    #[resource(template = "earth://contract")]
    Contract,
    #[resource(template = "earth://rhai/scene-edit")]
    SceneEditScript,
}

fn route_error(error: ResourceRouteError) -> EarthResourceError {
    match error {
        ResourceRouteError::Uri(error) => EarthResourceError::Uri(error),
        _ => EarthResourceError::UnknownResource,
    }
}

struct EarthFieldCodec;

impl ResourceFieldCodec<EarthDocument> for EarthFieldCodec {
    type Error = EarthResourceError;
    fn parse(value: &str) -> Result<EarthDocument, Self::Error> {
        value
            .parse()
            .map_err(|_| EarthResourceError::UnknownResource)
    }
    fn text(value: &EarthDocument) -> Cow<'_, str> {
        value.as_str().into()
    }
}

#[doc(hidden)]
pub struct EarthAddresses;
impl veoveo_types::ResourceProfile for EarthAddresses {
    type Error = EarthResourceError;
    const PROFILE: veoveo_types::ResourceProfileSpec<Self::Error> =
        veoveo_types::ResourceProfileSpec {
            route_error: |_, error| route_error(error),
        };
}

#[cfg(test)]
mod tests {
    use super::*;
    use veoveo_types::ResourceAddress;

    #[test]
    fn addresses_round_trip_through_their_routes() {
        for uri in [
            "earth://docs",
            "earth://docs/agents",
            "earth://docs/design",
            "earth://contract",
            "earth://rhai/scene-edit",
        ] {
            let address =
                EarthResource::parse(uri).unwrap_or_else(|error| panic!("{uri}: {error}"));
            assert_eq!(address.to_uri().unwrap().as_str(), uri);
        }
    }

    #[test]
    fn malformed_addresses_are_refused() {
        for uri in [
            "earth://docs/unknown",
            "earth://docs/agents/extra",
            "earth://other",
            "earth://contract?x=1",
            "usd://docs",
        ] {
            assert!(EarthResource::parse(uri).is_err(), "{uri}");
        }
    }
}
