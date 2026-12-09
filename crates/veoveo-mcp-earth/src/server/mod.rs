//! The hosted process: register with the Hub, connect with the registration's database
//! login, hold a process instance and declare the usage kinds, then serve MCP under the
//! mount and the globe on the app origin until SIGTERM or Ctrl-C or until the instance
//! loses its lock. Process stop preserves native resume credentials.
mod config;
mod registration;

use std::{net::SocketAddr, sync::Arc};

use anyhow::{Context, Result};
use clap::Parser;
use veoveo_hub_sdk::{
    PublicDeployment, TelemetryGuard,
    hosting::{Hosted, HostedServer, ServerCalls},
    init_server_telemetry,
};
use veoveo_store::{Instance, PlatformStore, StoreConfig};
use veoveo_usage::UsageStore;

use crate::{
    globe,
    mcp::{self, EarthMcp},
    models::Models,
    places::Geocoder,
    scenes::Scenes,
    tiles::Forwarder,
    usage::{EarthUsage, LedgerStore},
};

use config::Args;

pub async fn run() -> Result<()> {
    veoveo_hub_sdk::tls::install().context("installing the Veoveo TLS profile")?;
    let _ = dotenvy::dotenv();
    let args = Args::parse();
    let deployment = args.public_deployment()?;
    let declaration = mcp::registration(&deployment, args.deployment_id)?;
    mcp::REGISTRATION
        .set(declaration.clone())
        .map_err(|_| anyhow::anyhow!("the registration was declared twice"))?;
    mcp::force_setup();
    if args.describe_registration {
        let metadata = registration::prepare(&args, declaration)?;
        serde_json::to_writer_pretty(std::io::stdout().lock(), &metadata)?;
        println!();
        return Ok(());
    }
    let _telemetry: TelemetryGuard =
        init_server_telemetry("veoveo-mcp-earth", "info,veoveo_mcp_earth=debug")?;
    let app = mcp::app_document().context("building the App's document")?;
    let registered = registration::register(&args, declaration).await?;
    let registration::Registered {
        client,
        registration,
        metadata,
        key,
        http,
    } = registered;
    let calls = ServerCalls::discover(&registration, &metadata, &key, http.clone())
        .await
        .context("discovering the Hub's token endpoint")?;
    // Process stop preserves saved native registration; explicit retirement and the
    // Hub's existing orphan grace remain separate.
    let issued = registration.clone();
    let mut served = None;
    let maintained = client
        .maintain(registration, async {
            served = Some(serve(&args, &deployment, &issued, http, calls, app).await);
        })
        .await;
    if let Err(error) = maintained {
        tracing::warn!(%error, "registration lifecycle failed");
    }
    served.context("the registration ended before serving finished")?
}

/// Connect with the registration's database login, declare the usage kinds and serve
/// until SIGTERM or Ctrl-C, or until the process instance loses its lock.
async fn serve(
    args: &Args,
    deployment: &PublicDeployment,
    registration: &veoveo_hub_sdk::registration::client::Registration,
    http: reqwest::Client,
    calls: ServerCalls,
    app: veoveo_hub_sdk::apps::AppHtml,
) -> Result<()> {
    let grant = registration
        .database()
        .context("the Hub issued no database login")?;
    let store = PlatformStore::connect(
        StoreConfig::builder(grant.url.as_str(), grant.password.clone())
            .username(grant.username.as_str())
            .build()?,
    )
    .await
    .context("connecting to the installation database")?;
    let instance = Arc::new(
        Instance::start(&store, &crate::server())
            .await
            .context("starting the process instance")?,
    );
    let usage = UsageStore::new(store.clone());
    let kinds: Vec<_> = EarthUsage::ALL
        .iter()
        .map(|kind| kind.declaration())
        .collect();
    usage
        .declare_as_server(&kinds)
        .await
        .context("declaring the usage kinds")?;
    let origin = registration.app_origin().cloned();
    match &origin {
        Some(origin) => tracing::info!(%origin, "serving the globe on the app origin"),
        None => tracing::warn!("the Hub named no app origin; the globe is not served"),
    }
    if args.google_maps_api_key.is_none() {
        tracing::warn!(
            provider = crate::tiles::PROVIDER,
            "no GOOGLE_MAPS_API_KEY: the Map Tiles provider is not attached, and the forwarder answers 503"
        );
    }
    let ledger = Arc::new(LedgerStore(usage));
    let forwarder = Forwarder::new(
        args.tiles_upstream.clone(),
        args.google_maps_api_key.clone(),
        ledger.clone(),
    )?;
    let geocoder = Geocoder::new(
        args.places_upstream.clone(),
        args.google_maps_api_key.clone(),
        ledger,
    )?;
    let models = Models::new(
        args.hub_issuer
            .clone()
            .context("serving requires a Hub issuer")?,
        Some(calls.clone()),
    )?;
    // One set of scenes: the app origin's channels and `edit_scene`'s edits.
    let scenes = Scenes::default();
    let domain = EarthMcp::new(app, origin.clone())
        .with_geocoder(geocoder.clone())
        .with_scenes(
            scenes.clone(),
            crate::fetch::Fetcher::new(
                args.hub_issuer
                    .clone()
                    .context("serving requires a Hub issuer")?,
                Some(calls.clone()),
            )?,
        );
    let ready_instance = instance.clone();
    let simulation = crate::simulation::Simulation::new(calls.clone(), http.clone());
    let hosted = HostedServer::for_domain::<EarthMcp>()
        .deployment(deployment, args.allow_loopback_hosts)?
        .allowed_hosts(args.allowed_hosts.iter().cloned())
        .internal_trust(registration.access_tokens(), http)?
        .handler(move || Hosted::new(domain.clone()))
        .calls(calls)
        .authenticated_routes(
            globe::router(&args.globe_directory, forwarder, geocoder, scenes, models)
                .merge(simulation.router()),
        )
        .app_origin(origin)
        // The SDK's anonymous /readyz is installed only after native registration,
        // the database connection and the usage declaration succeeded.
        .readiness(move || {
            let instance = ready_instance.clone();
            async move { !instance.is_lost() }
        })
        .build();
    let served = tokio::select! {
        served = hosted.serve(SocketAddr::from(([0, 0, 0, 0], args.port))) => served,
        () = instance.lost() => Err(anyhow::anyhow!("the process instance lost its lock")),
    };
    if let Err(error) = instance.shutdown().await {
        tracing::warn!(%error, "the process instance did not stop cleanly");
    }
    store.close().await;
    served
}
