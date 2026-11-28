//! The globe on a developer's own machine, without a Hub: the server's app origin at
//! `http://localhost:8809`, behind the SDK's own authentication with the test Hub's
//! tokens, forwarding to Google with the key in `GOOGLE_MAPS_API_KEY`. The sessions it
//! opens are printed, not recorded.
//!
//! ```sh
//! openshell/run's globe steps, or any build of target/globe, then:
//! GOOGLE_MAPS_API_KEY=… cargo run -p veoveo-mcp-earth --example local_globe
//! ```
//!
//! This holds a real key in the process, which the factory never does: use it with your
//! own key on your own machine only.
use std::{net::SocketAddr, sync::Arc};

use axum::{extract::Request, http::header, middleware::Next, response::Response};
use futures::future::BoxFuture;
use veoveo_hub_sdk::{
    hosting::{
        Hosted,
        testing::{self, TestHub},
    },
    registration::AppOrigin,
};
use veoveo_mcp_earth::{
    contract::EarthPermission,
    globe,
    mcp::{EarthMcp, app_document},
    tiles::{Forwarder, GOOGLE_TILES, SessionLedger},
};
use veoveo_usage::UsageActor;

const PORT: u16 = 8809;

struct Printed;
impl SessionLedger for Printed {
    fn record(&self, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        println!(
            "a Map Tiles session opened for {}",
            actor.principal.as_str()
        );
        Box::pin(async { Ok(()) })
    }
}

fn server(
    origin: &AppOrigin,
    forwarder: Option<Forwarder>,
) -> anyhow::Result<veoveo_hub_sdk::hosting::HostedServer> {
    let app = app_document()?;
    let mcp_origin = Some(origin.clone());
    let mut builder = testing::for_domain::<EarthMcp>()
        .handler(move || Hosted::new(EarthMcp::new(app.clone(), mcp_origin.clone())))
        .app_origin(Some(origin.clone()));
    if let Some(forwarder) = forwarder {
        let directory =
            std::env::var("VEOVEO_GLOBE_DIRECTORY").unwrap_or_else(|_| "target/globe".to_owned());
        builder = builder
            .authenticated_routes(globe::router(std::path::Path::new(&directory), forwarder));
    }
    Ok(builder.build())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let origin = AppOrigin::parse(&format!("http://localhost:{PORT}"))?;
    let forwarder = Forwarder::new(
        url::Url::parse(GOOGLE_TILES)?,
        std::env::var("GOOGLE_MAPS_API_KEY").ok(),
        Arc::new(Printed),
    )?;
    // One server mints the test user's tokens; the other serves, behind the SDK's checks.
    let tokens = Arc::new(
        TestHub::new(server(&origin, None)?).granting([EarthPermission::GlobeView.name()]),
    );
    let router = server(&origin, Some(forwarder))?
        .into_router()
        .layer(axum::middleware::from_fn(
            move |mut request: Request, next: Next| {
                let tokens = tokens.clone();
                async move {
                    let bearer = format!("Bearer {}", tokens.token());
                    request.headers_mut().insert(
                        header::AUTHORIZATION,
                        bearer.parse().expect("a bearer header"),
                    );
                    let response: Response = next.run(request).await;
                    response
                }
            },
        ));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], PORT))).await?;
    println!("the globe: {origin}/");
    axum::serve(listener, router).await?;
    Ok(())
}
