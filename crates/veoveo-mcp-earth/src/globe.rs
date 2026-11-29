//! The app origin's router: the globe's built files at the origin's root, the Map Tiles
//! forwarder under `/tiles/`, the place search at `/places`, the scenes' channels under
//! `/scenes/` and the models from Lore under `/lore/`. The files hold nothing private; the
//! browser revalidates them, and takes the gzip copies `openshell/run` makes.
use std::path::Path;

use axum::{Router, http::header};
use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};

use crate::{lore::LoreFiles, places::Geocoder, scenes::Scenes, tiles::Forwarder};

/// The router for the globe's files in `directory`, the forwarder, the place search, the
/// scenes and the models.
pub fn router(
    directory: &Path,
    forwarder: Forwarder,
    geocoder: Geocoder,
    scenes: Scenes,
    lore: LoreFiles,
) -> Router {
    files(directory)
        .merge(forwarder.router())
        .merge(geocoder.router())
        .merge(scenes.router())
        .merge(lore.router())
}

fn files(directory: &Path) -> Router {
    Router::new()
        .fallback_service(ServeDir::new(directory).precompressed_gzip())
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header::ACCEPT_ENCODING},
    };
    use tower::ServiceExt as _;

    async fn get(
        directory: &Path,
        path: &str,
        gzip: bool,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut request = Request::builder().uri(path);
        if gzip {
            request = request.header(ACCEPT_ENCODING, "gzip");
        }
        let response = files(directory)
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, headers, body.to_vec())
    }

    #[tokio::test]
    async fn the_origin_serves_the_page_its_files_and_their_gzip_copies() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(directory.path().join("earth_viewer_bg.wasm"), "wasm").unwrap();
        std::fs::write(directory.path().join("earth_viewer_bg.wasm.gz"), "gz").unwrap();
        std::fs::create_dir(directory.path().join("draco")).unwrap();
        std::fs::write(
            directory.path().join("draco/draco_decoder_gltf.wasm"),
            "draco",
        )
        .unwrap();

        let (status, headers, body) = get(directory.path(), "/?lat=1&lon=2", false).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"<!doctype html>");
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );

        let (_, headers, body) = get(directory.path(), "/earth_viewer_bg.wasm", false).await;
        assert_eq!(body, b"wasm");
        assert_eq!(headers[header::CONTENT_TYPE], "application/wasm");

        let (_, headers, body) = get(directory.path(), "/earth_viewer_bg.wasm", true).await;
        assert_eq!(body, b"gz");
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip");

        let (status, _, body) =
            get(directory.path(), "/draco/draco_decoder_gltf.wasm", false).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"draco");

        let (status, ..) = get(directory.path(), "/../secret", false).await;
        assert_ne!(status, StatusCode::OK);
    }
}
