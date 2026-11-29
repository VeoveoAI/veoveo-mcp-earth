//! A scene's channel over real WebSockets, behind the SDK's authentication: a driver's
//! entities reach a page that joins later, poses follow, a refusal names its cause, a
//! camera script reaches the others, and the driver's leaving removes its entities.
use std::{net::SocketAddr, time::Duration};

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest as _, http::HeaderValue},
};
use veoveo_hub_sdk::hosting::{
    Hosted, HostedServer,
    testing::{self, TestHub},
};
use veoveo_mcp_earth::{contract::EarthPermission, mcp::EarthMcp, scenes::Scenes};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn server() -> HostedServer {
    let app = veoveo_mcp_earth::mcp::app_document().unwrap();
    testing::for_domain::<EarthMcp>()
        .handler(move || Hosted::new(EarthMcp::new(app.clone(), None)))
        .authenticated_routes(Scenes::default().router())
        .build()
}

/// The scene's path under the server's mount.
fn path(hub: &TestHub, name: &str) -> String {
    hub.request(&format!("/scenes/{name}"))
        .body(())
        .unwrap()
        .uri()
        .to_string()
}

async fn open(address: SocketAddr, path: &str, token: Option<&str>) -> Result<Socket, u16> {
    let mut request = format!("ws://{address}{path}")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert("host", HeaderValue::from_static(testing::TEST_HOST));
    if let Some(token) = token {
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(error) => panic!("{error}"),
    }
}

async fn send(socket: &mut Socket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// The next message the server sends, within a few seconds.
async fn next(socket: &mut Socket) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Text(text) => break serde_json::from_str(text.as_str()).unwrap(),
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("{other:?}"),
            }
        }
    })
    .await
    .expect("a message arrives")
}

/// Nothing arrives for a while.
async fn quiet(socket: &mut Socket) {
    assert!(
        tokio::time::timeout(Duration::from_millis(300), socket.next())
            .await
            .is_err(),
        "nothing arrives"
    );
}

#[tokio::test]
async fn a_driver_feeds_a_scene_that_a_page_joins_later() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let hub = TestHub::new(server()).granting([EarthPermission::GlobeView.name()]);
        let token = hub.token();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = server().into_router();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let flight = path(&hub, "flight-1");

        assert_eq!(open(address, &flight, None).await.err(), Some(401));
        assert_eq!(
            open(address, &path(&hub, "Flight"), Some(&token))
                .await
                .err(),
            Some(404)
        );

        let mut driver = open(address, &flight, Some(&token)).await.unwrap();
        let entity = json!({
            "type": "entity", "id": "rq180", "label": "RQ-180",
            "model": {"repository": "earth-content", "branch": "main", "path": "models/rq-180.glb"},
            "props": {"speed": 70}
        });
        send(&mut driver, entity.clone()).await;
        let pose = |t: f64| {
            json!({"type": "pose", "id": "rq180", "t": t, "lat": 59.3278, "lon": 18.0552, "alt": 600.0, "heading": 90.0, "roll": 18.4})
        };
        send(&mut driver, pose(0.0)).await;

        // A page that joins hears the entity, then its newest pose.
        let mut page = open(address, &flight, Some(&token)).await.unwrap();
        assert_eq!(next(&mut page).await, entity);
        assert_eq!(next(&mut page).await["t"], 0.0);
        tokio::time::sleep(Duration::from_millis(30)).await;
        send(&mut driver, pose(1.0)).await;
        assert_eq!(next(&mut page).await["t"], 1.0);

        // A page cannot move the driver's entity; it is told why.
        send(&mut page, pose(2.0)).await;
        let refused = next(&mut page).await;
        assert_eq!(refused["type"], "error");
        assert!(
            refused["detail"]
                .as_str()
                .unwrap()
                .contains("another connection"),
            "{refused}"
        );
        send(&mut page, json!({"type": "pose", "id": "rq180", "t": 3, "lat": 95, "lon": 0})).await;
        assert_eq!(next(&mut page).await["type"], "error");

        // A camera script from any connection reaches the others.
        let camera = json!({"type": "camera", "name": "ahead", "script": "fn title() { \"Ahead\" }"});
        send(&mut page, camera.clone()).await;
        assert_eq!(next(&mut driver).await, camera);

        // Another scene of the tenant hears none of it.
        let mut elsewhere = open(address, &path(&hub, "flight-2"), Some(&token))
            .await
            .unwrap();
        quiet(&mut elsewhere).await;

        // The driver's leaving removes its entities.
        driver.close(None).await.unwrap();
        assert_eq!(next(&mut page).await, json!({"type": "remove", "id": "rq180"}));
        // A page joining now hears only the camera the scene still offers.
        let mut late = open(address, &flight, Some(&token)).await.unwrap();
        assert_eq!(next(&mut late).await, camera);
        quiet(&mut late).await;
    })
    .await
    .expect("the scene test finished in time");
}
