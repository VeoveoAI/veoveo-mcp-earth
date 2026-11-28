//! What the server records in the usage ledger: the Google requests that are billed. Each is
//! recorded for the person whose forwarded token came with it, before the request is sent,
//! and a record the ledger refuses refuses the request.
use futures::future::BoxFuture;
use veoveo_usage::{
    ChargePeriod, Quantity, ServiceCategory, UsageActor, UsageDraft, UsageKind,
    UsageKindDeclaration, UsagePhase, UsageSourceId, UsageStore, UsageUnit,
};

/// The server's usage kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarthUsage {
    /// A Map Tiles root request that opens a session, which Google bills.
    MapTilesSession,
    /// A Geocoding API request, which Google bills.
    GeocodingRequest,
}

impl EarthUsage {
    pub const ALL: [Self; 2] = [Self::MapTilesSession, Self::GeocodingRequest];

    pub fn kind(self) -> UsageKind {
        UsageKind::parse(match self {
            Self::MapTilesSession => "earth.map_tiles_session",
            Self::GeocodingRequest => "earth.geocoding_request",
        })
        .expect("Earth's usage kind")
    }

    /// The word a record's source names it by.
    fn source(self) -> &'static str {
        match self {
            Self::MapTilesSession => "session",
            Self::GeocodingRequest => "geocoding",
        }
    }

    pub fn declaration(self) -> UsageKindDeclaration {
        UsageKindDeclaration {
            kind: self.kind(),
            service_category: ServiceCategory::Other,
            unit: UsageUnit::requests(),
            monetary: false,
        }
    }
}

/// Where the server records its billed requests.
pub trait UsageRecorder: Send + Sync + 'static {
    fn record(&self, usage: EarthUsage, actor: UsageActor) -> BoxFuture<'_, Result<(), String>>;
}

/// The usage ledger through the server's own database login.
#[derive(Clone)]
pub struct LedgerStore(pub UsageStore);

impl UsageRecorder for LedgerStore {
    fn record(&self, usage: EarthUsage, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let source =
                UsageSourceId::parse(format!("earth:{}:{}", usage.source(), uuid::Uuid::now_v7()))
                    .map_err(|error| error.to_string())?;
            let draft = UsageDraft::builder(
                usage.kind(),
                UsagePhase::Actual,
                actor,
                Quantity::whole(1),
                source,
                ChargePeriod::at(chrono::Utc::now()),
            )
            .build()
            .map_err(|error| error.to_string())?;
            self.0
                .append_as_server(&[draft])
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_kinds_are_the_servers_own() {
        for usage in EarthUsage::ALL {
            let declaration = usage.declaration();
            assert_eq!(declaration.kind.owner(), crate::server().as_str());
            assert!(!declaration.monetary);
        }
        assert_ne!(
            EarthUsage::MapTilesSession.kind(),
            EarthUsage::GeocodingRequest.kind()
        );
    }
}
