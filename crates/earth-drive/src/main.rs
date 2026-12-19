//! Earth's reference driver: a Rhai flight script says which entities exist and where each
//! one is at a time, and the driver sends them to a scene on Earth's app origin, as the
//! person whose sign-in the SDK's command line keeps (`veoveo-hub-sdk-cli login`). Only
//! Ctrl-C stops it. When its connection ends it joins again at once, with the same clock;
//! when a join fails, or the sign-in gives no token, it tries again after a pause that
//! starts at a second and doubles up to 30 seconds, so it rides out a Hub restart, a lost
//! network and an ended sign-in, which a new `login` resumes.
//!
//! ```text
//! earth-drive flights/circle.rhai --scene flight-1 \
//!     --origin https://earth.apps.example --hub https://hub.example \
//!     --model https://models.example/rq-180.glb
//! ```
mod flight;

use std::{fmt, io::Read as _, path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use earth_scene::{EntityId, Message, Model, SceneName};
use futures::{SinkExt as _, StreamExt as _};
use tokio::{net::TcpStream, time::Instant};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{
        Error as SocketError, Message as Frame,
        client::IntoClientRequest as _,
        http::{HeaderValue, StatusCode},
    },
};
use url::Url;
use veoveo_hub_sdk::{HubProfileId, client::BearerSource as _};
use veoveo_hub_sdk_cli::grant::{GrantBearer, GrantStore};

use flight::Flight;

/// The pause after a first failed join; it doubles after each further one.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
/// The longest pause between joins.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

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
    /// The model `model()` names in the script: the URL of a glTF binary file.
    #[arg(long)]
    model: Option<String>,
    /// Poses a second for each entity.
    #[arg(long, default_value_t = 30)]
    rate: u32,
    /// The folder of the command line's sign-ins; its own by default.
    #[arg(long)]
    grants: Option<PathBuf>,
}

/// The model at the URL `value`.
fn model(value: &str) -> Result<Model> {
    Ok(Model::new(value)?)
}

#[tokio::main]
async fn main() -> Result<()> {
    veoveo_hub_sdk::tls::install().context("installing the Veoveo TLS profile")?;
    let args = Args::parse();
    let scene = SceneName::parse(&args.scene)?;
    let model = args.model.as_deref().map(model).transpose()?;
    let host = earth_scene::script::runtime::Host::Flight;
    let source_limit = u64::from(
        host.profile().phases[host.phase()]
            .limits
            .source_bytes
            .get(),
    );
    let mut source = String::new();
    std::fs::File::open(&args.script)
        .with_context(|| format!("reading {}", args.script.display()))?
        .take(source_limit + 1)
        .read_to_string(&mut source)
        .with_context(|| format!("reading {}", args.script.display()))?;
    anyhow::ensure!(
        source.len() as u64 <= source_limit,
        "flight script exceeds its source byte limit"
    );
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
    let mut pause = Pause::default();
    // The last failure told, so a failure that repeats is told once.
    let mut told: Option<String> = None;
    // When the driver last left the scene.
    let mut left: Option<Instant> = None;
    loop {
        let joined = tokio::select! {
            joined = join(&bearer, &url) => joined,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        match joined {
            Ok(socket) => {
                match left.take() {
                    Some(left) => say(format_args!(
                        "joined {url} again, {:.1} s after leaving it",
                        left.elapsed().as_secs_f64()
                    )),
                    None => say(format_args!("joined {url}")),
                }
                pause = Pause::default();
                told = None;
                let flown = tokio::select! {
                    flown = fly(socket, &mut flight, &entities, &ids, started, period) => flown,
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                };
                left = Some(Instant::now());
                match flown {
                    Ok(()) => say(format_args!("the scene's connection ended; joining again")),
                    Err(error) => say(format_args!("{error:#}; joining again")),
                }
            }
            Err(failed) => {
                if failed.unauthorized {
                    // The Hub no longer admits the token: the next join asks for a renewed one.
                    bearer.forget_caller();
                }
                left.get_or_insert_with(Instant::now);
                if told.as_deref() != Some(failed.reason.as_str()) {
                    say(format_args!(
                        "{}; trying again, at least every {} s",
                        failed.reason,
                        LONGEST_PAUSE.as_secs()
                    ));
                    told = Some(failed.reason);
                }
                tokio::select! {
                    () = tokio::time::sleep(pause.next()) => {}
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                }
            }
        }
    }
}

/// One line on standard error, after the UTC time.
fn say(line: fmt::Arguments<'_>) {
    eprintln!(
        "{} {line}",
        chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ")
    );
}

/// The pauses between failed joins: `FIRST_PAUSE`, doubling up to `LONGEST_PAUSE`.
#[derive(Default)]
struct Pause {
    failures: u32,
}

impl Pause {
    fn next(&mut self) -> Duration {
        let wait = FIRST_PAUSE
            .saturating_mul(2_u32.saturating_pow(self.failures))
            .min(LONGEST_PAUSE);
        self.failures = self.failures.saturating_add(1);
        wait
    }
}

/// A join that failed: why, and whether the Hub refused the token.
struct Failed {
    reason: String,
    unauthorized: bool,
}

impl Failed {
    fn because(reason: String) -> Self {
        Self {
            reason,
            unauthorized: false,
        }
    }
}

/// The scene's connection, opened with the sign-in's token.
async fn join(bearer: &GrantBearer, url: &Url) -> Result<Socket, Failed> {
    let token = bearer
        .caller_bearer()
        .await
        .map_err(|error| Failed::because(format!("the sign-in gave no token: {error}")))?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|error| Failed::because(format!("joining {url}: {error}")))?;
    let authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| Failed::because("the sign-in's token is no header value".to_owned()))?;
    request.headers_mut().insert("authorization", authorization);
    // Each pose is a small frame sent on its own: without Nagle's algorithm, which would hold
    // one back until the last is acknowledged and send them together.
    match tokio_tungstenite::connect_async_with_config(request, None, true).await {
        Ok((socket, _)) => Ok(socket),
        Err(SocketError::Http(response)) => Err(Failed {
            reason: format!("joining {url}: the Hub answered {}", response.status()),
            unauthorized: response.status() == StatusCode::UNAUTHORIZED,
        }),
        Err(error) => Err(Failed::because(format!("joining {url}: {error}"))),
    }
}

/// One connection: describe every entity, then send each one's pose every `period` on the
/// driver's clock, until the connection ends.
async fn fly(
    socket: Socket,
    flight: &mut Flight,
    entities: &[Message],
    ids: &[EntityId],
    started: Instant,
    period: Duration,
) -> Result<()> {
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
                        say(format_args!("the scene refused a message: {}", refusal.detail));
                    }
                }
                Some(Ok(Frame::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_double_from_a_second_up_to_thirty() {
        let mut pause = Pause::default();
        let waits: Vec<u64> = (0..8).map(|_| pause.next().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
    }
}
