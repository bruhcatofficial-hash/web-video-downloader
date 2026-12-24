use crate::api;
use crate::cookie;
use crate::format::Format;
use crate::hls::{self, Playlist};
use crate::util::{parse_resolution, sanitize_filename, sanitize_human_filename};
use base64::Engine as _;

fn encrypt_url(url: &str) -> String {
    let json = serde_json::to_string(url).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
    let swapped: String = b64
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            '1' => '@',
            '2' => '#',
            '3' => '$',
            '4' => '%',
            other => other,
        })
        .collect();
    format!("_+_+b+a{swapped}")
}

#[test]
fn decrypt_url_roundtrip() {
    let url = "https://cdn.example.com/live/main.m3u8?auth_key=abc123&x=1";
    let enc = encrypt_url(url);
    assert!(enc.contains("_+_+b+a"));
    assert_eq!(api::maybe_decrypt_url(&enc), url);
    assert_eq!(api::maybe_decrypt_url(url), url);
}

#[test]
fn lookback_parsing_and_selection() {
    let enc = encrypt_url("https://cdn.example.com/main.m3u8?token=x");
    let value = serde_json::json!({
        "lines": [{
            "default": 1,
            "line_sharpness": [
                {
                    "url": enc,
                    "type": "lookBack",
                    "definition": "Original",
                    "resolution": "1920x1080",
                    "bitrate": 4_000_000,
                    "default": 1
                },
                {
                    "url": "https://cdn.example.com/720.m3u8",
                    "type": "lookBack",
                    "definition": "HD",
                    "resolution": "1280x720",
                    "bitrate": 2_000_000
                }
            ]
        }]
    });
    let cands = api::parse_lookback_value(&value, "test");
    assert_eq!(cands.len(), 2);
    assert_eq!(cands[0].url, "https://cdn.example.com/main.m3u8?token=x");
    assert_eq!(cands[0].height, 1080);
    assert!(cands[0].default);
    assert_eq!(api::choose_candidate(&cands, "best").unwrap(), 0);
    assert_eq!(api::choose_candidate(&cands, "worst").unwrap(), 1);
    assert_eq!(api::choose_candidate(&cands, "720").unwrap(), 1);
    assert_eq!(api::choose_candidate(&cands, "#1").unwrap(), 1);
    assert!(api::choose_candidate(&cands, "#9").is_err());
}

#[test]
fn lookback_nested_data() {
    let value = serde_json::json!({
        "data": {
            "lines": [{
                "line_sharpness": [{
                    "url": "https://cdn.example.com/plain.m3u8",
                    "type": "lookBack"
                }]
            }]
        }
    });
    let cands = api::parse_lookback_value(&value, "nested");
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].url, "https://cdn.example.com/plain.m3u8");
}

#[test]
fn hls_media_playlist_parsing() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:10\n\
#EXT-X-MEDIA-SEQUENCE:5\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n\
#EXTINF:10,\n\
seg0.ts\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key2.bin\",IV=0x000102030405060708090A0B0C0D0E0F\n\
#EXTINF:10,\n\
seg1.ts\n\
#EXT-X-ENDLIST\n";
    let parsed = hls::parse_playlist(text, "https://example.com/a/b/index.m3u8").unwrap();
    let Playlist::Media(m) = parsed else {
        panic!("expected media playlist");
    };
    assert!(m.encrypted);
    assert_eq!(m.segments.len(), 2);
    assert_eq!(m.segments[0].sequence, 5);
    assert_eq!(m.segments[0].url, "https://example.com/a/b/seg0.ts");
    let k0 = m.segments[0].key.as_ref().unwrap();
    assert_eq!(k0.uri.as_deref(), Some("https://example.com/a/b/key.bin"));
    assert!(k0.iv.is_none());
    let k1 = m.segments[1].key.as_ref().unwrap();
    assert_eq!(k1.uri.as_deref(), Some("https://example.com/a/b/key2.bin"));
    assert_eq!(
        k1.iv.unwrap(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
    );
}

#[test]
fn hls_master_variant_selection() {
    let text = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,mp4a.40.2\"\n\
low.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\"\n\
high.m3u8\n";
    let parsed = hls::parse_playlist(text, "https://example.com/master.m3u8").unwrap();
    let Playlist::Master(variants) = parsed else {
        panic!("expected master playlist");
    };
    assert_eq!(variants.len(), 2);
    assert_eq!(variants[0].url, "https://example.com/low.m3u8");
    assert_eq!(hls::select_variant(&variants, "best").unwrap(), 1);
    assert_eq!(hls::select_variant(&variants, "worst").unwrap(), 0);
    assert_eq!(hls::select_variant(&variants, "720").unwrap(), 0);
}

#[test]
fn hls_master_audio_only_filtered() {
    let text = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=40000,CODECS=\"mp4a.40.2\"\n\
audio.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401e,mp4a.40.2\"\n\
video.m3u8\n";
    let parsed = hls::parse_playlist(text, "https://example.com/master.m3u8").unwrap();
    let Playlist::Master(variants) = parsed else {
        panic!("expected master playlist");
    };
    assert_eq!(hls::select_variant(&variants, "worst").unwrap(), 1);
    assert_eq!(hls::select_variant(&variants, "best").unwrap(), 1);
}

#[test]
fn hls_byterange_offsets() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:4\n\
#EXT-X-TARGETDURATION:10\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:10,\n\
#EXT-X-BYTERANGE:100@0\n\
main.ts\n\
#EXTINF:10,\n\
#EXT-X-BYTERANGE:200\n\
main.ts\n\
#EXT-X-ENDLIST\n";
    let parsed = hls::parse_playlist(text, "https://example.com/by/main.m3u8").unwrap();
    let Playlist::Media(m) = parsed else {
        panic!("expected media playlist");
    };
    let br0 = m.segments[0].byterange.as_ref().unwrap();
    assert_eq!((br0.length, br0.offset, br0.has_offset), (100, 0, true));
    let br1 = m.segments[1].byterange.as_ref().unwrap();
    assert_eq!((br1.length, br1.offset, br1.has_offset), (200, 100, true));
}

#[test]
fn cookie_normalization_and_files() {
    assert_eq!(cookie::normalize_cookie("Cookie: ko_token=abc"), "ko_token=abc");
    assert_eq!(cookie::normalize_cookie("abc123"), "ko_token=abc123");
    assert_eq!(cookie::normalize_cookie("a=1; b=2"), "a=1; b=2");

    let netscape = "# Netscape HTTP Cookie File\n\
.example.com\tTRUE\t/\tFALSE\t0\tko_token\tabc123\n\
.other.example\tTRUE\t/\tFALSE\t0\tother\tzzz\n";
    assert_eq!(
        cookie::parse_cookie_file(netscape, "video.example.com"),
        "ko_token=abc123"
    );

    let json = r#"[{"name":"ko_token","value":"xyz","domain":".example.com"}]"#;
    assert_eq!(
        cookie::parse_cookie_file(json, "video.example.com"),
        "ko_token=xyz"
    );
    assert_eq!(cookie::parse_cookie_file("ko_token=raw", "x.example.com"), "ko_token=raw");
}

#[test]
fn filename_and_format_helpers() {
    let s = sanitize_filename("a/b:c*d?\"e<f>g|h");
    assert!(!s.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')));
    assert_eq!(sanitize_filename("  ...  "), "video");
    assert_eq!(sanitize_filename("CON"), "_CON");

    assert_eq!(parse_resolution("1920x1080"), Some((1920, 1080)));
    assert_eq!(parse_resolution("1080p"), Some((0, 1080)));
    assert_eq!(Format::from_token("mp4"), Some(Format::Mp4));
    assert_eq!(Format::from_token("original"), Some(Format::Original));
    assert_eq!(Format::from_extension("mkv"), Some(Format::Mkv));
    assert_eq!(Format::Mp4.token(), "mp4");
}

#[test]
fn filenames_drop_emoji_and_invisible_marks() {
    // "Russian AK47🇷🇺￼" — flag emoji plus the invisible object replacement char.
    let name = "Russian AK47\u{1F1F7}\u{1F1FA}\u{FFFC}";
    assert_eq!(sanitize_filename(name), "Russian AK47__");
    assert_eq!(sanitize_human_filename(name), "Russian AK47");
    // Zero-width / bidi marks disappear entirely.
    let zw = "a\u{200B}b\u{200F}c\u{FEFF}d";
    assert_eq!(sanitize_human_filename(zw), "abcd");
    // Ordinary non-ASCII text is preserved.
    assert_eq!(sanitize_human_filename("中文標題：測試"), "中文標題：測試");
}
