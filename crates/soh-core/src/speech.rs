//! Whisper speech-to-subtitle transcription shared by the manual speech route
//! and the automatic provider-miss fallback.

use crate::audio_subtitle_web::{adjust_subtitle_timing, parse_audio_tracks};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Longest single clip the manual route may request.
pub const MAX_CLIP_SECONDS: u64 = 120;
/// Window size used when transcribing a whole video automatically.
pub const AUTO_WINDOW_SECONDS: u64 = 300;
/// Maximum number of windows (about 3.3 hours) transcribed automatically.
pub const AUTO_MAX_WINDOWS: u64 = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechError {
    Unavailable(String),
    BadRequest(String),
    BadGateway(String),
    Unprocessable(String),
}

impl SpeechError {
    pub fn status(&self) -> u16 {
        match self {
            SpeechError::Unavailable(_) => 503,
            SpeechError::BadRequest(_) => 400,
            SpeechError::BadGateway(_) => 502,
            SpeechError::Unprocessable(_) => 422,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            SpeechError::Unavailable(message)
            | SpeechError::BadRequest(message)
            | SpeechError::BadGateway(message)
            | SpeechError::Unprocessable(message) => message,
        }
    }
}

fn unavailable(message: &str) -> SpeechError {
    SpeechError::Unavailable(message.to_string())
}
fn bad_request(message: &str) -> SpeechError {
    SpeechError::BadRequest(message.to_string())
}
fn bad_gateway(message: &str) -> SpeechError {
    SpeechError::BadGateway(message.to_string())
}
fn unprocessable(message: &str) -> SpeechError {
    SpeechError::Unprocessable(message.to_string())
}

/// True when a Whisper HTTP service URL or a local command is configured.
pub fn ready(settings: &Value) -> bool {
    let url = settings
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let command = settings
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    url || command
}

pub fn model_valid(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 120
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:/-".contains(&byte))
}

fn temp_name(path: &Path, suffix: &str, window: u64) -> std::path::PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        ".speech-{}-{}-{suffix}",
        std::process::id(),
        window
    ))
}

fn wait_child(child: &mut Child, seconds: u64) -> Result<bool, ()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    }
}

/// Extract one audio clip to a temporary WAV file. Returns the WAV bytes.
fn extract_clip(
    path: &Path,
    track: u64,
    start: u64,
    seconds: u64,
    wav: &Path,
) -> Result<Vec<u8>, SpeechError> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-ss",
            &start.to_string(),
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            &format!("0:{track}"),
            "-vn",
            "-sn",
            "-dn",
            "-t",
            &seconds.to_string(),
            "-ac",
            "1",
            "-ar",
            "16000",
            "-af",
            "aresample=async=1:first_pts=0",
            "-map_metadata",
            "-1",
            "-c:a",
            "pcm_s16le",
            "-fs",
            "3840045",
            "-f",
            "wav",
            "-y",
        ])
        .arg(wav)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable("ffmpeg is required for speech subtitle extraction."))?;
    let ffmpeg_seconds = 22 + seconds / 4;
    match wait_child(&mut child, ffmpeg_seconds) {
        Ok(true) => {}
        _ => {
            let _ = std::fs::remove_file(wav);
            return Err(unprocessable(
                "No usable audio was available within that clip.",
            ));
        }
    }
    let audio = std::fs::read(wav).map_err(|_| {
        let _ = std::fs::remove_file(wav);
        unprocessable("No usable audio was available within that clip.")
    })?;
    let _ = std::fs::remove_file(wav);
    if audio.len() < 300 || audio.len() > 3_840_100 {
        return Err(unprocessable(
            "No usable audio was available within that clip.",
        ));
    }
    Ok(audio)
}

fn run_whisper_command(
    settings: &Value,
    wav: &Path,
    output: &Path,
    language: &str,
    model: &str,
    seconds: u64,
) -> Result<Vec<u8>, SpeechError> {
    let command = settings["command"].as_str().unwrap_or("").trim();
    let _ = std::fs::remove_file(output);
    let mut child = Command::new("sh")
        .args(["-c", &format!("{{ {command}; }} > \"$SOH_SRT_OUTPUT\"")])
        .env("SOH_AUDIO_PATH", wav)
        .env("SOH_SRT_OUTPUT", output)
        .env("SOH_LANGUAGE", language)
        .env("SOH_MODEL", model)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable("The configured Whisper command could not start."))?;
    let timeout = 50 + seconds;
    if let Err(()) = wait_child(&mut child, timeout) {
        let _ = std::fs::remove_file(wav);
        let _ = std::fs::remove_file(output);
        return Err(bad_gateway(
            "The Whisper command timed out while generating subtitles.",
        ));
    }
    let raw = std::fs::read(output).unwrap_or_default();
    let _ = std::fs::remove_file(output);
    if raw.len() < 8 || raw.len() > 4_000_000 {
        return Err(bad_gateway(
            "The Whisper command did not produce a valid timed SRT.",
        ));
    }
    Ok(raw)
}

fn run_whisper_http(
    settings: &Value,
    audio: &[u8],
    language: &str,
    model: &str,
    seconds: u64,
) -> Result<Vec<u8>, SpeechError> {
    let url = settings["url"].as_str().unwrap_or("").trim_end_matches('/');
    let boundary = format!("soh{}", std::process::id());
    let mut form = Vec::new();
    for (name, value) in [
        ("model", model),
        ("response_format", "srt"),
        ("language", language),
    ] {
        if !value.is_empty() {
            write!(
                &mut form,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .unwrap()
        }
    }
    write!(&mut form,"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech-clip.wav\"\r\nContent-Type: audio/wav\r\n\r\n").unwrap();
    form.extend_from_slice(audio);
    write!(&mut form, "\r\n--{boundary}--\r\n").unwrap();
    let agent = crate::outbound::agent(0, Some(Duration::from_secs(55 + seconds)))
        .map_err(|_| bad_gateway("The speech service is unavailable."))?;
    let mut req = agent.post(&format!("{url}/audio/transcriptions")).set(
        "Content-Type",
        &format!("multipart/form-data; boundary={boundary}"),
    );
    if let Some(key) = settings["api_key"].as_str().filter(|value| !value.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }
    let response = req
        .send_bytes(&form)
        .map_err(|_| bad_gateway("The speech server did not return a valid timed SRT."))?;
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(4_194_305)
        .read_to_end(&mut raw)
        .map_err(|_| bad_gateway("The speech server did not return a valid timed SRT."))?;
    Ok(raw)
}

/// Transcribe `seconds` of the audio track `track` starting at `start` and
/// return an SRT whose cue times are shifted to the video timeline.
pub fn transcribe_clip(
    path: &Path,
    track: u64,
    start: u64,
    seconds: u64,
    language: &str,
    settings: &Value,
) -> Result<String, SpeechError> {
    let model = settings["model"].as_str().unwrap_or("whisper-1");
    if !model_valid(model) {
        return Err(bad_request("Enter a supported speech model ID."));
    }
    let url = settings["url"].as_str().unwrap_or("").trim_end_matches('/');
    let command = settings["command"].as_str().unwrap_or("").trim();
    if url.is_empty() && command.is_empty() {
        return Err(unavailable(
            "Connect an SRT-capable Whisper speech server or configure a Whisper command under Connections first.",
        ));
    }
    let wav = temp_name(path, "wav", start);
    let audio = extract_clip(path, track, start, seconds, &wav)?;
    let raw = if url.is_empty() {
        let output = temp_name(path, "srt", start);
        let raw = run_whisper_command(settings, &wav, &output, language, model, seconds)?;
        let _ = std::fs::remove_file(&wav);
        raw
    } else {
        let _ = std::fs::remove_file(&wav);
        run_whisper_http(settings, &audio, language, model, seconds)?
    };
    let shifted = adjust_subtitle_timing(
        &raw,
        &json!({"offsetMs": start * 1000, "fromFps": "same", "toFps": "same"}),
    )
    .map_err(|_| bad_gateway("The speech provider did not return a valid timed SRT."))?;
    String::from_utf8(shifted)
        .map_err(|_| bad_gateway("The speech provider did not return a valid timed SRT."))
}

/// Choose the audio stream to transcribe: the first ordinary track whose
/// language matches `language`, else the first ordinary track, else the first
/// track at all. Returns `None` when the file has no audio tracks.
pub fn choose_audio_track(raw_ffprobe: &[u8], language: &str) -> Option<u16> {
    let tracks = parse_audio_tracks(raw_ffprobe).ok()?;
    let wanted = crate::subtitles::subtitle_language(language);
    tracks
        .iter()
        .filter(|track| !track.commentary)
        .find(|track| {
            wanted.is_some()
                && crate::subtitles::subtitle_language(&track.language) == wanted
        })
        .or_else(|| tracks.iter().find(|track| !track.commentary))
        .or_else(|| tracks.first())
        .map(|track| track.index)
}

pub fn probe_audio_tracks(path: &Path) -> Result<Vec<u8>, SpeechError> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index:stream_tags=language:stream_disposition=comment",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| unavailable("ffprobe is required for speech subtitle discovery."))?;
    if !output.status.success() || output.stdout.len() > 96_000 {
        return Err(unprocessable("The video audio tracks could not be verified."));
    }
    Ok(output.stdout)
}

/// Renumber and join SRT parts produced by consecutive windows.
pub fn merge_srt(parts: &[String]) -> String {
    let mut out = String::new();
    let mut index = 1u32;
    for part in parts {
        for block in part.replace("\r\n", "\n").trim().split("\n\n") {
            let mut lines = block.lines().map(str::trim).filter(|line| !line.is_empty());
            let Some(first) = lines.next() else {
                continue;
            };
            let rest: Vec<&str> = if first.parse::<u32>().is_ok() {
                lines.collect()
            } else {
                std::iter::once(first).chain(lines).collect()
            };
            if rest.len() < 2 || !rest[0].contains("-->") {
                continue;
            }
            out.push_str(&format!("{index}\n{}\n\n", rest.join("\n")));
            index += 1;
        }
    }
    out
}

/// Transcribe a whole video's audio track in bounded windows and return the
/// merged SRT on the video timeline.
pub fn transcribe_media(
    path: &Path,
    language: &str,
    settings: &Value,
) -> Result<String, SpeechError> {
    if !ready(settings) {
        return Err(unavailable(
            "Connect an SRT-capable Whisper speech server or configure a Whisper command under Connections first.",
        ));
    }
    let probe = probe_audio_tracks(path)?;
    let track = choose_audio_track(&probe, language)
        .ok_or_else(|| unprocessable("The video has no audio track to transcribe."))?
        as u64;
    let mut parts: Vec<String> = Vec::new();
    for window in 0..AUTO_MAX_WINDOWS {
        let start = window * AUTO_WINDOW_SECONDS;
        match transcribe_clip(
            path,
            track,
            start,
            AUTO_WINDOW_SECONDS,
            language,
            settings,
        ) {
            Ok(part) => {
                if !part.trim().is_empty() {
                    parts.push(part);
                }
            }
            Err(SpeechError::Unprocessable(_)) if window > 0 => break,
            Err(error) => return Err(error),
        }
    }
    let merged = merge_srt(&parts);
    if merged.trim().is_empty() {
        return Err(bad_gateway(
            "The speech provider did not return a valid timed SRT.",
        ));
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_renumbers_blocks_from_each_window() {
        let first = "1\n00:00:00,000 --> 00:00:01,000\nOne\n\n2\n00:00:01,000 --> 00:00:02,000\nTwo\n".to_string();
        let second = "1\n00:05:00,000 --> 00:05:01,000\nThree\n".to_string();
        let merged = merge_srt(&[first, second]);
        assert_eq!(
            merged,
            "1\n00:00:00,000 --> 00:00:01,000\nOne\n\n2\n00:00:01,000 --> 00:00:02,000\nTwo\n\n3\n00:05:00,000 --> 00:05:01,000\nThree\n\n"
        );
    }

    #[test]
    fn readiness_and_model_validation_follow_settings() {
        assert!(!ready(&json!({})));
        assert!(!ready(&json!({"url":"  ","command":""})));
        assert!(ready(&json!({"url":"http://whisper:9000/v1"})));
        assert!(ready(&json!({"command":"whisper-cli"})));
        assert!(model_valid("whisper-1"));
        assert!(model_valid("Systran/faster-whisper-small"));
        assert!(!model_valid("bad model!"));
        assert!(!model_valid(&"x".repeat(121)));
    }

    #[test]
    fn choose_audio_track_prefers_matching_language_then_first() {
        let probe = br#"{"streams":[
            {"index":1,"tags":{"language":"jpn"},"disposition":{"comment":0}},
            {"index":2,"tags":{"language":"eng"},"disposition":{"comment":0}},
            {"index":3,"tags":{"language":"eng"},"disposition":{"comment":1}}
        ]}"#;
        assert_eq!(choose_audio_track(probe, "en"), Some(2));
        assert_eq!(choose_audio_track(probe, "de"), Some(1));
        let empty = br#"{"streams":[]}"#;
        assert_eq!(choose_audio_track(empty, "en"), None);
    }
}
