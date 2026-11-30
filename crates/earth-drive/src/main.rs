//! Earth's reference driver: a Rhai flight script says which entities exist and where each
//! one is at a time, and the driver sends them to a scene on Earth's app origin, as the
//! person whose sign-in the SDK's command line keeps (`veoveo-hub-sdk-cli login`). The
//! Hub closes the connection when that sign-in's access token expires; the driver then
//! takes a renewed one and joins again, with the same clock, until Ctrl-C.
//!
//! ```text
//! earth-drive flights/circle.rhai --scene flight-1 \
//!     --origin https://earth.apps.example --hub https://hub.example \
//!     --model 0123456789abcdef0123456789abcdef/main/models/rq-180.glb
//! ```
mod flight;

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use clap::Parser;
use earth_scene::{EntityId, Message, ModelRef, SceneName};
use futures::{SinkExt as _, StreamExt as _};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{
    Message as Frame, client::IntoClientRequest as _, http::HeaderValue,
};
use url::Url;
use veoveo_hub_sdk::{HubProfileId, client::BearerSource as _};
use veoveo_hub_sdk_cli::grant::{GrantBearer, GrantStore};

use flight::Flight;

/// How long the driver waits before joining again after a connection ends.
const REJOIN: Duration = Duration::from_secs(2);

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// The flight script, Rhai with `entities()` and `pose(id, t)`.
    script: PathBuf,
    /// The scene to feed: 1 to 64 lowercase letters, digits or `-`.
    #[arg(long)]
    scene: String,
    /// Earth's app origin, such as `https://earth.apps.example`.
    #[arg(long, env = "EARTH_ORIGIN")]
    origin: Url,
    /// The Hub whose sign-in the SDK's command line keeps.
    #[arg(long, env = "VEOVEO_HUB")]
    hub: Url,
    /// The profile of that sign-in.
    #[arg(long, default_value = "local")]
    profile: String,
    /// The model `model()` names in the script: `{repository id}/{branch}/{path}` in Lore.
    #[arg(long)]
    model: Option<String>,
    /// Poses a second for each entity.
    #[arg(long, default_value_t = 30)]
    rate: u32,
    /// The folder of the command line's sign-ins; its own by default.
    #[arg(long)]
    grants: Option<PathBuf>,
}

/// `{repository}/{branch}/{path}`, with the branch one segment.
fn model(value: &str) -> Result<ModelRef> {
    let mut parts = value.splitn(3, '/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(repository), Some(branch), Some(path)) => {
            Ok(ModelRef::new(repository, branch, path)?)
        }
        _ => bail!("a model is `{{repository id}}/{{branch}}/{{path}}`"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args = Args::parse();
    let scene = SceneName::parse(&args.scene)?;
    let model = args.model.as_deref().map(model).transpose()?;
    let source = std::fs::read_to_string(&args.script)
        .with_context(|| format!("reading {}", args.script.display()))?;
    let mut flight = Flight::new(&source, model)?;
    let entities = flight.entities()?;
    let ids: Vec<EntityId> = entities
        .iter()
        .filter_map(|message| match message {
            Message::Entity(entity) => Some(entity.id.clone()),
            _ => None,
        })
        .collect();
    // Prove every entity's first pose before anything is sent.
    for id in &ids {
        flight.pose(id, 0.0)?;
    }
    let grants = match &args.grants {
        Some(directory) => GrantStore::new(directory),
        None => GrantStore::new(GrantStore::default_directory(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )?),
    };
    let oauth = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let bearer = GrantBearer::load(
        grants,
        &args.hub,
        &HubProfileId::parse(args.profile.as_str())
            .map_err(|error| anyhow!("the profile: {error}"))?,
        oauth,
    )?;
    let mut url = args.origin.clone();
    url.set_scheme(if args.origin.scheme() == "http" {
        "ws"
    } else {
        "wss"
    })
    .map_err(|()| anyhow!("the origin is http or https"))?;
    url.set_path(&format!("/scenes/{scene}"));
    let started = Instant::now();
    let period = Duration::from_secs(1) / args.rate.clamp(1, 60);
    loop {
        let token = bearer
            .caller_bearer()
            .await
            .map_err(|error| anyhow!("the sign-in gave no token: {error}"))?;
        let flown = tokio::select! {
            flown = fly(&url, token.expose(), &mut flight, &entities, &ids, started, period) => flown,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        match flown {
            Ok(()) => eprintln!("the scene's connection ended; joining again"),
            Err(error) => eprintln!("{error:#}; joining again"),
        }
        tokio::select! {
            () = tokio::time::sleep(REJOIN) => {}
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

/// One connection: describe every entity, then send each one's pose every `period` on the
/// driver's clock, until the connection ends.
async fn fly(
    url: &Url,
    token: &str,
    flight: &mut Flight,
    entities: &[Message],
    ids: &[EntityId],
    started: Instant,
    period: Duration,
) -> Result<()> {
    let mut request = url.as_str().into_client_request()?;
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}"))?,
    );
    // Each pose is a small frame sent on its own: without Nagle's algorithm, which would hold
    // one back until the last is acknowledged and send them together.
    let (socket, _) = tokio_tungstenite::connect_async_with_config(request, None, true)
        .await
        .with_context(|| format!("joining {url}"))?;
    eprintln!("joined {url}");
    let (mut sink, mut stream) = socket.split();
    for entity in entities {
        sink.send(Frame::Text(entity.text().into())).await?;
    }
    let mut ticks = tokio::time::interval(period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                let t = started.elapsed().as_secs_f64();
                for id in ids {
                    let pose = flight.pose(id, t)?;
                    sink.send(Frame::Text(pose.text().into())).await?;
                }
            }
            frame = stream.next() => match frame {
                Some(Ok(Frame::Text(text))) => {
                    if let Ok(Message::Error(refusal)) = Message::parse(text.as_str()) {
                        eprintln!("the scene refused a message: {}", refusal.detail);
                    }
                }
                Some(Ok(Frame::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.into()),
            },
        }
    }
}
