//! `GET /artwork?src=<artworkUrl>&size=<px>`: artwork at the size a client shows.
//!
//! Listings carry `artworkUrl` at the source's original size, which libraries keep. A
//! client that draws a 256 px cover asks this route for one: the core answers with a
//! redirect to the same picture at that size where the image host can resize, and to the
//! original elsewhere. No image bytes pass through the core. YouTube Music covers are
//! about 1 MB at their original size and 80 KB at 544 px (measured 2026-12-22).
//!
//! The sizing rule lives here once, for every client; `size=0` asks for the original.
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::api::AppState;

/// The largest size a client may ask for; larger asks get this.
pub const MAX_SIZE: u32 = 4096;

#[derive(Deserialize)]
pub struct ArtworkQuery {
    src: String,
    #[serde(default)]
    size: u32,
}

/// Hosts that resize from a `=s<px>` / `=w<px>-h<px>` directive at the end of the path.
fn resizable(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    ["googleusercontent.com", "ggpht.com"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

/// The URL of `src` at `size` px on its longest side, or the original for `size == 0` or
/// a host that cannot resize. None for anything that is not a plain HTTPS URL.
pub fn sized(src: &str, size: u32) -> Option<String> {
    let rest = src.strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if host.is_empty() || host.contains('@') || src.chars().any(char::is_whitespace) {
        return None;
    }
    if !resizable(host) || path.contains('?') || path.contains('#') {
        return Some(src.into());
    }
    let size = size.min(MAX_SIZE);
    let directive = format!("s{size}");
    let last = path.rfind('/').map_or(0, |i| i + 1);
    let Some(eq) = path[last..].rfind('=').map(|i| last + i) else {
        return Some(format!("https://{host}{path}={directive}"));
    };
    // Keep options such as -l90-rj; replace any size option with ours.
    let mut options: Vec<&str> = path[eq + 1..]
        .split('-')
        .filter(|o| !is_size_option(o) && !o.is_empty())
        .collect();
    options.insert(0, &directive);
    Some(format!(
        "https://{host}{}={}",
        &path[..eq],
        options.join("-")
    ))
}

fn is_size_option(option: &str) -> bool {
    let mut chars = option.chars();
    matches!(chars.next(), Some('s' | 'w' | 'h'))
        && option.len() > 1
        && chars.all(|c| c.is_ascii_digit())
}

pub async fn artwork(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ArtworkQuery>,
    headers: HeaderMap,
) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);
    let Some(bearer) = bearer else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let accounts = state.accounts.clone();
    let signed_in = tokio::task::spawn_blocking(move || accounts.authenticate(&bearer))
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .is_some();
    if !signed_in {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match sized(&query.src, query.size) {
        Some(location) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, location),
                (header::CACHE_CONTROL, "private, max-age=604800".to_owned()),
            ],
        )
            .into_response(),
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::sized;

    #[test]
    fn image_cdn_urls_get_the_asked_size_and_keep_their_other_options() {
        let original = "https://lh3.googleusercontent.com/abc_DEF=s0";
        assert_eq!(
            sized(original, 256).as_deref(),
            Some("https://lh3.googleusercontent.com/abc_DEF=s256")
        );
        assert_eq!(
            sized("https://yt3.ggpht.com/x/y=w544-h544-l90-rj", 512).as_deref(),
            Some("https://yt3.ggpht.com/x/y=s512-l90-rj")
        );
        assert_eq!(sized(original, 0).as_deref(), Some(original));
        assert_eq!(
            sized("https://lh3.googleusercontent.com/abc", 9999).as_deref(),
            Some("https://lh3.googleusercontent.com/abc=s4096")
        );
    }

    #[test]
    fn other_hosts_keep_the_original_and_unsafe_sources_are_refused() {
        let still = "https://i.ytimg.com/vi/abc/hqdefault.jpg?sqp=xyz";
        assert_eq!(sized(still, 256).as_deref(), Some(still));
        let evil = "https://googleusercontent.com.evil.example/a=s0";
        assert_eq!(sized(evil, 256).as_deref(), Some(evil));
        assert_eq!(sized("http://lh3.googleusercontent.com/a=s0", 256), None);
        assert_eq!(sized("https://user@lh3.googleusercontent.com/a", 256), None);
        assert_eq!(sized("/library/art/1", 256), None);
    }
}
