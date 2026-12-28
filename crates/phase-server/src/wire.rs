use std::io::{Read, Write};

use axum::extract::ws::Message;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;

// Keep this aligned with client/src/network/wireEnvelope.ts.
pub(crate) const FORMAT_RAW: u8 = 0x00;
const FORMAT_GZIP: u8 = 0x01;
const COMPRESSION_THRESHOLD: usize = 256;
/// Deflate level for the outgoing envelope, and the only place it is chosen. Measured
/// across real four-seat state frames, level 3 buys most of the bytes level 6 does for a
/// fraction of its CPU. For scale: `flate2::Compression::fast()` is level 1, `::default()`
/// is 6.
const COMPRESSION_LEVEL: u32 = 3;

/// This envelope is the single compression authority on the egress path: gzip output is
/// incompressible, so a transport-level compressor above it (RFC 7692 permessage-deflate)
/// would spend CPU for nothing and must not be enabled.
pub async fn encode_json_message(json: String, use_envelope: bool) -> Result<Message, String> {
    // Tiny control frames must remain independent of game CPU admission.
    if !use_envelope || json.len() < COMPRESSION_THRESHOLD {
        return encode_json_message_sync(json, use_envelope);
    }
    tokio::task::spawn_blocking(move || encode_json_message_sync(json, use_envelope))
        .await
        .map_err(|error| error.to_string())?
}

/// Canonical outbound codec, shared by blocking application encoders and tiny controls.
pub(crate) fn encode_json_message_sync(
    json: String,
    use_envelope: bool,
) -> Result<Message, String> {
    if !use_envelope {
        return Ok(Message::text(json));
    }

    let mut bytes = json.into_bytes();
    if bytes.len() < COMPRESSION_THRESHOLD {
        bytes.insert(0, FORMAT_RAW);
        return Ok(Message::binary(bytes));
    }

    // The format prefix is outside the gzip stream. Let the encoder append
    // directly to the final frame, avoiding a second compressed-payload copy.
    let mut encoder = GzEncoder::new(vec![FORMAT_GZIP], Compression::new(COMPRESSION_LEVEL));
    encoder
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    let compressed = encoder.finish().map_err(|error| error.to_string())?;
    Ok(Message::binary(compressed))
}

/// Prefixes every chunk but the last; serde_json escapes U+0000–U+001F, so a raw U+001E never
/// appears in a server text frame.
// Keep this aligned with client/src/services/nativeEngineSocket.ts.
pub(crate) const CHUNK_CONTINUES: char = '\u{1e}';
pub(crate) const MAX_CHUNKED_TEXT_FRAME_BYTES: usize = 1 << 20;

/// Splits a text frame longer than `max` bytes into frames of at most `max` bytes.
pub(crate) fn chunk_text_frame(frame: Message, max: usize) -> Vec<Message> {
    let text = match &frame {
        Message::Text(text) if text.len() > max => text.as_str(),
        _ => return vec![frame],
    };
    let mut frames = Vec::new();
    let mut rest = text;
    while rest.len() > max {
        let (head, tail) =
            rest.split_at(rest.floor_char_boundary(max - CHUNK_CONTINUES.len_utf8()));
        let mut chunk = String::with_capacity(CHUNK_CONTINUES.len_utf8() + head.len());
        chunk.push(CHUNK_CONTINUES);
        chunk.push_str(head);
        frames.push(Message::text(chunk));
        rest = tail;
    }
    frames.push(Message::text(rest));
    frames
}

pub async fn decode_client_envelope(
    bytes: Vec<u8>,
    max_json_bytes: usize,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || decode_envelope(&bytes, max_json_bytes))
        .await
        .map_err(|error| error.to_string())?
}

fn decode_envelope(bytes: &[u8], max_json_bytes: usize) -> Result<String, String> {
    let (&format, payload) = bytes
        .split_first()
        .ok_or_else(|| "empty binary envelope".to_string())?;
    let decoded = match format {
        FORMAT_RAW => payload.to_vec(),
        FORMAT_GZIP => {
            let mut decoded = Vec::new();
            GzDecoder::new(payload)
                .take((max_json_bytes + 1) as u64)
                .read_to_end(&mut decoded)
                .map_err(|error| format!("invalid gzip envelope: {error}"))?;
            decoded
        }
        other => return Err(format!("unknown binary envelope format: {other:#04x}")),
    };
    if decoded.len() > max_json_bytes {
        return Err("decompressed WebSocket message exceeds limit".to_string());
    }
    String::from_utf8(decoded).map_err(|error| format!("envelope is not UTF-8 JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_core::protocol::ServerMessage;

    async fn encode_server_message(
        message: &ServerMessage,
        use_envelope: bool,
    ) -> Result<Message, String> {
        let json = serde_json::to_string(message).map_err(|error| error.to_string())?;
        encode_json_message(json, use_envelope).await
    }

    #[test]
    fn raw_and_gzip_envelopes_decode() {
        let raw = [vec![FORMAT_RAW], br#"{"type":"Ping"}"#.to_vec()].concat();
        assert_eq!(decode_envelope(&raw, 1024).unwrap(), r#"{"type":"Ping"}"#);

        let body = vec![b'x'; 1024];
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&body).unwrap();
        let gzip = [vec![FORMAT_GZIP], encoder.finish().unwrap()].concat();
        assert_eq!(decode_envelope(&gzip, 1024).unwrap().into_bytes(), body);
    }

    #[test]
    fn rejects_unknown_and_oversized_envelopes() {
        assert!(decode_envelope(&[0xff, 1], 8).is_err());
        assert!(decode_envelope(&[FORMAT_GZIP, 1, 2, 3], 8).is_err());
        let oversized = [vec![FORMAT_RAW], vec![b'x'; 9]].concat();
        assert!(decode_envelope(&oversized, 8).is_err());
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&[b'x'; 9]).unwrap();
        let oversized_gzip = [vec![FORMAT_GZIP], encoder.finish().unwrap()].concat();
        assert!(decode_envelope(&oversized_gzip, 8).is_err());
    }

    fn chunk_texts(frames: &[Message]) -> Vec<&str> {
        frames
            .iter()
            .map(|frame| match frame {
                Message::Text(text) => text.as_str(),
                other => panic!("chunks are text frames: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn chunked_text_splits_on_char_boundaries_and_reassembles() {
        let text = "aé€😀".repeat(40);
        for max in [8, 9, 10, 11, 64] {
            let frames = chunk_text_frame(Message::text(text.clone()), max);
            let chunks = chunk_texts(&frames);
            assert!(chunks.len() >= 2, "max {max}");
            assert!(chunks.iter().all(|chunk| chunk.len() <= max), "max {max}");
            let (last, continued) = chunks.split_last().unwrap();
            assert!(continued
                .iter()
                .all(|chunk| chunk.starts_with(CHUNK_CONTINUES)));
            assert!(!last.starts_with(CHUNK_CONTINUES));
            let joined: String = continued
                .iter()
                .map(|chunk| chunk.strip_prefix(CHUNK_CONTINUES).unwrap())
                .chain([*last])
                .collect();
            assert_eq!(joined, text, "max {max}");
        }
    }

    #[test]
    fn chunked_text_leaves_fitting_and_binary_frames_whole() {
        let text = "x".repeat(16);
        for max in [16, 17] {
            let frames = chunk_text_frame(Message::text(text.clone()), max);
            assert_eq!(chunk_texts(&frames), [text.as_str()]);
        }
        let frames = chunk_text_frame(Message::text(text.clone()), 15);
        assert_eq!(chunk_texts(&frames).len(), 2);
        let binary = Message::binary(vec![FORMAT_RAW; 64]);
        assert_eq!(chunk_text_frame(binary.clone(), 8), [binary]);
    }

    #[test]
    fn chunk_bound_fits_a_default_tungstenite_reader() {
        let reader = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        assert!(MAX_CHUNKED_TEXT_FRAME_BYTES <= reader.max_frame_size.unwrap());
        assert!(MAX_CHUNKED_TEXT_FRAME_BYTES <= reader.max_message_size.unwrap());
    }

    #[tokio::test]
    async fn outgoing_frames_preserve_text_fallback_and_select_envelope_format() {
        let small = ServerMessage::Pong { timestamp: 7 };
        assert!(matches!(
            encode_server_message(&small, false).await.unwrap(),
            Message::Text(_)
        ));

        let raw = encode_server_message(&small, true).await.unwrap();
        let Message::Binary(raw) = raw else {
            panic!("negotiated small frame must use the raw binary envelope");
        };
        assert_eq!(raw[0], FORMAT_RAW);
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&decode_envelope(&raw, 1024).unwrap()).unwrap(),
            ServerMessage::Pong { timestamp: 7 },
        ));

        let large = ServerMessage::error("x".repeat(COMPRESSION_THRESHOLD * 2));
        let gzip = encode_server_message(&large, true).await.unwrap();
        let Message::Binary(gzip) = gzip else {
            panic!("negotiated large frame must use gzip");
        };
        assert_eq!(gzip[0], FORMAT_GZIP);
        assert_eq!(
            decode_envelope(&gzip, 4096).unwrap(),
            serde_json::to_string(&large).unwrap(),
        );
    }
}
