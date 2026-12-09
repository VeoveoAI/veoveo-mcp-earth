//! The Earth server's library. The `contract` feature holds the server's public types;
//! the default `server` feature adds the hosted server: MCP through the SDK, the App that
//! opens the globe, the globe's files on the server's app origin, the forwarder that
//! carries the globe's Map Tiles requests to Google with the installation's key, the
//! place search through Google's Geocoding API, the scenes' channels and the edits a Rhai
//! script makes to them with the files it fetches, and the models they name, read from their
//! URLs as the person.

#[cfg(feature = "contract")]
pub mod contract;

#[cfg(feature = "server")]
pub mod edit;
#[cfg(feature = "server")]
pub mod fetch;
#[cfg(feature = "server")]
pub mod globe;
#[cfg(feature = "server")]
pub mod mcp;
#[cfg(feature = "server")]
pub mod models;
#[cfg(feature = "server")]
pub mod places;
#[cfg(feature = "server")]
pub mod scenes;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
mod simulation;
#[cfg(feature = "server")]
pub mod tiles;
#[cfg(feature = "server")]
pub mod usage;

#[cfg(feature = "contract")]
use veoveo_types::ServerSlug;

/// The component name, taken from the crate name.
pub fn component() -> &'static str {
    env!("CARGO_PKG_NAME")
}

/// The server's slug, which names its schema `earth`, its roles, its URI scheme, its
/// usage kinds and its app origin.
#[cfg(feature = "contract")]
pub fn server() -> ServerSlug {
    ServerSlug::parse("earth").expect("Earth's slug")
}

#[cfg(test)]
mod tests {
    #[test]
    fn component_is_the_crate_name() {
        assert_eq!(super::component(), "veoveo-mcp-earth");
    }
}
