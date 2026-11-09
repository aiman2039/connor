//! The built web UI (`apps/frontend/dist`), embedded in the binary at compile time.
//!
//! Release builds carry the files; debug builds read them from disk, so a fresh
//! `npm run build` shows up without recompiling. When the UI was not built, `/` serves a
//! short page that says how to build it.

use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use rust_embed::RustEmbed;

use crate::error::BackendError;

#[derive(RustEmbed)]
// Relative to this crate (apps/backend).
#[folder = "../frontend/dist"]
#[allow_missing = true]
struct Dist;

const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>Connor</title>\
<body style=\"font:14px system-ui;padding:32px;background:#0e1116;color:#e6e9ef\">\
<h1 style=\"font-size:18px\">The Connor web UI is not built</h1>\
<p>Run <code>npm ci &amp;&amp; npm run build</code> in <code>apps/frontend</code>, then rebuild Connor. \
For development, run <code>scripts/run_local.sh</code> and open the Vite URL.</p></body>";

pub struct AssetHelpers;

impl AssetHelpers {
    /// Serves a file from the UI build; unknown paths without an extension get
    /// `index.html` (client-side navigation). An unknown `/api` path is a 404 JSON error:
    /// a client must not read the page as an API answer.
    pub async fn serve(uri: Uri) -> Response {
        let path = uri.path().trim_start_matches('/');
        if path == "api" || path.starts_with("api/") {
            return BackendError::NotFound {
                item: format!("API path `/{path}`"),
            }
            .into_response();
        }
        let path = if path.is_empty() { "index.html" } else { path };
        if let Some(response) = Self::file(path) {
            return response;
        }
        let is_page =
            path == "index.html" || !path.rsplit('/').next().unwrap_or_default().contains('.');
        if is_page {
            return Self::file("index.html")
                .unwrap_or_else(|| (StatusCode::OK, Html(NOT_BUILT)).into_response());
        }
        (StatusCode::NOT_FOUND, "not found").into_response()
    }

    /// True when the binary (or, in debug, the disk) has a built UI.
    pub fn built() -> bool {
        Dist::get("index.html").is_some()
    }

    fn file(path: &str) -> Option<Response> {
        let file = Dist::get(path)?;
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        // Vite puts content-hashed files under assets/; everything else must revalidate.
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let mut response = file.data.into_owned().into_response();
        let headers = response.headers_mut();
        if let Ok(value) = HeaderValue::from_str(mime.as_ref()) {
            headers.insert(header::CONTENT_TYPE, value);
        }
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        Some(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_unknown_api_path_is_a_json_404_and_not_the_page() {
        for uri in ["/api", "/api/", "/api/providers", "/api/agent/gone.json"] {
            let response = AssetHelpers::serve(Uri::from_static(uri)).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "application/json",
                "{uri}"
            );
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert!(body.is_object(), "{uri}: {body}");
        }
        let page = AssetHelpers::serve(Uri::from_static("/apiary")).await;
        assert_eq!(page.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn pages_fall_back_to_index_and_missing_files_404() {
        let page = AssetHelpers::serve(Uri::from_static("/some/route")).await;
        assert_eq!(page.status(), StatusCode::OK);
        let missing = AssetHelpers::serve(Uri::from_static("/assets/missing-0000.js")).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
}
