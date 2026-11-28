//! The server as a provider other servers' typed calls name.
use veoveo_hub_sdk::calls::ProviderContract;
use veoveo_types::ServerSlug;

pub struct EarthProvider;
impl ProviderContract for EarthProvider {
    fn slug() -> ServerSlug {
        crate::server()
    }
}
