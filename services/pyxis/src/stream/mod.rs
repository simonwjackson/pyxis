//! Same-origin audio byte service.

pub mod cache;
mod output_tokens;
mod peer;
pub mod proxy;
pub(crate) use output_tokens::OutputStreamGrant;
pub use output_tokens::OutputStreamTokens;

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::accounts::SCOPE_ACCOUNT_READ;
use crate::api::AppState;
use crate::db::store::AccountId;
use crate::media::{media_mime_type, ResolveOutcome, ResolvedLocation};
use crate::plugin_credentials::CredentialVault;
use crate::plugins::host::PluginHost;
use crate::rpc::contract::RpcFailure;

use cache::StreamCache;
use peer::PeerOutcome;
use proxy::{fetch_to_cache, FetchError, ProxyError, RemoteStreamDescriptor, MAX_STREAM_BYTES};

#[derive(Clone)]
pub struct StreamService {
    cache: StreamCache,
    client: reqwest::Client,
}

impl StreamService {
    pub fn open(state_dir: &Path) -> anyhow::Result<Self> {
        let cache = StreamCache::open(state_dir)?;
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            // Google media URLs resolved by yt-dlp reject otherwise identical ranged
            // requests over HTTP/2. HTTP/1.1 is also the common denominator for speaker
            // and publisher CDNs, so keep this byte-fetch client deliberately conservative.
            .http1_only()
            .redirect(reqwest::redirect::Policy::limited(10))
            .user_agent(format!("pyxis/{}", crate::version()))
            .build()?;
        Ok(StreamService { cache, client })
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamQuery {
    output_token: Option<String>,
}

pub async fn stream(
    State(state): State<Arc<AppState>>,
    AxumPath(track_id): AxumPath<String>,
    Query(query): Query<StreamQuery>,
    headers: HeaderMap,
) -> Response {
    let (account_id, expected_candidate_id, preferred_formats, selected_format) =
        match stream_grant(&state, &track_id, &query, &headers).await {
            Ok(grant) => grant,
            Err(response) => return response,
        };

    let candidate = match resolve_or_respond(
        &state,
        &account_id,
        &track_id,
        expected_candidate_id.as_deref(),
        selected_format.as_deref(),
        headers.get(header::RANGE),
    )
    .await
    {
        Ok(candidate) => candidate,
        Err(response) => return response,
    };

    let mut candidate_id = candidate.id.clone();
    let chosen = candidate.clone();
    let cache_key = match &selected_format {
        Some(format) => format!("{}:selected:{format}", candidate.id),
        None if preferred_formats.is_empty() => candidate.id.clone(),
        None => format!("{}:preferred:{}", candidate.id, preferred_formats.join(",")),
    };
    let (path, format) = match candidate.location {
        ResolvedLocation::Local { absolute_path, .. } => {
            if !format_matches_selected(candidate.format.as_deref(), selected_format.as_deref()) {
                return failure(
                    StatusCode::CONFLICT,
                    RpcFailure::permanent(
                        "stream.formatChanged",
                        "the output ticket's selected media format is no longer available",
                    ),
                );
            }
            (absolute_path, candidate.format)
        }
        ResolvedLocation::Plugin {
            plugin_id,
            external_id,
        } => {
            // D113: with no local copy, a better peer version goes before the provider.
            let better = peer::better_than(&state, &account_id, &track_id, &chosen).await;
            if let PeerOutcome::Served(response) = peer::serve(
                &state,
                &account_id,
                better,
                selected_format.as_deref(),
                headers.get(header::RANGE),
            )
            .await
            {
                return response;
            }
            let tried = provider_file(
                &state,
                ProviderRequest {
                    account_id: account_id.clone(),
                    plugin_id,
                    external_id,
                    preferred_formats: preferred_formats.clone(),
                    selected_format: selected_format.clone(),
                    cache_key,
                    stored_format: candidate.format.clone(),
                },
            )
            .await;
            match tried {
                Ok(found) => found,
                // Bytes had started: return the failure as before (D88).
                Err(failed) if failed.started => return failed.response,
                Err(failed) => match local_after_failure(
                    &state,
                    &account_id,
                    &track_id,
                    chosen,
                    selected_format.as_deref(),
                )
                .await
                {
                    Some((id, path, format)) => {
                        candidate_id = id;
                        (path, format)
                    }
                    // No local copy either: a member's copy, the end of the chain (D113).
                    None => {
                        let offered = peer::offer(&state, &account_id, &track_id, None).await;
                        return match peer::serve(
                            &state,
                            &account_id,
                            offered,
                            selected_format.as_deref(),
                            headers.get(header::RANGE),
                        )
                        .await
                        {
                            PeerOutcome::Served(response) => response,
                            _ => failed.response,
                        };
                    }
                },
            }
        }
    };

    serve_file(
        &path,
        format.as_deref(),
        &candidate_id,
        headers.get(header::RANGE),
    )
    .await
}

/// Why the provider path produced no file: the response it would send, and whether any
/// upstream audio byte had arrived. Only a failure before the first byte falls back (D88).
struct ProviderFailure {
    response: Response,
    started: bool,
}

impl ProviderFailure {
    fn before(response: Response) -> Self {
        ProviderFailure {
            response,
            started: false,
        }
    }
}

fn format_refused() -> Response {
    failure(
        StatusCode::BAD_GATEWAY,
        RpcFailure::retryable(
            "plugin.streamFormat",
            "source did not honor the output ticket's selected format",
        ),
    )
}

struct ProviderRequest {
    account_id: AccountId,
    plugin_id: String,
    external_id: String,
    preferred_formats: Vec<String>,
    selected_format: Option<String>,
    cache_key: String,
    stored_format: Option<String>,
}

/// The cached file of a provider candidate: resolve its stream through the plugin and fetch
/// it whole. Every wait is the plugin call timeout or the byte client's own limits.
async fn provider_file(
    state: &AppState,
    request: ProviderRequest,
) -> Result<(std::path::PathBuf, Option<String>), ProviderFailure> {
    let ProviderRequest {
        account_id,
        plugin_id,
        external_id,
        preferred_formats,
        selected_format,
        cache_key,
        stored_format,
    } = request;
    let plugins = state.plugins.clone();
    let resolve = || {
        resolve_plugin_stream(
            plugins.clone(),
            state.plugin_credentials.clone(),
            account_id.clone(),
            plugin_id.clone(),
            external_id.clone(),
            preferred_formats.clone(),
        )
    };
    let mut descriptor = resolve()
        .await
        .map_err(|error| ProviderFailure::before(failure(StatusCode::BAD_GATEWAY, error)))?;
    if !format_matches_selected(descriptor.format.as_deref(), selected_format.as_deref()) {
        return Err(ProviderFailure::before(format_refused()));
    }
    let fetch = |descriptor: RemoteStreamDescriptor| {
        let (cache, client, key) = (&state.stream.cache, &state.stream.client, &cache_key);
        async move { fetch_to_cache(cache, key, &descriptor, client).await }
    };
    let mut fetched = fetch(descriptor.clone()).await;

    // Provider media URLs expire, but sessions persist only track identity. A
    // credential-style status gets one fresh resolution; every other failure is
    // returned immediately, and a second expiry is not retried again.
    if matches!(&fetched, Err(e) if matches!(e.error, ProxyError::Status(401 | 403 | 410))) {
        descriptor = resolve()
            .await
            .map_err(|error| ProviderFailure::before(failure(StatusCode::BAD_GATEWAY, error)))?;
        if !format_matches_selected(descriptor.format.as_deref(), selected_format.as_deref()) {
            return Err(ProviderFailure::before(format_refused()));
        }
        fetched = fetch(descriptor.clone()).await;
    }

    let path = match fetched {
        Ok(path) => path,
        Err(FetchError {
            error: ProxyError::Status(401 | 403 | 410),
            started,
        }) => fetch_via_plugin(
            &state.stream.cache,
            &cache_key,
            plugins,
            state.plugin_credentials.clone(),
            PluginStreamRequest {
                account_id,
                plugin_id,
                external_id,
                preferred_formats,
            },
        )
        .await
        .map_err(|error| ProviderFailure {
            response: failure(StatusCode::BAD_GATEWAY, error),
            started,
        })?,
        Err(FetchError { error, started }) => {
            return Err(ProviderFailure {
                response: proxy_failure(error),
                started,
            })
        }
    };
    let format = descriptor.format.clone().or(stored_format);
    Ok((path, format))
}

/// D88, quality first with the local copy on failure: when the provider candidate failed
/// before its first byte, the same request serves the best verified local candidate of the
/// track, if one exists and suits an output ticket's selected format. Returns its id, path
/// and format.
async fn local_after_failure(
    state: &AppState,
    account_id: &AccountId,
    track_id: &str,
    chosen: crate::media::ResolvedCandidate,
    selected_format: Option<&str>,
) -> Option<(String, std::path::PathBuf, Option<String>)> {
    let media = state.media.clone();
    let (account, track) = (account_id.clone(), track_id.to_string());
    let local =
        tokio::task::spawn_blocking(move || media.fallback_local(&account, &track, &chosen))
            .await
            .ok()?
            .ok()??;
    if !format_matches_selected(local.format.as_deref(), selected_format) {
        return None;
    }
    let ResolvedLocation::Local { absolute_path, .. } = local.location else {
        return None;
    };
    tracing::info!(%track_id, candidate = %local.id, "provider stream failed; serving the local copy");
    Some((local.id, absolute_path, local.format))
}

/// The candidate `/stream` plays: the expected one of an output ticket, or the best one.
/// When nothing here plays the track, a member's verified copy may (D113); its response,
/// or the unavailable one, is returned as the error.
async fn resolve_or_respond(
    state: &AppState,
    account_id: &AccountId,
    track_id: &str,
    expected: Option<&str>,
    selected_format: Option<&str>,
    range: Option<&HeaderValue>,
) -> Result<crate::media::ResolvedCandidate, Response> {
    let media = state.media.clone();
    let live = state.plugins.live_ids();
    let (account, track, wanted) = (
        account_id.clone(),
        track_id.to_string(),
        expected.map(str::to_owned),
    );
    let resolved = tokio::task::spawn_blocking(move || match wanted {
        Some(candidate_id) => media.resolve_id(&account, &track, &candidate_id, &live),
        None => media.resolve(&account, &track, &live),
    })
    .await;
    match resolved {
        Ok(Ok(ResolveOutcome::Ready(candidate))) => Ok(candidate),
        Ok(Ok(ResolveOutcome::Unavailable)) => {
            let offered = peer::offer(state, account_id, track_id, expected).await;
            match peer::serve(state, account_id, offered, selected_format, range).await {
                PeerOutcome::Served(response) | PeerOutcome::Failed(response) => Err(response),
                PeerOutcome::NoOffer => Err(failure(
                    StatusCode::NOT_FOUND,
                    RpcFailure::permanent(
                        "stream.unavailable",
                        format!("track '{track_id}' has no available media candidate"),
                    ),
                )),
            }
        }
        Ok(Err(error)) => Err(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            RpcFailure::retryable("media.unavailable", error.to_string()),
        )),
        Err(error) => Err(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            RpcFailure::retryable("media.unavailable", error.to_string()),
        )),
    }
}

/// Who may read this stream, and for which candidate and formats: an output ticket, or a
/// bearer with `account:read`.
async fn stream_grant(
    state: &AppState,
    track_id: &str,
    query: &StreamQuery,
    headers: &HeaderMap,
) -> Result<(AccountId, Option<String>, Vec<String>, Option<String>), Response> {
    if let Some(grant) = query.output_token.as_deref().and_then(|token| {
        state
            .output_stream_tokens
            .authorize(token, track_id, Utc::now().timestamp())
    }) {
        return Ok((
            AccountId::new(grant.account_id),
            Some(grant.candidate_id),
            grant.preferred_formats,
            grant.selected_format,
        ));
    }
    let Some(bearer) = bearer_token(headers).map(str::to_owned) else {
        return Err(failure(
            StatusCode::UNAUTHORIZED,
            RpcFailure::permanent("auth.required", "stream requires a bearer token"),
        ));
    };
    let accounts = state.accounts.clone();
    let auth = match tokio::task::spawn_blocking(move || accounts.authenticate(&bearer)).await {
        Ok(Ok(Some(auth))) if auth.allows(SCOPE_ACCOUNT_READ) => auth,
        Ok(Ok(Some(_))) => {
            return Err(failure(
                StatusCode::FORBIDDEN,
                RpcFailure::permanent("auth.insufficientScope", "stream requires account:read"),
            ));
        }
        Ok(Ok(None)) => {
            return Err(failure(
                StatusCode::UNAUTHORIZED,
                RpcFailure::permanent("auth.invalidToken", "bearer token is invalid or revoked"),
            ));
        }
        Ok(Err(error)) => {
            return Err(failure(
                StatusCode::SERVICE_UNAVAILABLE,
                RpcFailure::retryable("auth.unavailable", error.to_string()),
            ));
        }
        Err(error) => {
            return Err(failure(
                StatusCode::SERVICE_UNAVAILABLE,
                RpcFailure::retryable("auth.unavailable", error.to_string()),
            ));
        }
    };
    Ok((auth.account_id, None, Vec::new(), None))
}

async fn resolve_plugin_stream(
    plugins: PluginHost,
    credentials: CredentialVault,
    account_id: AccountId,
    plugin_id: String,
    external_id: String,
    preferred_formats: Vec<String>,
) -> Result<RemoteStreamDescriptor, RpcFailure> {
    let resolved = tokio::task::spawn_blocking(move || {
        let config = credentials
            .get(&account_id, &plugin_id)
            .map_err(|error| error.to_string())?
            .map(serde_json::Value::from);
        let mut input = json!({ "trackId": external_id });
        if !preferred_formats.is_empty() {
            input["preferredFormats"] = json!(preferred_formats);
        }
        plugins
            .call_for_account(
                &plugin_id,
                "source",
                "stream.resolve",
                input,
                account_id.as_str(),
                config,
            )
            .map_err(|error| error.to_string())
    })
    .await;
    let value = match resolved {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            return Err(RpcFailure::retryable("plugin.stream", error));
        }
        Err(error) => {
            return Err(RpcFailure::retryable("plugin.stream", error.to_string()));
        }
    };
    serde_json::from_value(value)
        .map_err(|error| RpcFailure::permanent("plugin.invalidStream", error.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginFileResponse {
    kind: String,
    target_path: String,
}

struct PluginStreamRequest {
    account_id: AccountId,
    plugin_id: String,
    external_id: String,
    preferred_formats: Vec<String>,
}

async fn fetch_via_plugin(
    cache: &StreamCache,
    key: &str,
    plugins: PluginHost,
    credentials: CredentialVault,
    request: PluginStreamRequest,
) -> Result<std::path::PathBuf, RpcFailure> {
    let target = cache.path(key);
    if target.is_file() {
        return Ok(target);
    }
    let lock = cache.lock_for(key).await;
    let _guard = lock.lock().await;
    if target.is_file() {
        return Ok(target);
    }

    let temporary = cache.temporary(key);
    let target_path = temporary.to_string_lossy().into_owned();
    let operation_path = target_path.clone();
    let called = tokio::task::spawn_blocking(move || {
        let config = credentials
            .get(&request.account_id, &request.plugin_id)
            .map_err(|error| error.to_string())?
            .map(serde_json::Value::from);
        let mut input = json!({ "trackId": request.external_id, "targetPath": operation_path });
        if !request.preferred_formats.is_empty() {
            input["preferredFormats"] = json!(request.preferred_formats);
        }
        plugins
            .call_for_account(
                &request.plugin_id,
                "source",
                "stream.fetch",
                input,
                request.account_id.as_str(),
                config,
            )
            .map_err(|error| error.to_string())
    })
    .await;
    let result = async {
        let value = match called {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                return Err(RpcFailure::retryable(
                    "plugin.streamFetch",
                    error.to_string(),
                ));
            }
            Err(error) => {
                return Err(RpcFailure::retryable(
                    "plugin.streamFetch",
                    error.to_string(),
                ));
            }
        };
        let response: PluginFileResponse = serde_json::from_value(value).map_err(|error| {
            RpcFailure::permanent("plugin.invalidStreamFetch", error.to_string())
        })?;
        if response.kind != "local" || response.target_path != target_path {
            return Err(RpcFailure::permanent(
                "plugin.invalidStreamFetch",
                "plugin did not confirm the exact core-owned target path",
            ));
        }
        let metadata = tokio::fs::metadata(&temporary)
            .await
            .map_err(|error| RpcFailure::retryable("plugin.streamFetch", error.to_string()))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(RpcFailure::retryable(
                "plugin.streamFetch",
                "plugin completed without writing audio bytes",
            ));
        }
        if metadata.len() > MAX_STREAM_BYTES {
            return Err(RpcFailure::permanent(
                "upstream.tooLarge",
                format!("plugin wrote more than {MAX_STREAM_BYTES} bytes"),
            ));
        }
        let file = tokio::fs::File::open(&temporary)
            .await
            .map_err(|error| RpcFailure::retryable("cache.io", error.to_string()))?;
        file.sync_all()
            .await
            .map_err(|error| RpcFailure::retryable("cache.io", error.to_string()))?;
        drop(file);
        tokio::fs::rename(&temporary, &target)
            .await
            .map_err(|error| RpcFailure::retryable("cache.io", error.to_string()))?;
        Ok(target.clone())
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    result
}

async fn serve_file(
    path: &Path,
    format: Option<&str>,
    candidate_id: &str,
    range: Option<&HeaderValue>,
) -> Response {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) => {
            return failure(
                StatusCode::NOT_FOUND,
                RpcFailure::retryable("stream.fileMissing", error.to_string()),
            );
        }
    };
    let length = metadata.len();
    if length == 0 {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            RpcFailure::permanent("stream.empty", "audio file is empty"),
        );
    }
    let requested = match range {
        None => None,
        Some(value) => match value
            .to_str()
            .ok()
            .and_then(|value| byte_range(value, length))
        {
            Some(range) => Some(range),
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{length}"))
                    .body(Body::empty())
                    .expect("valid range response");
            }
        },
    };
    let (status, start, end) = requested
        .map(|range| (StatusCode::PARTIAL_CONTENT, *range.start(), *range.end()))
        .unwrap_or((StatusCode::OK, 0, length - 1));
    let response_length = end - start + 1;

    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) => {
            return failure(
                StatusCode::NOT_FOUND,
                RpcFailure::retryable("stream.fileMissing", error.to_string()),
            );
        }
    };
    if let Err(error) = file.seek(std::io::SeekFrom::Start(start)).await {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            RpcFailure::retryable("stream.seek", error.to_string()),
        );
    }
    let body = Body::from_stream(ReaderStream::new(file.take(response_length)));
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, media_mime_type(format))
        .header(header::CONTENT_LENGTH, response_length)
        .header(header::ACCEPT_RANGES, "bytes")
        // Offline clients key immutable bytes by the actual resolved candidate rather than
        // the track ID. A later fidelity upgrade therefore selects a new cache object.
        .header("x-pyxis-candidate-id", candidate_id);
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{length}"),
        );
    }
    response.body(body).expect("valid file response")
}

fn byte_range(value: &str, length: u64) -> Option<RangeInclusive<u64>> {
    let value = value.strip_prefix("bytes=")?;
    if value.contains(',') {
        return None;
    }
    let (start, end) = value.split_once('-')?;
    if start.is_empty() {
        let suffix: u64 = end.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some(length.saturating_sub(suffix)..=length - 1);
    }
    let start: u64 = start.parse().ok()?;
    if start >= length {
        return None;
    }
    let end = if end.is_empty() {
        length - 1
    } else {
        end.parse::<u64>().ok()?.min(length - 1)
    };
    (end >= start).then_some(start..=end)
}

fn format_matches_selected(format: Option<&str>, selected_format: Option<&str>) -> bool {
    let Some(selected) = selected_format else {
        return true;
    };
    let Some(format) = format else {
        return false;
    };
    let format = format.to_ascii_lowercase();
    let selected = selected.to_ascii_lowercase();
    format == selected || format.starts_with(&format!("{selected}/"))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .filter(|token| !token.is_empty())
}

fn proxy_failure(error: ProxyError) -> Response {
    let status = match error {
        ProxyError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_GATEWAY,
    };
    failure(
        status,
        RpcFailure {
            code: error.code().into(),
            message: error.to_string(),
            retryable: error.retryable(),
        },
    )
}

fn failure(status: StatusCode, failure: RpcFailure) -> Response {
    (
        status,
        Json(json!({
            "_tag": "stream.failure",
            "failure": failure,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_ended_and_suffix_ranges() {
        assert_eq!(byte_range("bytes=5-", 10), Some(5..=9));
        assert_eq!(byte_range("bytes=-3", 10), Some(7..=9));
    }

    #[test]
    fn rejects_multiple_or_unsatisfiable_ranges() {
        assert_eq!(byte_range("bytes=0-1,3-4", 10), None);
        assert_eq!(byte_range("bytes=10-", 10), None);
        assert_eq!(byte_range("items=0-1", 10), None);
    }
}
