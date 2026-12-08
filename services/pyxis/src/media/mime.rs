//! The one mapping from a recorded media format to the HTTP media type.
//!
//! `/stream` sends it as `Content-Type`, output metadata sends it as `mimeType`, and RPC
//! track listings state it beside a known format. One function keeps the three in step.

/// Maps a recorded format such as `flac`, `mp3` or yt-dlp's `webm/opus` to a media type.
/// An absent or unrecognised format maps to `application/octet-stream`.
pub fn media_mime_type(format: Option<&str>) -> &'static str {
    let format = format.unwrap_or_default().to_ascii_lowercase();
    if format.contains("webm") {
        "audio/webm"
    } else if format.contains("mp4") || format.contains("m4a") {
        "audio/mp4"
    } else if format.contains("aac") {
        "audio/aac"
    } else if format.contains("mp3") {
        "audio/mpeg"
    } else if format.contains("ogg") || format.contains("opus") {
        "audio/ogg"
    } else if format.contains("flac") {
        "audio/flac"
    } else if format.contains("wav") {
        "audio/wav"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_mime_mapping_is_shared_by_http_and_output_metadata() {
        assert_eq!(media_mime_type(Some("aac")), "audio/aac");
        assert_eq!(media_mime_type(Some("m4a/mp4a.40.2")), "audio/mp4");
        assert_eq!(media_mime_type(Some("webm/opus")), "audio/webm");
        assert_eq!(media_mime_type(Some("flac")), "audio/flac");
        assert_eq!(media_mime_type(None), "application/octet-stream");
    }
}
