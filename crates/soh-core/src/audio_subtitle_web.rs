//! Audio and subtitle web-core policy with side effects behind traits/callbacks.

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use url::Url;

pub const MAX_AUDIO_SECONDS: f64 = 48.0 * 3600.0;
pub const MAX_SUBTITLE_FILE: usize = 4 * 1024 * 1024;
pub const AUDIO_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS native_audio_position(owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,edition TEXT NOT NULL,position REAL NOT NULL,duration REAL NOT NULL,finished INTEGER NOT NULL,revision TEXT NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(owner_id,catalog_id,edition));";
pub const SPEECH_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS speech_subtitle_job(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,media TEXT NOT NULL,stream_index INTEGER NOT NULL,start_seconds INTEGER NOT NULL,seconds INTEGER NOT NULL,language TEXT,model TEXT NOT NULL,state TEXT NOT NULL,message TEXT NOT NULL,updated REAL NOT NULL);";

#[derive(Debug, thiserror::Error)]
pub enum AudioSubtitleError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    Conflict { message: String, code: &'static str },
    #[error("{0}")]
    Unprocessable(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Internal(String),
}
impl AudioSubtitleError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Conflict { .. } => 409,
            Self::Unprocessable(_) => 422,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }
    pub fn code(&self) -> Option<&'static str> {
        if let Self::Conflict { code, .. } = self {
            Some(*code)
        } else {
            None
        }
    }
}
fn invalid(message: &str) -> AudioSubtitleError {
    AudioSubtitleError::Invalid(message.into())
}
fn bad_media(message: &str) -> AudioSubtitleError {
    AudioSubtitleError::Unprocessable(message.into())
}
fn db_error(e: rusqlite::Error) -> AudioSubtitleError {
    AudioSubtitleError::Internal(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackWrite {
    pub position: f64,
    pub duration: f64,
    pub finished: bool,
    pub revision: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    pub position: f64,
    pub duration: f64,
    pub finished: bool,
    pub revision: Option<String>,
}
pub fn initialize_audio(db: &Connection) -> Result<(), AudioSubtitleError> {
    db.execute_batch(AUDIO_SCHEMA).map_err(db_error)
}
pub fn validate_playback_write(value: &Value) -> Result<PlaybackWrite, AudioSubtitleError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("Check the saved listening position."))?;
    let expected: HashSet<&str> = ["position", "duration", "finished", "revision"]
        .into_iter()
        .collect();
    if object.keys().map(String::as_str).collect::<HashSet<_>>() != expected {
        return Err(invalid("Check the saved listening position."));
    }
    let position = object["position"]
        .as_f64()
        .ok_or_else(|| invalid("The listening position or playback session is invalid."))?;
    let duration = object["duration"]
        .as_f64()
        .ok_or_else(|| invalid("The listening position or playback session is invalid."))?;
    let finished = object["finished"]
        .as_bool()
        .ok_or_else(|| invalid("The listening position or playback session is invalid."))?;
    let revision = match &object["revision"] {
        Value::Null => None,
        Value::String(v) if Regex::new(r"^[0-9a-f]{24}$").unwrap().is_match(v) => Some(v.clone()),
        _ => {
            return Err(invalid(
                "The listening position or playback session is invalid.",
            ));
        }
    };
    if !position.is_finite()
        || !duration.is_finite()
        || position < 0.0
        || duration <= 0.0
        || position > duration
        || duration > MAX_AUDIO_SECONDS
        || (finished && duration - position > 2.0)
    {
        return Err(invalid(
            "The listening position or playback session is invalid.",
        ));
    }
    Ok(PlaybackWrite {
        position,
        duration,
        finished,
        revision,
    })
}
pub fn playback_state(
    db: &Connection,
    owner: i64,
    catalog: i64,
    edition: &str,
) -> Result<PlaybackState, AudioSubtitleError> {
    db.query_row("SELECT position,duration,finished,revision FROM native_audio_position WHERE owner_id=? AND catalog_id=? AND edition=?",params![owner,catalog,edition],|r|Ok(PlaybackState{position:r.get(0)?,duration:r.get(1)?,finished:r.get::<_,i64>(2)?!=0,revision:r.get(3)?})).optional().map_err(db_error).map(|v|v.unwrap_or(PlaybackState{position:0.0,duration:0.0,finished:false,revision:None}))
}
pub fn save_playback<F: FnOnce() -> String>(
    db: &Connection,
    owner: i64,
    catalog: i64,
    edition: &str,
    input: &PlaybackWrite,
    updated: i64,
    revision: F,
) -> Result<String, AudioSubtitleError> {
    if !Regex::new(r"^[0-9a-f]{64}$").unwrap().is_match(edition) {
        return Err(invalid(
            "The listening position or playback session is invalid.",
        ));
    }
    let current = playback_state(db, owner, catalog, edition)?;
    if current.revision != input.revision {
        return Err(AudioSubtitleError::Conflict {
            message: "This audiobook was updated in another player. Reload to resume there.".into(),
            code: "progress_changed",
        });
    }
    let next = revision();
    if !Regex::new(r"^[0-9a-f]{24}$").unwrap().is_match(&next) {
        return Err(AudioSubtitleError::Internal(
            "Invalid generated playback revision.".into(),
        ));
    }
    db.execute("INSERT INTO native_audio_position VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(owner_id,catalog_id,edition) DO UPDATE SET position=excluded.position,duration=excluded.duration,finished=excluded.finished,revision=excluded.revision,updated=excluded.updated",params![owner,catalog,edition,input.position,input.duration,input.finished as i64,next,updated]).map_err(db_error)?;
    Ok(next)
}
fn natural_tokens(path: &Path) -> Vec<(u8, String, u64)> {
    Regex::new(r"([0-9]+)|([^0-9]+)")
        .unwrap()
        .captures_iter(&path.to_string_lossy().to_lowercase())
        .map(|c| {
            if let Some(n) = c.get(1) {
                (0, String::new(), n.as_str().parse().unwrap_or(u64::MAX))
            } else {
                (1, c.get(2).unwrap().as_str().into(), 0)
            }
        })
        .collect()
}
pub fn natural_path_cmp(a: &Path, b: &Path) -> Ordering {
    natural_tokens(a).cmp(&natural_tokens(b))
}
pub fn part_label(path: &Path) -> String {
    let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|v| v.to_str())
        .unwrap_or("");
    let prefix = Regex::new(r"(?i)^disc\s*0*([0-9]+)$")
        .unwrap()
        .captures(parent)
        .map(|c| format!("Disc {} · ", &c[1]))
        .unwrap_or_default();
    format!("{prefix}{stem}").chars().take(140).collect()
}

/// Return one unambiguous, complete recording order containing `edition`.
pub fn select_playlist(
    files: &BTreeMap<String, (PathBuf, PathBuf)>,
    recordings: &[Vec<(PathBuf, PathBuf)>],
    edition: &str,
) -> Vec<String> {
    let Some(target) = files.get(edition) else {
        return Vec::new();
    };
    let mut options = HashSet::new();
    for group in recordings {
        if !group.contains(target) {
            continue;
        }
        if group
            .iter()
            .any(|place| !files.values().any(|v| v == place))
        {
            return Vec::new();
        }
        let order = crate::audiobook_order::path_order(group);
        if order.is_empty() {
            return Vec::new();
        }
        let editions = order
            .into_iter()
            .filter_map(|index| {
                files
                    .iter()
                    .find_map(|(key, place)| (place == &group[index]).then(|| key.clone()))
            })
            .collect::<Vec<_>>();
        if editions.len() != group.len() {
            return Vec::new();
        }
        options.insert(editions);
    }
    if options.len() == 1 {
        options.into_iter().next().unwrap()
    } else {
        Vec::new()
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioChapter {
    pub start: f64,
    pub title: String,
}
pub fn chapter_probe_command() -> Vec<String> {
    [
        "ffprobe",
        "-v",
        "error",
        "-protocol_whitelist",
        "fd",
        "-format_whitelist",
        "mov,mp3,flac",
        "-probesize",
        "1000000",
        "-analyzeduration",
        "1000000",
        "-show_entries",
        "chapter=start_time,end_time:chapter_tags=title",
        "-of",
        "json",
        "fd:",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}
pub fn parse_chapter_probe(raw: &[u8]) -> Result<Vec<AudioChapter>, AudioSubtitleError> {
    if raw.len() > 131072 {
        return Err(bad_media("Could not inspect this file’s chapters."));
    }
    let value: Value = serde_json::from_slice(raw)
        .map_err(|_| bad_media("This file has an unsupported chapter list."))?;
    let rows = value
        .get("chapters")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_media("This file has an unsupported chapter list."))?;
    if rows.len() > 500 {
        return Err(bad_media("This file has an unsupported chapter list."));
    }
    let mut out = Vec::new();
    let mut previous = -1.0;
    for (i, row) in rows.iter().enumerate() {
        let start = row
            .get("start_time")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(|| bad_media("The chapter timestamps are invalid."))?;
        let end = row
            .get("end_time")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(|| bad_media("The chapter timestamps are invalid."))?;
        if !(start >= 0.0 && start < end && end <= MAX_AUDIO_SECONDS && start > previous) {
            return Err(bad_media("The chapter timestamps are invalid."));
        }
        let title = row
            .pointer("/tags/title")
            .and_then(Value::as_str)
            .map(|v| {
                v.chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
                    .trim()
                    .chars()
                    .take(120)
                    .collect()
            })
            .filter(|v: &String| !v.is_empty())
            .unwrap_or_else(|| format!("Chapter {}", i + 1));
        out.push(AudioChapter { start, title });
        previous = start;
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConversionSource {
    pub path: PathBuf,
    pub duration: f64,
    pub track: u16,
    pub disc: u16,
    pub mono: bool,
}
impl ConversionSource {
    #[cfg(test)]
    fn fixture(path: &str, duration: f64, track: u16, disc: u16, mono: bool) -> Self {
        Self {
            path: path.into(),
            duration,
            track,
            disc,
            mono,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionMetadata {
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub maximum_bytes: u64,
}
impl ConversionMetadata {
    #[cfg(test)]
    fn fixture() -> Self {
        Self {
            title: "Book".into(),
            authors: vec![],
            language: None,
            maximum_bytes: 10_000_000,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionPlan {
    pub parts: Vec<ConversionSource>,
    pub channels: u8,
    pub bitrate: u64,
    pub maximum_bytes: u64,
    pub ffmetadata: String,
    pub command: Vec<String>,
}
fn printable(value: &str, max: usize) -> String {
    value
        .chars()
        .take(max)
        .filter(|c| !c.is_control())
        .collect()
}
pub fn plan_conversion(
    files: &[ConversionSource],
    metadata: &ConversionMetadata,
) -> Result<ConversionPlan, AudioSubtitleError> {
    if files.is_empty() || files.len() > 75 {
        return Err(bad_media(
            "Conversion supports up to 75 verified audiobook parts.",
        ));
    }
    let mut parts = files.to_vec();
    for p in &parts {
        let ext = p
            .path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(ext.as_str(), "mp3" | "flac") {
            return Err(bad_media("Choose MP3 or FLAC source parts for conversion."));
        }
        if !p.duration.is_finite() || !(0.25..=30.0 * 3600.0).contains(&p.duration) {
            return Err(bad_media("A source part has no usable duration."));
        }
        if files.len() > 1 && (p.track == 0 || p.disc == 0) {
            return Err(bad_media("Conversion needs explicit disc and track order."));
        }
    }
    parts.sort_by_key(|p| (p.disc, p.track));
    let unique: HashSet<_> = parts.iter().map(|p| (p.disc, p.track)).collect();
    if unique.len() != parts.len() {
        return Err(bad_media(
            "Conversion found duplicate track numbers. The originals were kept.",
        ));
    }
    let mut discs: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
    for p in &parts {
        discs.entry(p.disc).or_default().push(p.track);
    }
    if parts.len() > 1
        && (discs.keys().copied().collect::<Vec<_>>()
            != (1..=discs.len() as u16).collect::<Vec<_>>()
            || discs.values().any(|v| {
                let mut x = v.clone();
                x.sort();
                x != (1..=x.len() as u16).collect::<Vec<_>>()
            }))
    {
        return Err(bad_media(
            "Conversion requires complete consecutive disc and track numbers. The originals were kept.",
        ));
    }
    let total: f64 = parts.iter().map(|p| p.duration).sum();
    if total > 30.0 * 3600.0 {
        return Err(bad_media("The conversion limit is 30 hours per audiobook."));
    }
    let mono = parts.iter().all(|p| p.mono);
    let channels = if mono { 1 } else { 2 };
    let bitrate = if mono { 64_000 } else { 112_000 };
    let estimate = (total * bitrate as f64 / 8.0 * 1.35) as u64 + 4 * 1024 * 1024;
    let maximum = metadata.maximum_bytes.min(estimate);
    if maximum < (total * bitrate as f64 / 8.0) as u64 {
        return Err(bad_media(
            "The converted recording would exceed the audiobook size limit.",
        ));
    }
    let mut marks = vec![";FFMETADATA1".to_string()];
    let mut elapsed = 0.0;
    for (i, p) in parts.iter().enumerate() {
        let end = elapsed + p.duration;
        marks.extend([
            "[CHAPTER]".into(),
            "TIMEBASE=1/1000".into(),
            format!("START={}", (elapsed * 1000.0).round()),
            format!("END={}", (end * 1000.0).round()),
            format!("title=Part {:02}", i + 1),
        ]);
        elapsed = end;
    }
    let shape = if mono { "mono" } else { "stereo" };
    let mut filters = (0..parts.len())
        .map(|i| {
            format!(
                "[{i}:a:0]aresample=44100,aformat=sample_rates=44100:channel_layouts={shape}[a{i}]"
            )
        })
        .collect::<Vec<_>>();
    filters.push(
        (0..parts.len())
            .map(|i| format!("[a{i}]"))
            .collect::<String>()
            + &format!("concat=n={}:v=0:a=1[out]", parts.len()),
    );
    let mut command = vec![
        "ffmpeg".into(),
        "-nostdin".into(),
        "-v".into(),
        "error".into(),
        "-xerror".into(),
        "-n".into(),
        "-filter_complex_threads".into(),
        "1".into(),
    ];
    for p in &parts {
        command.extend([
            "-protocol_whitelist".into(),
            "file".into(),
            "-threads".into(),
            "1".into(),
            "-f".into(),
            p.path.extension().unwrap().to_string_lossy().to_string(),
            "-i".into(),
            p.path.to_string_lossy().to_string(),
        ]);
    }
    command.extend([
        "-f".into(),
        "ffmetadata".into(),
        "-i".into(),
        "chapters.txt".into(),
        "-filter_complex".into(),
        filters.join(";"),
        "-map".into(),
        "[out]".into(),
        "-c:a".into(),
        "aac".into(),
        "-ac".into(),
        channels.to_string(),
        "-b:a".into(),
        bitrate.to_string(),
        "-fs".into(),
        maximum.to_string(),
        "-metadata".into(),
        format!("title={}", printable(&metadata.title, 500)),
        "output.m4b".into(),
    ]);
    Ok(ConversionPlan {
        parts,
        channels,
        bitrate,
        maximum_bytes: maximum,
        ffmetadata: marks.join("\n") + "\n",
        command,
    })
}

pub trait MediaProbe {
    fn run(
        &self,
        command: &[String],
        limit: usize,
        timeout_seconds: u64,
    ) -> Result<Vec<u8>, AudioSubtitleError>;
}
const MEDIA_INPUT: [&str; 10] = [
    "-max_alloc",
    "33554432",
    "-protocol_whitelist",
    "fd",
    "-format_whitelist",
    "mov,matroska,webm,avi",
    "-probesize",
    "2000000",
    "-analyzeduration",
    "2000000",
];
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedTrack {
    pub index: u16,
    pub codec: String,
    pub language: Option<String>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub exportable: bool,
}
pub fn embedded_probe_command() -> Vec<String> {
    let mut v = vec!["ffprobe".into(), "-v".into(), "error".into()];
    v.extend(MEDIA_INPUT.map(str::to_string));
    v.extend([
        "-select_streams".into(),
        "s".into(),
        "-show_entries".into(),
        "stream=index,codec_name:stream_tags=language:stream_disposition=forced,hearing_impaired"
            .into(),
        "-of".into(),
        "json".into(),
        "fd:".into(),
    ]);
    v
}
pub fn embedded_tracks(probe: &dyn MediaProbe) -> Result<Vec<EmbeddedTrack>, AudioSubtitleError> {
    parse_embedded_tracks(&probe.run(&embedded_probe_command(), 192000, 12)?)
}
pub fn parse_embedded_tracks(raw: &[u8]) -> Result<Vec<EmbeddedTrack>, AudioSubtitleError> {
    let value: Value = serde_json::from_slice(raw)
        .map_err(|_| bad_media("The embedded subtitle list is invalid or too large."))?;
    let rows = value
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_media("The embedded subtitle list is invalid or too large."))?;
    if rows.len() > 100 {
        return Err(bad_media(
            "The embedded subtitle list is invalid or too large.",
        ));
    }
    Ok(rows
        .iter()
        .filter_map(|r| {
            let i = r.get("index")?.as_u64()?;
            let codec = r.get("codec_name")?.as_str()?;
            if i >= 1024 {
                return None;
            }
            Some(EmbeddedTrack {
                index: i as u16,
                codec: codec.into(),
                language: r
                    .pointer("/tags/language")
                    .and_then(Value::as_str)
                    .and_then(crate::subtitles::subtitle_language),
                forced: r.pointer("/disposition/forced").and_then(Value::as_i64) == Some(1),
                hearing_impaired: r
                    .pointer("/disposition/hearing_impaired")
                    .and_then(Value::as_i64)
                    == Some(1),
                exportable: ["ass", "ssa", "subrip", "mov_text", "webvtt", "text"].contains(&codec),
            })
        })
        .collect())
}
pub fn embedded_extract_command(track: u16) -> Vec<String> {
    let mut v = vec![
        "ffmpeg".into(),
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-threads".into(),
        "1".into(),
    ];
    v.extend(MEDIA_INPUT.map(str::to_string));
    v.extend([
        "-i".into(),
        "fd:".into(),
        "-map".into(),
        format!("0:{track}"),
        "-vn".into(),
        "-an".into(),
        "-dn".into(),
        "-map_metadata".into(),
        "-1".into(),
        "-c:s".into(),
        "srt".into(),
        "-fs".into(),
        (MAX_SUBTITLE_FILE + 1).to_string(),
        "-f".into(),
        "srt".into(),
        "pipe:1".into(),
    ]);
    v
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub index: u16,
    pub language: String,
    pub commentary: bool,
}
pub fn parse_audio_tracks(raw: &[u8]) -> Result<Vec<AudioTrack>, AudioSubtitleError> {
    let value: Value = serde_json::from_slice(raw)
        .map_err(|_| bad_media("The video audio tracks could not be verified."))?;
    let rows = value
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_media("The video audio tracks could not be verified."))?;
    if rows.len() > 60 {
        return Err(bad_media("The video audio tracks could not be verified."));
    }
    Ok(rows
        .iter()
        .filter_map(|r| {
            let i = r.get("index")?.as_u64()?;
            if i >= 1024 {
                return None;
            }
            Some(AudioTrack {
                index: i as u16,
                language: r
                    .pointer("/tags/language")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(8)
                    .collect(),
                commentary: r.pointer("/disposition/comment").and_then(Value::as_i64) == Some(1),
            })
        })
        .collect())
}
pub fn speech_clip_command(index: u16, start: u32, seconds: u32) -> Vec<String> {
    let mut v = vec![
        "ffmpeg".into(),
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-threads".into(),
        "1".into(),
    ];
    v.extend(MEDIA_INPUT.map(str::to_string));
    v.extend([
        "-ss".into(),
        start.to_string(),
        "-i".into(),
        "fd:".into(),
        "-map".into(),
        format!("0:{index}"),
        "-vn".into(),
        "-sn".into(),
        "-dn".into(),
        "-t".into(),
        seconds.to_string(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        "16000".into(),
        "-af".into(),
        "aresample=async=1:first_pts=0".into(),
        "-map_metadata".into(),
        "-1".into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-fs".into(),
        (120 * 16000 * 2 + 1).to_string(),
        "-f".into(),
        "s16le".into(),
        "pipe:1".into(),
    ]);
    v
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechJobState {
    Queued,
    Running,
    Complete,
    Failed,
    Cancelled,
}
impl SpeechJobState {
    fn text(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
    fn parse(v: &str) -> Option<Self> {
        Some(match v {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "complete" => Self::Complete,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechJob {
    pub id: String,
    pub actor_id: i64,
    pub catalog_id: i64,
    pub media: String,
    pub stream_index: u16,
    pub start_seconds: u32,
    pub seconds: u32,
    pub language: Option<String>,
    pub model: String,
    pub state: SpeechJobState,
    pub message: String,
    pub updated: f64,
}
pub fn initialize_speech(db: &Connection) -> Result<(), AudioSubtitleError> {
    db.execute_batch(SPEECH_SCHEMA).map_err(db_error)
}
fn valid_model(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 120
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b))
}
pub fn upsert_speech_job(db: &Connection, j: &SpeechJob) -> Result<(), AudioSubtitleError> {
    if j.id.is_empty()
        || j.id.len() > 128
        || j.media.is_empty()
        || j.media.len() > 1000
        || j.stream_index >= 1024
        || j.seconds == 0
        || j.seconds > 120
        || !valid_model(&j.model)
        || j.language.as_ref().is_some_and(|v| v.len() > 8)
    {
        return Err(invalid("Check the speech subtitle job."));
    }
    db.execute(
        "INSERT OR REPLACE INTO speech_subtitle_job VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            j.id,
            j.actor_id,
            j.catalog_id,
            j.media,
            j.stream_index,
            j.start_seconds,
            j.seconds,
            j.language,
            j.model,
            j.state.text(),
            j.message.chars().take(500).collect::<String>(),
            j.updated
        ],
    )
    .map_err(db_error)?;
    Ok(())
}
pub fn update_speech_job(
    db: &Connection,
    id: &str,
    state: SpeechJobState,
    message: &str,
    updated: f64,
) -> Result<bool, AudioSubtitleError> {
    Ok(db
        .execute(
            "UPDATE speech_subtitle_job SET state=?,message=?,updated=? WHERE id=?",
            params![
                state.text(),
                message.chars().take(500).collect::<String>(),
                updated,
                id
            ],
        )
        .map_err(db_error)?
        == 1)
}
pub fn load_speech_job(db: &Connection, id: &str) -> Result<Option<SpeechJob>, AudioSubtitleError> {
    let raw=db.query_row("SELECT id,actor_id,catalog_id,media,stream_index,start_seconds,seconds,language,model,state,message,updated FROM speech_subtitle_job WHERE id=?",[id],|r|Ok((r.get::<_,String>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get::<_,u16>(4)?,r.get::<_,u32>(5)?,r.get::<_,u32>(6)?,r.get(7)?,r.get(8)?,r.get::<_,String>(9)?,r.get(10)?,r.get(11)?))).optional().map_err(db_error)?;
    raw.map(|r| {
        Ok(SpeechJob {
            id: r.0,
            actor_id: r.1,
            catalog_id: r.2,
            media: r.3,
            stream_index: r.4,
            start_seconds: r.5,
            seconds: r.6,
            language: r.7,
            model: r.8,
            state: SpeechJobState::parse(&r.9)
                .ok_or_else(|| AudioSubtitleError::Internal("Invalid speech job state.".into()))?,
            message: r.10,
            updated: r.11,
        })
    })
    .transpose()
}
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub form: Vec<(String, String)>,
    pub audio: Vec<u8>,
}
fn endpoint(base: &str, path: &str) -> Result<String, AudioSubtitleError> {
    let mut u = Url::parse(base).map_err(|_| invalid("Enter a valid service URL."))?;
    if !matches!(u.scheme(), "http" | "https")
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err(invalid("Enter a valid service URL."));
    }
    let p = format!("{}{}", u.path().trim_end_matches('/'), path);
    u.set_path(&p);
    u.set_query(None);
    u.set_fragment(None);
    Ok(u.to_string())
}
pub fn speech_transcription_request(
    base: &str,
    key: Option<&str>,
    model: &str,
    language: Option<&str>,
    audio: Vec<u8>,
) -> Result<SpeechRequest, AudioSubtitleError> {
    if !valid_model(model) {
        return Err(invalid("Enter a supported speech model ID."));
    }
    let mut headers = BTreeMap::new();
    if let Some(k) = key.filter(|v| !v.is_empty()) {
        headers.insert("Authorization".into(), format!("Bearer {k}"));
    }
    let mut form = vec![
        ("model".into(), model.into()),
        ("response_format".into(), "srt".into()),
    ];
    if let Some(l) = language.filter(|v| !v.is_empty()) {
        form.push(("language".into(), l.into()));
    }
    Ok(SpeechRequest {
        method: "POST".into(),
        url: endpoint(base, "/audio/transcriptions")?,
        headers,
        form,
        audio,
    })
}

#[derive(Debug, Clone)]
struct SrtCue {
    number: String,
    start: i64,
    end: i64,
    text: Vec<String>,
}
fn stamp_ms(raw: &str) -> Option<i64> {
    let c = Regex::new(r"^(\d{2}):(\d{2}):(\d{2}),(\d{3})$")
        .unwrap()
        .captures(raw)?;
    let h = c[1].parse::<i64>().ok()?;
    let m = c[2].parse::<i64>().ok()?;
    let s = c[3].parse::<i64>().ok()?;
    let ms = c[4].parse::<i64>().ok()?;
    if m >= 60 || s >= 60 {
        return None;
    }
    Some(((h * 60 + m) * 60 + s) * 1000 + ms)
}
fn format_stamp(ms: i64) -> String {
    let (total, millis) = (ms / 1000, ms % 1000);
    let (minutes, seconds) = (total / 60, total % 60);
    format!(
        "{:02}:{:02}:{:02},{:03}",
        minutes / 60,
        minutes % 60,
        seconds,
        millis
    )
}
fn parse_srt(content: &[u8]) -> Result<Vec<SrtCue>, AudioSubtitleError> {
    if content.is_empty() || content.len() > MAX_SUBTITLE_FILE {
        return Err(bad_media("The subtitle file is invalid or too large."));
    }
    let text = std::str::from_utf8(content)
        .map_err(|_| bad_media("The subtitle file is not UTF-8."))?
        .replace("\r\n", "\n");
    let mut out = Vec::new();
    for block in text.trim().split("\n\n") {
        let mut lines = block.lines();
        let number = lines.next().unwrap_or("").trim().to_string();
        let timing = lines.next().unwrap_or("");
        let (a, b) = timing
            .split_once(" --> ")
            .ok_or_else(|| bad_media("The subtitle timing is invalid."))?;
        let start = stamp_ms(a).ok_or_else(|| bad_media("The subtitle timing is invalid."))?;
        let end = stamp_ms(b).ok_or_else(|| bad_media("The subtitle timing is invalid."))?;
        let body = lines.map(str::to_string).collect::<Vec<_>>();
        if number.parse::<u32>().is_err() || start >= end || body.is_empty() {
            return Err(bad_media("The subtitle timing is invalid."));
        }
        out.push(SrtCue {
            number,
            start,
            end,
            text: body,
        });
        if out.len() > 100_000 {
            return Err(bad_media("The subtitle file has too many cues."));
        }
    }
    if out.is_empty() {
        return Err(bad_media("The subtitle file is empty."));
    }
    Ok(out)
}
fn render_srt(cues: &[SrtCue]) -> Vec<u8> {
    let mut s = String::new();
    for c in cues {
        s.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            c.number,
            format_stamp(c.start),
            format_stamp(c.end),
            c.text.join("\n")
        ));
    }
    s.into_bytes()
}
pub fn offset_subtitles(
    content: &[u8],
    start: u32,
    seconds: u32,
) -> Result<Vec<u8>, AudioSubtitleError> {
    let mut cues = parse_srt(content)
        .map_err(|_| bad_media("The speech server did not return a valid timed SRT."))?;
    for c in &mut cues {
        if c.end > seconds as i64 * 1000 + 100 {
            return Err(bad_media(
                "The speech server placed a cue outside the requested clip.",
            ));
        }
        c.start += start as i64 * 1000;
        c.end += start as i64 * 1000;
    }
    Ok(render_srt(&cues))
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimingAdjustment {
    Anchors {
        subtitle_start: i64,
        video_start: i64,
        subtitle_end: i64,
        video_end: i64,
        layout: String,
    },
    Rates {
        offset: i64,
        from: String,
        to: String,
        layout: String,
    },
}
pub fn validate_timing(value: &Value) -> Result<TimingAdjustment, AudioSubtitleError> {
    let o = value
        .as_object()
        .ok_or_else(|| invalid("Check the subtitle adjustment fields."))?;
    let layout = o
        .get("captionLayout")
        .and_then(Value::as_str)
        .unwrap_or("source");
    if !["source", "spacing", "wrap32", "wrap42"].contains(&layout) {
        return Err(invalid("Choose a supported caption layout."));
    }
    let keys = o
        .keys()
        .filter(|k| k.as_str() != "captionLayout")
        .map(String::as_str)
        .collect::<HashSet<_>>();
    if keys == HashSet::from(["anchors"]) {
        let p = o["anchors"]
            .as_array()
            .filter(|v| v.len() == 2)
            .ok_or_else(|| invalid("Enter two subtitle times and their matching video times."))?;
        let pair = |v: &Value| -> Option<(i64, i64)> {
            let x = v.as_array()?;
            if x.len() != 2 {
                return None;
            }
            Some((x[0].as_i64()?, x[1].as_i64()?))
        };
        let (a, b) = pair(&p[0])
            .ok_or_else(|| invalid("Enter two subtitle times and their matching video times."))?;
        let (c, d) = pair(&p[1])
            .ok_or_else(|| invalid("Enter two subtitle times and their matching video times."))?;
        if [a, b, c, d].iter().any(|v| !(0..172800000).contains(v)) || c - a < 1000 || d - b < 1000
        {
            return Err(invalid(
                "Choose two cues at least one second apart, in playback order.",
            ));
        }
        let ratio = (d - b) as f64 / (c - a) as f64;
        if !(0.5..=2.0).contains(&ratio) {
            return Err(invalid("The correction is too large."));
        }
        return Ok(TimingAdjustment::Anchors {
            subtitle_start: a,
            video_start: b,
            subtitle_end: c,
            video_end: d,
            layout: layout.into(),
        });
    }
    if keys != HashSet::from(["offsetMs", "fromFps", "toFps"]) {
        return Err(invalid("Check the subtitle timing fields."));
    }
    let offset = o["offsetMs"]
        .as_i64()
        .filter(|v| (-600000..=600000).contains(v))
        .ok_or_else(|| invalid("Choose a subtitle delay between −600 and 600 seconds."))?;
    let from = o["fromFps"].as_str().unwrap_or("");
    let to = o["toFps"].as_str().unwrap_or("");
    let fps = ["23.976", "24", "25", "29.97", "30"];
    if !((from == "same" && to == "same") || (fps.contains(&from) && fps.contains(&to))) {
        return Err(invalid(
            "Choose both the subtitle and video frame rates, or keep both unchanged.",
        ));
    }
    Ok(TimingAdjustment::Rates {
        offset,
        from: from.into(),
        to: to.into(),
        layout: layout.into(),
    })
}
fn fps(v: &str) -> f64 {
    match v {
        "23.976" => 24000.0 / 1001.0,
        "29.97" => 30000.0 / 1001.0,
        _ => v.parse().unwrap_or(1.0),
    }
}
fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        if !current.is_empty() && current.len() + 1 + word.len() > width {
            out.push(current);
            current = String::new();
        }
        if !current.is_empty() {
            current.push(' ')
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        out.push(current)
    }
    out
}
pub fn adjust_subtitle_timing(
    content: &[u8],
    value: &Value,
) -> Result<Vec<u8>, AudioSubtitleError> {
    let option = validate_timing(value)?;
    let (mut ratio, offset, layout) = match option {
        TimingAdjustment::Anchors {
            subtitle_start,
            video_start,
            subtitle_end,
            video_end,
            layout,
        } => {
            let r = (video_end - video_start) as f64 / (subtitle_end - subtitle_start) as f64;
            (r, video_start as f64 - r * subtitle_start as f64, layout)
        }
        TimingAdjustment::Rates {
            offset,
            from,
            to,
            layout,
        } => (
            if from == "same" {
                1.0
            } else {
                fps(&from) / fps(&to)
            },
            offset as f64,
            layout,
        ),
    };
    if !ratio.is_finite() {
        ratio = 1.0
    }
    let mut cues = parse_srt(content)?;
    for c in &mut cues {
        c.start = (c.start as f64 * ratio + offset).round() as i64;
        c.end = (c.end as f64 * ratio + offset).round() as i64;
        if c.start < 0 || c.end >= 172800000 {
            return Err(invalid(
                "This timing change moves a cue outside the supported range. Choose a smaller delay.",
            ));
        }
        if layout != "source" {
            let mut lines = Vec::new();
            for l in &c.text {
                let clean = l.split_whitespace().collect::<Vec<_>>().join(" ");
                if clean.is_empty() {
                    continue;
                }
                if let Some(w) = layout.strip_prefix("wrap").and_then(|v| v.parse().ok()) {
                    lines.extend(wrap_line(&clean, w));
                } else {
                    lines.push(clean)
                }
            }
            c.text = lines;
        }
    }
    Ok(render_srt(&cues))
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueSample {
    pub number: usize,
    pub timing: String,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewSamples {
    pub before: Vec<CueSample>,
    pub after: Vec<CueSample>,
}
pub fn review_samples(before: &[u8], after: &[u8]) -> Result<ReviewSamples, AudioSubtitleError> {
    let a = parse_srt(before)?;
    let b = parse_srt(after)?;
    let mut first = Vec::new();
    let mut changed = Vec::new();
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        let pair = (
            CueSample {
                number: i + 1,
                timing: format!("{} --> {}", format_stamp(x.start), format_stamp(x.end)),
                text: x.text.join("\n").chars().take(300).collect(),
            },
            CueSample {
                number: i + 1,
                timing: format!("{} --> {}", format_stamp(y.start), format_stamp(y.end)),
                text: y.text.join("\n").chars().take(300).collect(),
            },
        );
        if first.len() < 3 {
            first.push(pair.clone())
        }
        if x.text != y.text {
            changed.push(pair);
            if changed.len() == 3 {
                break;
            }
        }
    }
    let selected = if changed.is_empty() { first } else { changed };
    Ok(ReviewSamples {
        before: selected.iter().map(|v| v.0.clone()).collect(),
        after: selected.into_iter().map(|v| v.1).collect(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationBatch {
    pub source: String,
    pub target: String,
    pub cues: Vec<String>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct TranslationRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub payload: Value,
}
pub trait TranslationTransport {
    fn send(&self, request: &TranslationRequest) -> Result<Value, AudioSubtitleError>;
}
fn language_code(v: &str) -> bool {
    Regex::new(r"^[a-z]{2,3}(?:-[a-z0-9]{2,8})?$")
        .unwrap()
        .is_match(v)
}
pub fn shape_openai_translation_request(
    base: &str,
    key: Option<&str>,
    model: Option<&str>,
    body: &TranslationBatch,
) -> Result<TranslationRequest, AudioSubtitleError> {
    validate_batch(body)?;
    let base = base.trim().trim_end_matches('/');
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        endpoint(base, "/chat/completions")?
    };
    let model = model
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("gpt-4o-mini");
    if model.len() > 120
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        return Err(invalid("Choose a supported translation model."));
    }
    let system = format!(
        "You translate subtitle cues from {} to {}. Keep each cue on one line and return only JSON: {{\"translations\": [\"...\"]}} with exactly one string per cue, in order. Do not add commentary.",
        body.source, body.target
    );
    let user = serde_json::to_string(&body.cues).unwrap_or_else(|_| "[]".into());
    let payload = json!({
        "model": model,
        "temperature": 0,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user}
        ],
        "response_format": {"type": "json_object"}
    });
    let mut headers = BTreeMap::from([("Accept".into(), "application/json".into())]);
    if let Some(key) = key.filter(|value| !value.trim().is_empty()) {
        headers.insert("Authorization".into(), format!("Bearer {}", key.trim()));
    }
    Ok(TranslationRequest {
        method: "POST".into(),
        url,
        headers,
        payload,
    })
}

fn gemini_instruction(body: &TranslationBatch) -> String {
    format!(
        "You translate subtitle cues from {} to {}. Return only JSON: {{\"translations\": [\"...\"]}} with exactly one string per cue, in order. Do not add commentary.",
        body.source, body.target
    )
}

/// Shape a Google Gemini (`generativelanguage.googleapis.com`) generateContent
/// request for subtitle cue translation.
pub fn shape_gemini_translation_request(
    base: &str,
    key: Option<&str>,
    model: Option<&str>,
    body: &TranslationBatch,
) -> Result<TranslationRequest, AudioSubtitleError> {
    validate_batch(body)?;
    let model = model
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("gemini-2.5-flash");
    if model.len() > 120
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(invalid("Choose a supported Gemini translation model."));
    }
    let base = base.trim().trim_end_matches('/');
    let url = if base.ends_with(":generateContent") {
        base.to_string()
    } else {
        format!("{base}/models/{model}:generateContent")
    };
    let user = serde_json::to_string(&body.cues).unwrap_or_else(|_| "[]".into());
    let payload = json!({
        "systemInstruction": {"parts": [{"text": gemini_instruction(body)}]},
        "contents": [{"role": "user", "parts": [{"text": user}]}],
        "generationConfig": {"temperature": 0, "responseMimeType": "application/json"}
    });
    let mut headers = BTreeMap::from([("Accept".into(), "application/json".into())]);
    if let Some(key) = key.filter(|value| !value.trim().is_empty()) {
        headers.insert("x-goog-api-key".into(), key.trim().to_string());
    }
    Ok(TranslationRequest {
        method: "POST".into(),
        url,
        headers,
        payload,
    })
}

/// Shape a Google Cloud Translation v2 request with an API key header.
pub fn shape_google_translation_request(
    base: &str,
    key: Option<&str>,
    body: &TranslationBatch,
) -> Result<TranslationRequest, AudioSubtitleError> {
    validate_batch(body)?;
    let base = base.trim().trim_end_matches('/');
    let url = if base.ends_with("/language/translate/v2") {
        base.to_string()
    } else {
        endpoint(base, "/language/translate/v2")?
    };
    let payload = json!({
        "q": body.cues,
        "source": body.source,
        "target": body.target,
        "format": "text"
    });
    let mut headers = BTreeMap::from([("Accept".into(), "application/json".into())]);
    if let Some(key) = key.filter(|value| !value.trim().is_empty()) {
        headers.insert("x-goog-api-key".into(), key.trim().to_string());
    }
    Ok(TranslationRequest {
        method: "POST".into(),
        url,
        headers,
        payload,
    })
}

fn validate_batch(body: &TranslationBatch) -> Result<(), AudioSubtitleError> {
    if !language_code(&body.source)
        || !language_code(&body.target)
        || body.source == body.target
        || body.cues.is_empty()
        || body.cues.len() > 48
        || body
            .cues
            .iter()
            .any(|v| v.trim().is_empty() || v.len() > 3000 || v.contains('\0'))
        || body.cues.iter().map(String::len).sum::<usize>() > 4500
    {
        return Err(invalid(
            "Choose different languages and a supported caption batch.",
        ));
    }
    Ok(())
}

pub fn shape_translation_request(
    base: &str,
    key: Option<&str>,
    body: &TranslationBatch,
) -> Result<TranslationRequest, AudioSubtitleError> {
    validate_batch(body)?;
    let mut payload =
        json!({"source":body.source,"target":body.target,"q":body.cues,"format":"text"});
    if let Some(k) = key.filter(|v| !v.is_empty()) {
        payload["api_key"] = json!(k)
    }
    Ok(TranslationRequest {
        method: "POST".into(),
        url: endpoint(base, "/translate")?,
        headers: BTreeMap::from([("Accept".into(), "application/json".into())]),
        payload,
    })
}
pub fn translate_with(
    transport: &dyn TranslationTransport,
    request: TranslationRequest,
    expected: usize,
) -> Result<Vec<String>, AudioSubtitleError> {
    let value = transport.send(&request)?;
    let rows = if let Some(rows) = value.get("translatedText").and_then(Value::as_array) {
        rows.clone()
    } else if let Some(rows) = value
        .pointer("/data/translations")
        .and_then(Value::as_array)
    {
        rows.iter()
            .map(|row| {
                row.get("translatedText")
                    .cloned()
                    .unwrap_or(Value::Null)
            })
            .collect()
    } else if let Some(content) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| {
            choices
                .first()
                .and_then(|choice| choice.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            value
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
        })
    {
        let content = content.trim();
        let content = if content.starts_with("```") {
            content
                .trim_start_matches("```json")
                .trim_start_matches("```")
                .trim_end_matches("```")
                .trim()
        } else {
            content
        };
        let parsed: Value = serde_json::from_str(content)
            .map_err(|_| bad_media("The translator did not return one caption per cue."))?;
        parsed
            .get("translations")
            .or_else(|| parsed.get("cues"))
            .or_else(|| parsed.get("translatedText"))
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| bad_media("The translator did not return one caption per cue."))?
    } else {
        return Err(bad_media("The translator did not return one caption per cue."));
    };
    if rows.len() != expected {
        return Err(bad_media("The translator did not return one caption per cue."));
    }
    let tags = Regex::new(r"<[^<>]*>").unwrap();
    let mut out = Vec::new();
    for v in rows {
        let s = v
            .as_str()
            .filter(|v| !v.trim().is_empty() && v.len() <= 10000)
            .ok_or_else(|| bad_media("The translator did not return one caption per cue."))?;
        let clean = tags
            .replace_all(s, "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if clean.is_empty() || clean.chars().any(|c| c.is_control()) {
            return Err(bad_media("The translator returned an unusable caption."));
        }
        out.push(clean);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn audio_player_validates_progress_and_uses_optimistic_sqlite_revisions() {
        let db = Connection::open_in_memory().unwrap();
        initialize_audio(&db).unwrap();
        let input = validate_playback_write(
            &json!({"position":10.0,"duration":20.0,"finished":false,"revision":null}),
        )
        .unwrap();
        let revision = save_playback(&db, 7, 42, &"a".repeat(64), &input, 11, || {
            "0123456789abcdef01234567".into()
        })
        .unwrap();
        assert_eq!(revision, "0123456789abcdef01234567");
        let state = playback_state(&db, 7, 42, &"a".repeat(64)).unwrap();
        assert_eq!(state.position, 10.0);
        assert_eq!(state.revision.as_deref(), Some(revision.as_str()));
        let conflict =
            save_playback(&db, 7, 42, &"a".repeat(64), &input, 12, || "x".into()).unwrap_err();
        assert_eq!(conflict.status(), 409);
        assert_eq!(conflict.code(), Some("progress_changed"));
        assert_eq!(
            validate_playback_write(
                &json!({"position":1,"duration":20,"finished":true,"revision":null})
            )
            .unwrap_err()
            .status(),
            400
        );
    }

    #[test]
    fn audio_metadata_sort_labels_playlist_and_chapters_match_web_rules() {
        let mut paths = vec![
            PathBuf::from("Disc 2/Track 10.mp3"),
            PathBuf::from("Disc 2/Track 2.mp3"),
        ];
        paths.sort_by(|a, b| natural_path_cmp(a, b));
        assert_eq!(paths[0], PathBuf::from("Disc 2/Track 2.mp3"));
        assert_eq!(
            part_label(&PathBuf::from("Disc 03/Opening.mp3")),
            "Disc 3 · Opening"
        );
        let chapters = parse_chapter_probe(br#"{"chapters":[{"start_time":"0.0","end_time":"5.0","tags":{"title":" Intro\n"}},{"start_time":"5.0","end_time":"8.0"}]}"#).unwrap();
        assert_eq!(chapters[0].title, "Intro");
        assert_eq!(chapters[1].title, "Chapter 2");
        assert_eq!(chapter_probe_command().last().unwrap(), "fd:");
        let files = BTreeMap::from([
            (
                "one".to_string(),
                (PathBuf::from("root"), PathBuf::from("Disc 1/Track 1.mp3")),
            ),
            (
                "two".to_string(),
                (PathBuf::from("root"), PathBuf::from("Disc 1/Track 2.mp3")),
            ),
        ]);
        let recording = vec![files["two"].clone(), files["one"].clone()];
        assert_eq!(
            select_playlist(&files, &[recording], "one"),
            vec!["one", "two"]
        );
    }

    #[test]
    fn conversion_orders_tracks_and_builds_bounded_ffmpeg_plan() {
        let files = vec![
            ConversionSource::fixture("b.mp3", 20.0, 2, 1, true),
            ConversionSource::fixture("a.flac", 10.0, 1, 1, true),
        ];
        let plan = plan_conversion(
            &files,
            &ConversionMetadata {
                title: "Book".into(),
                authors: vec!["Author".into()],
                language: Some("eng".into()),
                maximum_bytes: 20_000_000,
            },
        )
        .unwrap();
        assert_eq!(plan.parts[0].path, PathBuf::from("a.flac"));
        assert_eq!(plan.channels, 1);
        assert_eq!(plan.bitrate, 64_000);
        assert!(plan.command.windows(2).any(|v| v == ["-filter_complex", "[0:a:0]aresample=44100,aformat=sample_rates=44100:channel_layouts=mono[a0];[1:a:0]aresample=44100,aformat=sample_rates=44100:channel_layouts=mono[a1];[a0][a1]concat=n=2:v=0:a=1[out]"]));
        assert!(plan.ffmetadata.contains("title=Part 02"));
        let duplicate = vec![
            ConversionSource::fixture("a.mp3", 1.0, 1, 1, false),
            ConversionSource::fixture("b.mp3", 1.0, 1, 1, false),
        ];
        assert_eq!(
            plan_conversion(&duplicate, &ConversionMetadata::fixture())
                .unwrap_err()
                .status(),
            422
        );
    }

    struct FixtureMedia(Vec<u8>);
    impl MediaProbe for FixtureMedia {
        fn run(
            &self,
            command: &[String],
            limit: usize,
            _timeout_seconds: u64,
        ) -> Result<Vec<u8>, AudioSubtitleError> {
            assert!(command.iter().any(|v| v == "ffprobe"));
            assert!(self.0.len() <= limit);
            Ok(self.0.clone())
        }
    }

    #[test]
    fn embedded_and_speech_probes_are_fixture_driven() {
        let probe = FixtureMedia(br#"{"streams":[{"index":2,"codec_name":"subrip","tags":{"language":"eng"},"disposition":{"forced":1,"hearing_impaired":0}}]}"#.to_vec());
        let rows = embedded_tracks(&probe).unwrap();
        assert_eq!(rows[0].language.as_deref(), Some("en"));
        assert!(rows[0].forced && rows[0].exportable);
        let audio = parse_audio_tracks(
            br#"{"streams":[{"index":1,"tags":{"language":"eng"},"disposition":{"comment":1}}]}"#,
        )
        .unwrap();
        assert_eq!(audio[0].language, "eng");
        assert!(audio[0].commentary);
        assert!(
            embedded_extract_command(2)
                .windows(2)
                .any(|v| v == ["-map", "0:2"])
        );
        assert!(
            speech_clip_command(1, 5, 10)
                .windows(2)
                .any(|v| v == ["-ar", "16000"])
        );
    }

    #[test]
    fn speech_jobs_persist_and_request_transport_is_shaped_without_network() {
        let db = Connection::open_in_memory().unwrap();
        initialize_speech(&db).unwrap();
        let job = SpeechJob {
            id: "job".into(),
            actor_id: 7,
            catalog_id: 42,
            media: "m.mkv".into(),
            stream_index: 1,
            start_seconds: 5,
            seconds: 10,
            language: Some("en".into()),
            model: "whisper-1".into(),
            state: SpeechJobState::Queued,
            message: "Waiting".into(),
            updated: 1.0,
        };
        upsert_speech_job(&db, &job).unwrap();
        update_speech_job(&db, "job", SpeechJobState::Running, "Working", 2.0).unwrap();
        assert_eq!(
            load_speech_job(&db, "job").unwrap().unwrap().state,
            SpeechJobState::Running
        );
        let req = speech_transcription_request(
            "https://speech.test/api",
            Some("secret"),
            "whisper-1",
            Some("en"),
            vec![1, 2],
        )
        .unwrap();
        assert_eq!(req.url, "https://speech.test/api/audio/transcriptions");
        assert_eq!(req.headers.get("Authorization").unwrap(), "Bearer secret");
        assert_eq!(req.form[0], ("model".into(), "whisper-1".into()));
    }

    #[test]
    fn speech_srt_offsets_and_rejects_cues_outside_clip() {
        let shifted = offset_subtitles(b"1\n00:00:00,500 --> 00:00:01,000\nHello\n", 5, 2).unwrap();
        assert!(
            String::from_utf8(shifted)
                .unwrap()
                .contains("00:00:05,500 --> 00:00:06,000")
        );
        assert_eq!(
            offset_subtitles(b"1\n00:00:00,000 --> 00:00:03,000\nLate\n", 0, 2)
                .unwrap_err()
                .status(),
            422
        );
    }

    #[test]
    fn timing_validation_adjustment_layout_and_samples_are_bounded() {
        let source = b"1\n00:00:01,000 --> 00:00:02,000\nA   caption with several words\n\n2\n00:00:03,000 --> 00:00:04,000\nSecond\n";
        let adjusted = adjust_subtitle_timing(
            source,
            &json!({"offsetMs":500,"fromFps":"same","toFps":"same","captionLayout":"spacing"}),
        )
        .unwrap();
        let text = String::from_utf8(adjusted.clone()).unwrap();
        assert!(text.contains("00:00:01,500"));
        assert!(text.contains("A caption with several words"));
        let samples = review_samples(source, &adjusted).unwrap();
        assert_eq!(samples.before.len(), 1);
        assert_eq!(
            validate_timing(&json!({"anchors":[[0,0],[100,100]]}))
                .unwrap_err()
                .status(),
            400
        );
    }

    #[derive(Default)]
    struct FixtureTransport {
        response: serde_json::Value,
    }
    impl TranslationTransport for FixtureTransport {
        fn send(
            &self,
            request: &TranslationRequest,
        ) -> Result<serde_json::Value, AudioSubtitleError> {
            assert_eq!(request.method, "POST");
            assert_eq!(request.url, "https://translate.test/translate");
            Ok(self.response.clone())
        }
    }

    #[test]
    fn translation_shapes_requests_and_cleans_fixture_response() {
        let body = TranslationBatch {
            source: "en".into(),
            target: "fr".into(),
            cues: vec!["Hello".into(), "World".into()],
        };
        let request =
            shape_translation_request("https://translate.test/", Some("key"), &body).unwrap();
        assert_eq!(request.payload["format"], "text");
        assert_eq!(request.payload["api_key"], "key");
        let transport = FixtureTransport {
            response: json!({"translatedText":[" <b>Bonjour</b>  ","Monde"]}),
        };
        assert_eq!(
            translate_with(&transport, request, 2).unwrap(),
            vec!["Bonjour", "Monde"]
        );
        let invalid = TranslationBatch {
            source: body.source.clone(),
            target: "en".into(),
            cues: body.cues.clone(),
        };
        assert_eq!(
            shape_translation_request("https://translate.test", None, &invalid)
                .unwrap_err()
                .status(),
            400
        );
        let openai = shape_openai_translation_request(
            "https://api.openai.test/v1/",
            Some("sk-test"),
            Some("gpt-4o-mini"),
            &body,
        )
        .unwrap();
        assert_eq!(openai.url, "https://api.openai.test/v1/chat/completions");
        assert_eq!(openai.headers.get("Authorization").map(String::as_str), Some("Bearer sk-test"));
        assert_eq!(openai.payload["model"], json!("gpt-4o-mini"));
        assert!(openai.payload["messages"].as_array().unwrap().len() == 2);
        struct OpenAiFixture;
        impl TranslationTransport for OpenAiFixture {
            fn send(
                &self,
                request: &TranslationRequest,
            ) -> Result<serde_json::Value, AudioSubtitleError> {
                assert_eq!(request.url, "https://api.openai.test/v1/chat/completions");
                Ok(json!({
                    "choices": [{"message": {"content": "{\"translations\":[\" Bonjour \",\"Monde\"]}"}}]
                }))
            }
        }
        assert_eq!(
            translate_with(&OpenAiFixture, openai, 2).unwrap(),
            vec!["Bonjour", "Monde"]
        );

        // Gemini uses generateContent with the API key header and returns its
        // answer in candidates[].content.parts[].text.
        let gemini = shape_gemini_translation_request(
            "https://generativelanguage.googleapis.com/v1beta",
            Some("gem-key"),
            Some("gemini-2.5-flash"),
            &body,
        )
        .unwrap();
        assert_eq!(
            gemini.url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(gemini.headers.get("x-goog-api-key").map(String::as_str), Some("gem-key"));
        assert_eq!(gemini.payload["generationConfig"]["responseMimeType"], json!("application/json"));
        struct GeminiFixture;
        impl TranslationTransport for GeminiFixture {
            fn send(&self, request: &TranslationRequest) -> Result<serde_json::Value, AudioSubtitleError> {
                assert!(request.url.contains(":generateContent"));
                Ok(json!({
                    "candidates": [{"content": {"parts": [{"text": "{\"translations\":[\"Bonjour\",\"Monde\"]}"}]}}]
                }))
            }
        }
        assert_eq!(
            translate_with(&GeminiFixture, gemini, 2).unwrap(),
            vec!["Bonjour", "Monde"]
        );

        // Google Cloud Translation v2 returns data.translations[].translatedText.
        let google = shape_google_translation_request(
            "https://translation.googleapis.com",
            Some("google-key"),
            &body,
        )
        .unwrap();
        assert_eq!(google.url, "https://translation.googleapis.com/language/translate/v2");
        assert_eq!(google.payload["q"], json!(["Hello", "World"]));
        assert_eq!(google.payload["source"], json!("en"));
        assert_eq!(google.payload["target"], json!("fr"));
        struct GoogleFixture;
        impl TranslationTransport for GoogleFixture {
            fn send(&self, request: &TranslationRequest) -> Result<serde_json::Value, AudioSubtitleError> {
                assert_eq!(request.url, "https://translation.googleapis.com/language/translate/v2");
                Ok(json!({
                    "data": {"translations": [{"translatedText": " Bonjour "}, {"translatedText": "Monde"}]}
                }))
            }
        }
        assert_eq!(
            translate_with(&GoogleFixture, google, 2).unwrap(),
            vec!["Bonjour", "Monde"]
        );
        assert!(shape_gemini_translation_request(
            "https://generativelanguage.googleapis.com/v1beta",
            Some("key"),
            Some("bad model!"),
            &body
        )
        .is_err());
    }
}
