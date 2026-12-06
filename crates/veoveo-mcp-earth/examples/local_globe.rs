//! The globe on a developer's own machine, without a Hub: the server's app origin at
//! `http://localhost:8809`, behind the SDK's own authentication with the test Hub's
//! tokens, forwarding to Google with the key in `GOOGLE_MAPS_API_KEY`. The sessions it
//! opens and the searches it sends are printed, not recorded.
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
    places::{GOOGLE_MAPS, Geocoder},
    tiles::{Forwarder, GOOGLE_TILES},
    usage::{EarthUsage, UsageRecorder},
};
use veoveo_usage::UsageActor;

const PORT: u16 = 8809;

struct Printed;
impl UsageRecorder for Printed {
    fn record(&self, usage: EarthUsage, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        println!("{:?} for {}", usage, actor.principal.as_str());
        Box::pin(async { Ok(()) })
    }
}

fn server(
    origin: &AppOrigin,
    google: Option<(Forwarder, Geocoder)>,
) -> anyhow::Result<veoveo_hub_sdk::hosting::HostedServer> {
    let app = app_document()?;
    let mcp_origin = Some(origin.clone());
    let geocoder = google.as_ref().map(|(_, geocoder)| geocoder.clone());
    // Locally there is no Hub token exchange: scenes work, a model or a fetch reads any URL
    // without a token, and a model on the Hub answers 503.
    let scenes = veoveo_mcp_earth::scenes::Scenes::default();
    let models =
        veoveo_mcp_earth::models::Models::new(url::Url::parse("http://localhost/")?, None)?;
    let fetcher =
        veoveo_mcp_earth::fetch::Fetcher::new(url::Url::parse("http://localhost/")?, None)?;
    let edits = scenes.clone();
    let mut builder = testing::for_domain::<EarthMcp>()
        .handler(move || {
            let domain = EarthMcp::new(app.clone(), mcp_origin.clone())
                .with_scenes(edits.clone(), fetcher.clone());
            Hosted::new(match &geocoder {
                Some(geocoder) => domain.with_geocoder(geocoder.clone()),
                None => domain,
            })
        })
        .app_origin(Some(origin.clone()));
    if let Some((forwarder, geocoder)) = google {
        let directory =
            std::env::var("VEOVEO_GLOBE_DIRECTORY").unwrap_or_else(|_| "target/globe".to_owned());
        builder = builder.authenticated_routes(globe::router(
            std::path::Path::new(&directory),
            forwarder,
            geocoder,
            scenes,
            models,
        ));
    }
    Ok(builder.build())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let origin = AppOrigin::parse(&format!("http://localhost:{PORT}"))?;
    let key = std::env::var("GOOGLE_MAPS_API_KEY").ok();
    let forwarder = Forwarder::new(
        url::Url::parse(GOOGLE_TILES)?,
        key.clone(),
        Arc::new(Printed),
    )?;
    let geocoder = Geocoder::new(url::Url::parse(GOOGLE_MAPS)?, key, Arc::new(Printed))?;
    // One server mints the test user's tokens; the other serves, behind the SDK's checks.
    let tokens = Arc::new(
        TestHub::new(server(&origin, None)?).granting([EarthPermission::GlobeView.name()]),
    );
    let router = server(&origin, Some((forwarder, geocoder)))?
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
