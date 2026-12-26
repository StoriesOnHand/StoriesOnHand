//! Bounded media stream probing for MediaInfo naming tokens.
//!
//! Videos are inspected with one bounded `ffprobe` call after the download
//! completes and before naming renders the imported filename. The measured
//! stream summary is attached to the naming item, persisted on the job's
//! `imported` record, and returned as a notice when the tool is missing,
//! broken or too slow. A probe failure never fails an import: the file keeps
//! the filename naming produced without MediaInfo tokens.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

/// Upper bound for one probe; the worker tick never waits longer per file.
pub const DEFAULT_TIMEOUT_MS: u64 = 3_000;
/// Reads are capped so a malformed file cannot exhaust memory.
const MAX_OUTPUT: usize = 512 * 1024;
const MAX_ERROR: usize = 64 * 1024;
/// `ffprobe` lookup override (absolute path or command name). Defaults to
/// `ffprobe` from `PATH`. Intended for containers and deterministic tests.
const TOOL_ENV: &str = "SOH_FFPROBE";
/// Probe timeout override in milliseconds, clamped to 50..=10000.
const TIMEOUT_ENV: &str = "SOH_FFPROBE_TIMEOUT_MS";

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeOutcome {
    /// Measured `_namingMetadata` fields; `None` when nothing was measured.
    pub metadata: Option<Value>,
    /// Shown to the operator when the probe could not run or timed out.
    pub notice: Option<String>,
    pub elapsed_ms: u128,
}

/// Tool used for probing. `SOH_FFPROBE` overrides the `ffprobe` on `PATH`.
pub fn tool_name() -> String {
    std::env::var(TOOL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "ffprobe".to_string())
}

/// Probe timeout. Defaults to three seconds; operators and tests can shorten
/// or lengthen it within 50 ms..10 s through `SOH_FFPROBE_TIMEOUT_MS`.
pub fn timeout() -> Duration {
    let millis = std::env::var(TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|value| value.clamp(50, 10_000))
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    Duration::from_millis(millis)
}

fn notice(reason: &str) -> String {
    format!(
        "Video stream details were not read ({reason}). The file was imported using the filename without MediaInfo tokens."
    )
}

fn command(tool: &str, path: &Path) -> Command {
    let mut command = Command::new(tool);
    command
        .args([
            "-v",
            "error",
            "-max_alloc",
            "33554432",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov,matroska,webm,avi",
            "-probesize",
            "2000000",
            "-analyzeduration",
            "2000000",
            "-show_entries",
            "stream=index,codec_type,codec_name,channels,channel_layout,bits_per_raw_sample,pix_fmt:stream_tags=language,stereo_mode:stream_disposition=default",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Run the probe in its own process group so a wrapper script and any
    // children it started are terminated together at the deadline.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

/// Read a pipe into a shared buffer without blocking the caller. Output past
/// `limit` is drained but not stored, so the tool can never block on a full
/// pipe and a malformed file cannot exhaust memory.
fn read_into(pipe: Option<impl Read>, limit: usize, buffer: Arc<Mutex<Vec<u8>>>) {
    let Some(mut pipe) = pipe else { return };
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if let Ok(mut out) = buffer.lock() {
                    if out.len() < limit {
                        let take = count.min(limit - out.len());
                        out.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
    }
}

fn wait_for_reader(handle: &std::thread::JoinHandle<()>, deadline: Instant) {
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn contents(buffer: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    buffer.lock().map(|out| out.clone()).unwrap_or_default()
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            // SAFETY: the child leads its own process group (process_group(0)
            // above), so a negative pid signals only that group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Probe `path` with the configured tool and timeout.
pub fn probe(path: &Path) -> ProbeOutcome {
    probe_with(path, &tool_name(), timeout())
}

/// Probe with an explicit tool and timeout. The child is killed at the
/// deadline so one slow file cannot stall the worker tick.
pub fn probe_with(path: &Path, tool: &str, timeout: Duration) -> ProbeOutcome {
    let started = Instant::now();
    let mut command = command(tool, path);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            return ProbeOutcome {
                metadata: None,
                notice: Some(notice("ffprobe is not available")),
                elapsed_ms: started.elapsed().as_millis(),
            };
        }
    };
    let stdout_buffer = Arc::new(Mutex::new(Vec::new()));
    let stderr_buffer = Arc::new(Mutex::new(Vec::new()));
    let out_reader = std::thread::spawn({
        let buffer = Arc::clone(&stdout_buffer);
        let stdout = child.stdout.take();
        move || read_into(stdout, MAX_OUTPUT, buffer)
    });
    let err_reader = std::thread::spawn({
        let buffer = Arc::clone(&stderr_buffer);
        let stderr = child.stderr.take();
        move || read_into(stderr, MAX_ERROR, buffer)
    });
    let deadline = Instant::now() + timeout;
    let finished = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                terminate(&mut child);
                break Ok(None);
            }
            Err(_) => {
                terminate(&mut child);
                break Err(());
            }
        }
    };
    // Readers see EOF when the tool (and its process group) is gone; wait
    // briefly so normal output is complete, but never block on a stray child.
    let reader_deadline = Instant::now() + Duration::from_millis(250);
    wait_for_reader(&out_reader, reader_deadline);
    wait_for_reader(&err_reader, reader_deadline);
    let stdout = contents(&stdout_buffer);
    let stderr = contents(&stderr_buffer);
    let elapsed_ms = started.elapsed().as_millis();
    match finished {
        Err(()) => ProbeOutcome {
            metadata: None,
            notice: Some(notice("ffprobe could not be executed")),
            elapsed_ms,
        },
        Ok(None) => ProbeOutcome {
            metadata: None,
            notice: Some(notice(&format!(
                "ffprobe timed out after {} ms",
                timeout.as_millis()
            ))),
            elapsed_ms,
        },
        Ok(Some(status)) if !status.success() => {
            let stderr = String::from_utf8_lossy(&stderr);
            if unrecognized_media(&stderr) {
                // A file that is not media (for example a truncated download
                // or a test fixture) is skipped without nagging the operator.
                return ProbeOutcome { metadata: None, notice: None, elapsed_ms };
            }
            ProbeOutcome {
                metadata: None,
                notice: Some(notice(&format!(
                    "ffprobe exited with status {}",
                    status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into())
                ))),
                elapsed_ms,
            }
        }
        Ok(Some(_)) => {
            if stdout.len() >= MAX_OUTPUT {
                return ProbeOutcome {
                    metadata: None,
                    notice: Some(notice("ffprobe returned an unsupported response")),
                    elapsed_ms,
                };
            }
            match parse_probe(&stdout) {
                Some(metadata) => ProbeOutcome { metadata: Some(metadata), notice: None, elapsed_ms },
                None => ProbeOutcome {
                    metadata: None,
                    notice: Some(notice("ffprobe returned an unsupported response")),
                    elapsed_ms,
                },
            }
        }
    }
}

fn unrecognized_media(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "invalid data found when processing input",
        "invalid argument",
        "moov atom not found",
        "format not on whitelist",
        "end of file",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Parse `ffprobe -show_entries stream=... -of json` output into the flat
/// `_namingMetadata` fields read by `naming::values`.
pub fn parse_probe(raw: &[u8]) -> Option<Value> {
    let value: Value = serde_json::from_slice(raw).ok()?;
    let streams = value.get("streams")?.as_array()?;
    if streams.len() > 256 {
        return None;
    }
    let video = pick_stream(streams, "video");
    let audio = pick_stream(streams, "audio");
    let mut meta = Map::new();
    if let Some(stream) = video {
        let codec = stream.get("codec_name").and_then(Value::as_str).map(video_codec).unwrap_or_default();
        if !codec.is_empty() {
            meta.insert("videoCodec".into(), json!(codec));
        }
        let depth = video_bit_depth(stream);
        if !depth.is_empty() {
            meta.insert("videoBitDepth".into(), json!(depth));
        }
        if let Some(mode) = stream.pointer("/tags/stereo_mode").and_then(Value::as_str).and_then(three_d) {
            meta.insert("threeD".into(), json!(mode));
        }
    }
    if let Some(stream) = audio {
        let codec = stream.get("codec_name").and_then(Value::as_str).map(audio_codec).unwrap_or_default();
        if !codec.is_empty() {
            meta.insert("audioCodec".into(), json!(codec));
        }
        let channels = audio_channels(
            stream.get("channels").and_then(Value::as_u64),
            stream.get("channel_layout").and_then(Value::as_str),
        );
        if !channels.is_empty() {
            meta.insert("audioChannels".into(), json!(channels));
        }
    }
    let audio_languages = languages(streams, &["audio"]);
    if !audio_languages.is_empty() {
        meta.insert("audioLanguages".into(), json!(audio_languages));
    }
    let subtitle_languages = languages(streams, &["subtitle"]);
    if !subtitle_languages.is_empty() {
        meta.insert("subtitleLanguages".into(), json!(subtitle_languages));
    }
    if meta.is_empty() {
        None
    } else {
        Some(Value::Object(meta))
    }
}

fn pick_stream<'a>(streams: &'a [Value], kind: &str) -> Option<&'a Value> {
    let matching = || {
        streams
            .iter()
            .filter(move |stream| stream.get("codec_type").and_then(Value::as_str) == Some(kind))
    };
    matching()
        .find(|stream| stream.pointer("/disposition/default").and_then(Value::as_i64) == Some(1))
        .or_else(|| matching().next())
}

fn languages(streams: &[Value], kinds: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for stream in streams {
        let kind = stream.get("codec_type").and_then(Value::as_str).unwrap_or("");
        if !kinds.contains(&kind) {
            continue;
        }
        if let Some(code) = stream
            .pointer("/tags/language")
            .and_then(Value::as_str)
            .and_then(language_code)
        {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}

fn video_codec(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => String::new(),
        "h264" | "avc" | "avc1" => "H.264".into(),
        "hevc" | "h265" => "H.265".into(),
        "av1" | "av01" => "AV1".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg2video" => "MPEG-2".into(),
        "mpeg4" | "msmpeg4v3" => "MPEG-4".into(),
        "vc1" => "VC-1".into(),
        "mjpeg" => "MJPEG".into(),
        "prores" => "ProRes".into(),
        "dnxhd" => "DNxHD".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn audio_codec(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return String::new();
    }
    if lower.starts_with("pcm_") {
        return "PCM".into();
    }
    match lower.as_str() {
        "aac" => "AAC".into(),
        "ac3" => "AC3".into(),
        "eac3" => "DDP".into(),
        "truehd" => "TrueHD".into(),
        "dts" => "DTS".into(),
        "flac" => "FLAC".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "mp3" => "MP3".into(),
        "mp2" => "MP2".into(),
        "alac" => "ALAC".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn video_bit_depth(stream: &Value) -> String {
    if let Some(depth) = stream
        .get("bits_per_raw_sample")
        .and_then(|value| value.as_str().map(str::to_string).or_else(|| value.as_u64().map(|n| n.to_string())))
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|depth| (1..=32).contains(depth))
    {
        return depth.to_string();
    }
    let pix_fmt = stream.get("pix_fmt").and_then(Value::as_str).unwrap_or("");
    if pix_fmt.is_empty() {
        return String::new();
    }
    let lower = pix_fmt.to_ascii_lowercase();
    for (marker, depth) in [("p016", "16"), ("16le", "16"), ("16be", "16"), ("p012", "12"), ("12le", "12"), ("12be", "12"), ("p010", "10"), ("10le", "10"), ("10be", "10")] {
        if lower.contains(marker) {
            return depth.into();
        }
    }
    "8".into()
}

fn audio_channels(channels: Option<u64>, layout: Option<&str>) -> String {
    if let Some(layout) = layout {
        let base = layout.split('(').next().unwrap_or(layout).trim();
        let named = match base {
            "" => "",
            "mono" => "1.0",
            "stereo" => "2.0",
            "quad" => "4.0",
            "hexagonal" => "6.0",
            "octagonal" => "8.0",
            "downmix" => "",
            other => other,
        };
        if !named.is_empty() {
            return named.to_string();
        }
    }
    match channels {
        Some(1) => "1.0".into(),
        Some(2) => "2.0".into(),
        Some(3) => "3.0".into(),
        Some(4) => "4.0".into(),
        Some(5) => "5.0".into(),
        Some(6) => "5.1".into(),
        Some(7) => "6.1".into(),
        Some(8) => "7.1".into(),
        Some(n) if n > 0 => format!("{n}.0"),
        _ => String::new(),
    }
}

fn three_d(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    let label = match value.as_str() {
        "" => return None,
        "block_lr" | "side_by_side" | "left_right" | "sbs" => "SBS",
        "block_rl" => "SBS",
        "top_bottom" | "tab" => "TAB",
        "frame_sequential" | "frame_packing" => "Frame Packed",
        other => other,
    };
    Some(label.to_string())
}

/// ISO 639-2 and 639-1 tags become short display codes (`eng` -> `EN`).
fn language_code(raw: &str) -> Option<String> {
    let tag = raw.trim().to_ascii_lowercase();
    if tag.is_empty() || matches!(tag.as_str(), "und" | "unknown" | "zxx" | "mis" | "mul") {
        return None;
    }
    let code = match tag.as_str() {
        "eng" | "en" => "EN",
        "deu" | "ger" | "de" => "DE",
        "fra" | "fre" | "fr" => "FR",
        "spa" | "es" => "ES",
        "ita" | "it" => "IT",
        "jpn" | "ja" => "JA",
        "kor" | "ko" => "KO",
        "zho" | "chi" | "zh" => "ZH",
        "por" | "pt" => "PT",
        "rus" | "ru" => "RU",
        "ara" | "ar" => "AR",
        "hin" | "hi" => "HI",
        "nld" | "dut" | "nl" => "NL",
        "pol" | "pl" => "PL",
        "swe" | "sv" => "SV",
        "nor" | "no" => "NO",
        "dan" | "da" => "DA",
        "fin" | "fi" => "FI",
        "ces" | "cze" | "cs" => "CS",
        "hun" | "hu" => "HU",
        "tur" | "tr" => "TR",
        "ell" | "gre" | "el" => "EL",
        "heb" | "he" => "HE",
        "tha" | "th" => "TH",
        "vie" | "vi" => "VI",
        "ukr" | "uk" => "UK",
        "ron" | "rum" | "ro" => "RO",
        "bul" | "bg" => "BG",
        "hrv" | "hr" => "HR",
        "srp" | "sr" => "SR",
        "slk" | "slo" | "sk" => "SK",
        "slv" | "sl" => "SI",
        "lit" | "lt" => "LT",
        "lav" | "lv" => "LV",
        "est" | "et" => "ET",
        "fas" | "per" | "fa" => "FA",
        "ind" | "id" => "ID",
        "msa" | "may" | "ms" => "MS",
        "tgl" | "tl" => "TL",
        "ben" | "bn" => "BN",
        "tam" | "ta" => "TA",
        "tel" | "te" => "TE",
        "mal" | "ml" => "ML",
        "kan" | "kn" => "KN",
        "mar" | "mr" => "MR",
        "guj" | "gu" => "GU",
        "pan" | "pa" => "PA",
        "urd" | "ur" => "UR",
        other if other.len() == 2 => return Some(other.to_ascii_uppercase()),
        other => return Some(other.to_ascii_uppercase()),
    };
    Some(code.to_string())
}

/// Merge measured fields over any existing `_namingMetadata` on the item.
pub fn apply_to_item(item: &Value, metadata: &Value) -> Value {
    let mut out = item.clone();
    let mut merged = out
        .get("_namingMetadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(fields) = metadata.as_object() {
        for (key, value) in fields {
            merged.insert(key.clone(), value.clone());
        }
    }
    if let Some(object) = out.as_object_mut() {
        object.insert("_namingMetadata".into(), Value::Object(merged));
    }
    out
}

fn normalized_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

/// Read the measured stream metadata stored on a job's `imported` record for
/// a library-relative path. Accepts the top-level `mediaInfo` map and the
/// older `metadata.mediaInfo` placement.
pub fn stored_metadata(imported: &Value, relative: &str) -> Option<Value> {
    let wanted = normalized_path(relative);
    let maps = [imported.get("mediaInfo"), imported.pointer("/metadata/mediaInfo")];
    for map in maps.into_iter().flatten() {
        let Some(object) = map.as_object() else { continue };
        if let Some(found) = object.get(&wanted).or_else(|| object.get(relative)) {
            return Some(found.clone());
        }
        if let Some((_, found)) = object
            .iter()
            .find(|(key, _)| normalized_path(key) == wanted)
        {
            return Some(found.clone());
        }
    }
    None
}

/// Rebuild the naming item for an already imported file from the stored job
/// record, so a naming preview or re-render matches the delivered filename.
pub fn naming_item_with_stored(item: &Value, imported: &Value, relative: &str) -> Value {
    match stored_metadata(imported, relative) {
        Some(metadata) => apply_to_item(item, &metadata),
        None => item.clone(),
    }
}

/// Library-relative form of `path` under `root`, matching the values stored
/// in `acquisition_job.imported.files`.
pub fn relative_to(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()
        .map(|value| value.to_string_lossy().replace('\\', "/"))
}

/// Extensions probed as video. Other imported media (books, audio) keep the
/// filename naming already produced.
pub const VIDEO_EXTENSIONS: [&str; 6] = ["mkv", "mp4", "m4v", "avi", "mov", "webm"];

pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|extension| VIDEO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Stable map key for a persisted probe: the library-relative path.
pub fn media_info_entry(map: &mut BTreeMap<String, Value>, relative: &str, metadata: Option<&Value>) {
    if let Some(metadata) = metadata {
        map.insert(normalized_path(relative), metadata.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_probe() -> Vec<u8> {
        br#"{
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "h264", "pix_fmt": "yuv420p", "bits_per_raw_sample": "8", "disposition": {"default": 1}},
                {"index": 1, "codec_type": "audio", "codec_name": "eac3", "channels": 6, "channel_layout": "5.1(side)", "disposition": {"default": 1}, "tags": {"language": "eng"}},
                {"index": 2, "codec_type": "subtitle", "codec_name": "subrip", "tags": {"language": "eng"}}
            ]
        }"#
        .to_vec()
    }

    #[test]
    fn media_probe_maps_stream_fields_to_naming_metadata() {
        let metadata = parse_probe(&fixture_probe()).unwrap();
        assert_eq!(metadata["videoCodec"], json!("H.264"));
        assert_eq!(metadata["videoBitDepth"], json!("8"));
        assert_eq!(metadata["audioCodec"], json!("DDP"));
        assert_eq!(metadata["audioChannels"], json!("5.1"));
        assert_eq!(metadata["audioLanguages"], json!(["EN"]));
        assert_eq!(metadata["subtitleLanguages"], json!(["EN"]));
        // 10-bit HEVC is read from bits_per_raw_sample, else from pix_fmt.
        let hevc = parse_probe(
            br#"{"streams":[{"codec_type":"video","codec_name":"hevc","pix_fmt":"yuv420p10le","bits_per_raw_sample":""},{"codec_type":"audio","codec_name":"ac3","channels":2,"channel_layout":"stereo","tags":{"language":"deu"}}]}"#,
        )
        .unwrap();
        assert_eq!(hevc["videoCodec"], json!("H.265"));
        assert_eq!(hevc["videoBitDepth"], json!("10"));
        assert_eq!(hevc["audioCodec"], json!("AC3"));
        assert_eq!(hevc["audioChannels"], json!("2.0"));
        assert_eq!(hevc["audioLanguages"], json!(["DE"]));
        assert!(parse_probe(br#"{"streams":[]}"#).is_none());
        assert!(parse_probe(b"not json").is_none());
    }

    #[test]
    fn media_probe_missing_tool_is_a_safe_notice() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.mkv");
        std::fs::write(&path, b"video").unwrap();
        let outcome = probe_with(&path, "/nonexistent/soh-ffprobe-binary", Duration::from_secs(3));
        assert!(outcome.metadata.is_none());
        let notice = outcome.notice.expect("notice");
        assert!(notice.contains("not available"), "{notice}");
        assert!(outcome.elapsed_ms < 2_000, "{}", outcome.elapsed_ms);
    }

    #[cfg(unix)]
    #[test]
    fn media_probe_broken_tool_and_timeout_are_bounded_notices() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.mkv");
        std::fs::write(&path, b"video").unwrap();
        let broken = temp.path().join("broken-ffprobe");
        std::fs::write(&broken, "#!/bin/sh\necho boom >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        let outcome = probe_with(&path, broken.to_str().unwrap(), Duration::from_secs(3));
        assert!(outcome.metadata.is_none());
        let notice = outcome.notice.expect("notice");
        assert!(notice.contains("status 3"), "{notice}");

        let slow = temp.path().join("slow-ffprobe");
        std::fs::write(&slow, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        let outcome = probe_with(&path, slow.to_str().unwrap(), Duration::from_millis(250));
        let elapsed = started.elapsed();
        assert!(outcome.metadata.is_none());
        assert!(outcome.notice.expect("notice").contains("timed out"));
        assert!(elapsed < Duration::from_secs(2), "timeout not bounded: {elapsed:?}");
    }

    #[test]
    fn media_probe_unrecognized_media_is_skipped_without_a_notice() {
        if Command::new("ffprobe").arg("-version").output().is_err() {
            eprintln!("skipping: ffprobe is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.mkv");
        std::fs::write(&path, vec![7u8; 256]).unwrap();
        let outcome = probe_with(&path, "ffprobe", Duration::from_secs(3));
        assert!(outcome.metadata.is_none());
        assert!(outcome.notice.is_none(), "{:?}", outcome.notice);
    }

    #[test]
    fn media_probe_measures_real_fixture_under_three_seconds() {
        if Command::new("ffmpeg").arg("-version").output().is_err()
            || Command::new("ffprobe").arg("-version").output().is_err()
        {
            eprintln!("skipping: ffmpeg/ffprobe is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let fixture = temp.path().join("Fixture.mkv");
        let status = Command::new("ffmpeg")
            .args([
                "-v", "error", "-y",
                "-f", "lavfi", "-i", "color=black:s=160x90:r=1:d=2",
                "-f", "lavfi", "-i", "sine=frequency=420:duration=2",
                "-map", "0:v", "-map", "1:a",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "eac3", "-ac", "6", "-channel_layout", "5.1",
                "-metadata:s:a:0", "language=eng",
            ])
            .arg(&fixture)
            .status()
            .unwrap();
        assert!(status.success());
        let outcome = probe(&fixture);
        let metadata = outcome.metadata.expect("measured metadata");
        assert_eq!(metadata["videoCodec"], json!("H.264"));
        assert_eq!(metadata["videoBitDepth"], json!("8"));
        assert_eq!(metadata["audioCodec"], json!("DDP"));
        assert_eq!(metadata["audioChannels"], json!("5.1"));
        assert_eq!(metadata["audioLanguages"], json!(["EN"]));
        assert!(outcome.notice.is_none());
        assert!(outcome.elapsed_ms < 3_000, "probe took {} ms", outcome.elapsed_ms);
        eprintln!("media_probe fixture measured in {} ms", outcome.elapsed_ms);
    }

    #[test]
    fn media_probe_stored_metadata_round_trips_through_imported_record() {
        let item = json!({"title": "Example Movie", "year": 2020, "kind": "movie"});
        let metadata = parse_probe(&fixture_probe()).unwrap();
        let item = apply_to_item(&item, &metadata);
        let mut map = BTreeMap::new();
        media_info_entry(&mut map, "movies/Example Movie (2020)/Example Movie.mkv", Some(&metadata));
        let imported = json!({"files": ["movies/Example Movie (2020)/Example Movie.mkv"], "mediaInfo": map});
        let stored = stored_metadata(&imported, "movies/Example Movie (2020)/Example Movie.mkv").unwrap();
        assert_eq!(stored["audioCodec"], json!("DDP"));
        assert!(stored_metadata(&imported, "movies/other.mkv").is_none());
        let again = naming_item_with_stored(&json!({"title": "Example Movie"}), &imported, "movies/Example Movie (2020)/Example Movie.mkv");
        assert_eq!(again["_namingMetadata"]["videoCodec"], json!("H.264"));
        assert_eq!(item["_namingMetadata"]["audioChannels"], json!("5.1"));
    }
}
