//! Web-core boundaries for OCR, native chapters and subtitle providers.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::auth::User;
use crate::native_reading::{self, NativeSettings, Source};
pub use crate::provider_integrations::TypedError;

pub const MAX_SUP: usize = 20 * 1024 * 1024;
pub const MAX_PIXELS: usize = 2_000_000;
pub const MAX_CUES: usize = 16;
pub const OCR_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS pgs_ocr_job(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,media TEXT NOT NULL,stream_index INTEGER NOT NULL,start_seconds INTEGER NOT NULL,seconds INTEGER NOT NULL,language TEXT NOT NULL,state TEXT NOT NULL,message TEXT NOT NULL,updated REAL NOT NULL);";

fn invalid(message: impl Into<String>) -> TypedError {
    TypedError::Invalid(message.into())
}
fn unprocessable(message: impl Into<String>) -> TypedError {
    TypedError::Unprocessable(message.into())
}
fn internal(error: impl std::fmt::Display) -> TypedError {
    TypedError::Internal(error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgsSegment {
    pub milliseconds: u32,
    pub kind: u8,
    pub payload: Vec<u8>,
}

pub fn pgs_segments(data: &[u8]) -> Result<Vec<PgsSegment>, TypedError> {
    if data.is_empty() || data.len() > MAX_SUP {
        return Err(unprocessable("The PGS stream exceeds the supported size."));
    }
    let mut offset = 0usize;
    let mut out = Vec::new();
    while offset < data.len() {
        if out.len() >= 32_000
            || data.len().saturating_sub(offset) < 13
            || &data[offset..offset + 2] != b"PG"
        {
            return Err(unprocessable("The PGS segment header is incomplete."));
        }
        let ticks = u32::from_be_bytes(data[offset + 2..offset + 6].try_into().unwrap());
        let kind = data[offset + 10];
        let size = u16::from_be_bytes(data[offset + 11..offset + 13].try_into().unwrap()) as usize;
        offset += 13;
        let end = offset
            .checked_add(size)
            .ok_or_else(|| unprocessable("The PGS segment is incomplete."))?;
        if end > data.len() {
            return Err(unprocessable("The PGS segment is incomplete."));
        }
        out.push(PgsSegment {
            milliseconds: ticks / 90,
            kind,
            payload: data[offset..end].to_vec(),
        });
        offset = end;
    }
    Ok(out)
}

/// Decode bounded HDMV run-length data to a grayscale bitmap. Palette values are
/// already converted to 0=ink/255=background by the caller.
pub fn decode_pgs_bitmap(
    width: usize,
    height: usize,
    encoded: &[u8],
    palette: &[(u8, u8)],
) -> Result<Vec<u8>, TypedError> {
    if width == 0 || height == 0 || width.checked_mul(height).is_none_or(|n| n > MAX_PIXELS) {
        return Err(unprocessable("The PGS bitmap exceeds the supported size."));
    }
    let colors: BTreeMap<u8, u8> = palette.iter().copied().collect();
    let mut pixels = Vec::with_capacity(width * height);
    let (mut cursor, mut column, mut lines) = (0usize, 0usize, 0usize);
    while cursor < encoded.len() {
        let mut color = encoded[cursor];
        cursor += 1;
        let mut run = 1usize;
        if color == 0 {
            let marker = *encoded
                .get(cursor)
                .ok_or_else(|| unprocessable("The PGS pixel run is incomplete."))?;
            cursor += 1;
            if marker == 0 {
                if !matches!(column, 0) && column != width || lines >= height {
                    return Err(unprocessable("The PGS scanline is invalid."));
                }
                if column == 0 {
                    pixels.extend(std::iter::repeat_n(255, width));
                }
                column = 0;
                lines += 1;
                continue;
            }
            run = (marker & 63) as usize;
            if marker & 64 != 0 {
                run = (run << 8)
                    | *encoded
                        .get(cursor)
                        .ok_or_else(|| unprocessable("The PGS pixel run is incomplete."))?
                        as usize;
                cursor += 1;
            }
            if marker & 128 != 0 {
                color = *encoded
                    .get(cursor)
                    .ok_or_else(|| unprocessable("The PGS palette index is missing."))?;
                cursor += 1;
            }
        }
        if run == 0 || column + run > width || lines >= height {
            return Err(unprocessable("The PGS pixel run exceeds its bitmap."));
        }
        pixels.extend(std::iter::repeat_n(
            *colors.get(&color).unwrap_or(&255),
            run,
        ));
        column += run;
    }
    if pixels.len() != width * height
        || !(lines == height || (lines + 1 == height && column == width))
    {
        return Err(unprocessable("The PGS bitmap is incomplete."));
    }
    Ok(pixels)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrJobState {
    Queued,
    Running,
    Ready,
    Failed,
}
impl OcrJobState {
    fn text(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
    fn parse(value: &str) -> Result<Self, TypedError> {
        match value {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            _ => Err(internal("Invalid OCR job state.")),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrJob {
    pub id: String,
    pub actor_id: i64,
    pub catalog_id: i64,
    pub media: String,
    pub stream_index: u16,
    pub start_seconds: u32,
    pub seconds: u32,
    pub language: String,
    pub state: OcrJobState,
    pub message: String,
    pub updated: f64,
}
pub fn initialize_ocr_jobs(conn: &Connection) -> Result<(), TypedError> {
    conn.execute_batch(OCR_SCHEMA).map_err(internal)
}
fn valid_ocr_job(job: &OcrJob) -> bool {
    !job.id.is_empty()
        && job.id.len() <= 128
        && !job.media.is_empty()
        && job.media.len() <= 4096
        && job.seconds > 0
        && job.seconds <= 600
        && job.start_seconds <= 48 * 3600
        && Regex::new(r"^[a-z]{3}(?:_[a-z]{3,4})?$")
            .unwrap()
            .is_match(&job.language)
}
pub fn upsert_ocr_job(conn: &Connection, job: &OcrJob) -> Result<(), TypedError> {
    if !valid_ocr_job(job) {
        return Err(invalid("Choose a valid PGS OCR request."));
    }
    initialize_ocr_jobs(conn)?;
    conn.execute("INSERT INTO pgs_ocr_job VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET actor_id=excluded.actor_id,catalog_id=excluded.catalog_id,media=excluded.media,stream_index=excluded.stream_index,start_seconds=excluded.start_seconds,seconds=excluded.seconds,language=excluded.language,state=excluded.state,message=excluded.message,updated=excluded.updated", params![job.id,job.actor_id,job.catalog_id,job.media,job.stream_index,job.start_seconds,job.seconds,job.language,job.state.text(),job.message.chars().take(500).collect::<String>(),job.updated]).map_err(internal)?;
    Ok(())
}
pub fn update_ocr_job(
    conn: &Connection,
    id: &str,
    state: OcrJobState,
    message: &str,
    updated: f64,
) -> Result<bool, TypedError> {
    Ok(conn
        .execute(
            "UPDATE pgs_ocr_job SET state=?,message=?,updated=? WHERE id=?",
            params![
                state.text(),
                message.chars().take(500).collect::<String>(),
                updated,
                id
            ],
        )
        .map_err(internal)?
        == 1)
}
pub fn load_ocr_job(conn: &Connection, id: &str) -> Result<Option<OcrJob>, TypedError> {
    let row=conn.query_row("SELECT id,actor_id,catalog_id,media,stream_index,start_seconds,seconds,language,state,message,updated FROM pgs_ocr_job WHERE id=?",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get::<_,String>(8)?,r.get(9)?,r.get(10)?))).optional().map_err(internal)?;
    row.map(|r| {
        Ok(OcrJob {
            id: r.0,
            actor_id: r.1,
            catalog_id: r.2,
            media: r.3,
            stream_index: r.4,
            start_seconds: r.5,
            seconds: r.6,
            language: r.7,
            state: OcrJobState::parse(&r.8)?,
            message: r.9,
            updated: r.10,
        })
    })
    .transpose()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrCue {
    pub begin_ms: u32,
    pub end_ms: u32,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}
pub trait PgsCaptionTransport {
    fn fetch_cues(&self, job: &OcrJob) -> Result<Vec<OcrCue>, TypedError>;
}
pub trait OcrTransport {
    fn recognize(&self, cue: &OcrCue, language: &str) -> Result<String, TypedError>;
}
fn srt_time(ms: u32) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        (ms / 60_000) % 60,
        (ms / 1000) % 60,
        ms % 1000
    )
}
pub fn fetch_ocr_captions(
    pgs: &dyn PgsCaptionTransport,
    ocr: &dyn OcrTransport,
    job: &OcrJob,
) -> Result<Vec<u8>, TypedError> {
    if !valid_ocr_job(job) {
        return Err(invalid("Choose a valid PGS OCR request."));
    }
    let cues = pgs.fetch_cues(job)?;
    if cues.is_empty() || cues.len() > MAX_CUES {
        return Err(unprocessable(
            "Choose a shorter window with no more than 16 image cues.",
        ));
    }
    let mut blocks = Vec::new();
    for (index, cue) in cues.iter().enumerate() {
        if cue.begin_ms >= cue.end_ms
            || cue.width.checked_mul(cue.height) != Some(cue.pixels.len())
            || cue.pixels.len() > MAX_PIXELS
        {
            return Err(unprocessable("The PGS cue is invalid."));
        }
        let text = ocr
            .recognize(cue, &job.language)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if text.is_empty() {
            return Err(unprocessable(
                "OCR could not read one of the image cues. Try a different window or language.",
            ));
        }
        blocks.push(format!(
            "{}\n{} --> {}\n{}",
            index + 1,
            srt_time(cue.begin_ms),
            srt_time(cue.end_ms),
            text
        ));
    }
    Ok(format!("{}\n", blocks.join("\n\n")).into_bytes())
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptionRequest {
    pub method: String,
    pub url: String,
    pub limit: usize,
    pub headers: BTreeMap<String, String>,
    pub payload: Option<Value>,
    pub form: Option<Value>,
    pub audio: Option<Vec<u8>>,
    pub read_timeout: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionResponse {
    pub status: u16,
    pub chunks: Vec<Vec<u8>>,
}
pub trait CaptionTransport {
    fn execute(&self, request: &CaptionRequest) -> Result<CaptionResponse, TypedError>;
}
pub fn shape_caption_request(
    method: &str,
    url: &str,
    limit: usize,
    payload: Value,
    form: Option<Value>,
    audio: Option<&[u8]>,
    read_timeout: u64,
) -> Result<CaptionRequest, TypedError> {
    shape_caption_request_with_headers(
        method,
        url,
        limit,
        BTreeMap::new(),
        payload,
        form,
        audio,
        read_timeout,
    )
}

pub fn shape_caption_request_with_headers(
    method: &str,
    url: &str,
    limit: usize,
    headers: BTreeMap<String, String>,
    payload: Value,
    form: Option<Value>,
    audio: Option<&[u8]>,
    read_timeout: u64,
) -> Result<CaptionRequest, TypedError> {
    if !matches!(method, "GET" | "POST")
        || !(1..=16 * 1024 * 1024).contains(&limit)
        || !(1..=120).contains(&read_timeout)
    {
        return Err(invalid("Check the caption provider request."));
    }
    let parsed = Url::parse(url).map_err(|_| invalid("Check the caption provider request."))?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid("Check the caption provider request."));
    }
    if !payload.is_null() && form.is_some() {
        return Err(invalid("Choose one caption provider body format."));
    }
    if audio.is_some_and(|v| v.len() > 6 * 1024 * 1024) {
        return Err(invalid("The caption audio clip is too large."));
    }
    let header_name = Regex::new(r"^[!#$%&'*+.^_`|~0-9A-Za-z-]{1,128}$").unwrap();
    if headers.len() > 64
        || headers.iter().any(|(name, value)| {
            !header_name.is_match(name)
                || value.len() > 8192
                || value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        })
    {
        return Err(invalid("Check the caption provider request headers."));
    }
    Ok(CaptionRequest {
        method: method.into(),
        url: url.into(),
        limit,
        headers,
        payload: (!payload.is_null()).then_some(payload),
        form,
        audio: audio.map(Vec::from),
        read_timeout,
    })
}
pub fn caption_request_frame(request: &CaptionRequest) -> Value {
    json!({"method":request.method,"url":request.url,"limit":request.limit,"headers":request.headers,"payload":request.payload,"form":request.form,"audio":request.audio.as_ref().map(|v|BASE64.encode(v)),"read_timeout":request.read_timeout})
}
pub fn fetch_caption(
    transport: &dyn CaptionTransport,
    request: &CaptionRequest,
) -> Result<Vec<u8>, TypedError> {
    let response = transport.execute(request)?;
    if response.status != 200 {
        return Err(TypedError::Unavailable(
            "The configured provider rejected the request or returned invalid data.".into(),
        ));
    }
    let mut out = Vec::new();
    for chunk in response.chunks {
        if out.len().saturating_add(chunk.len()) > request.limit {
            return Err(TypedError::Unavailable(
                "The configured provider rejected the request or returned invalid data.".into(),
            ));
        }
        out.extend(chunk);
    }
    Ok(out)
}

pub fn read_provider_json<'a>(
    chunks: impl IntoIterator<Item = &'a [u8]>,
    byte_limit: usize,
) -> Result<Value, TypedError> {
    let mut body = Vec::new();
    for chunk in chunks {
        if body.len().saturating_add(chunk.len()) > byte_limit {
            return Err(unprocessable(
                "Provider response exceeded its size or time limit.",
            ));
        }
        body.extend_from_slice(chunk);
    }
    if body.contains(&0) || std::str::from_utf8(&body).is_err() {
        return Err(unprocessable("Provider JSON must be UTF-8."));
    }
    let (mut depth, mut in_string, mut escaped) = (0i32, false, false);
    for &byte in &body {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > 64 {
                    return Err(unprocessable("Provider response is nested too deeply."));
                }
            }
            b'}' | b']' => {
                depth -= 1;
                if depth < 0 {
                    return Err(unprocessable(
                        "Provider JSON contains an unmatched closing bracket.",
                    ));
                }
            }
            _ => {}
        }
    }
    if depth != 0 || in_string {
        return Err(unprocessable("Provider JSON is incomplete."));
    }
    serde_json::from_slice(&body).map_err(|_| unprocessable("The provider returned invalid JSON."))
}

pub fn validate_language_catalog(value: &Value) -> Result<Vec<(String, String)>, TypedError> {
    let rows = value
        .get("data")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty() && v.len() <= 256)
        .ok_or_else(|| invalid("Invalid subtitle language catalog."))?;
    let code_re = Regex::new(r"^[a-z]{2,3}(?:-[a-z]{2,3})?$").unwrap();
    let mut result = BTreeMap::new();
    for row in rows {
        let code = row
            .get("language_code")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = row
            .get("language_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !code_re.is_match(code)
            || name.is_empty()
            || name.len() > 80
            || name.chars().any(|c| c < ' ')
            || result.insert(code.to_string(), name.to_string()).is_some()
        {
            return Err(invalid("Invalid subtitle language catalog."));
        }
    }
    if !result.contains_key("en") {
        return Err(invalid("Invalid subtitle language catalog."));
    }
    let mut values = result.into_iter().collect::<Vec<_>>();
    values.sort_by_key(|(_, name)| name.to_lowercase());
    Ok(values)
}
pub fn normalize_subtitle_language(value: &str) -> Option<String> {
    crate::subtitles::subtitle_language(value)
}
pub fn subtitle_sidecar_codes(value: &str) -> Vec<String> {
    crate::subtitles::sidecar_codes(value)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChapterMapping {
    pub source: Source,
    pub series: String,
    pub url: String,
    pub chapter_id: String,
    pub number: f64,
}
pub fn validate_native_chapter(
    item: &Value,
    unit: &Value,
) -> Result<NativeChapterMapping, TypedError> {
    let binding = item
        .get("nativeSource")
        .and_then(Value::as_object)
        .ok_or_else(|| unprocessable("The chapter no longer matches its series."))?;
    let chapter = unit
        .get("_native")
        .and_then(Value::as_object)
        .ok_or_else(|| unprocessable("The chapter no longer matches its series."))?;
    let source = source(chapter.get("source").and_then(Value::as_str).unwrap_or(""))?;
    let series = chapter.get("series").and_then(Value::as_str).unwrap_or("");
    let url = chapter.get("url").and_then(Value::as_str).unwrap_or("");
    let id = chapter.get("id").and_then(Value::as_str).unwrap_or("");
    let number = chapter.get("number").and_then(Value::as_f64);
    if binding.get("source").and_then(Value::as_str) != Some(source.id())
        || binding.get("url").and_then(Value::as_str) != Some(series)
        || unit.get("chapterId").and_then(Value::as_str) != Some(id)
        || unit.get("number").and_then(Value::as_f64) != number
        || id.is_empty()
        || series.is_empty()
        || url.is_empty()
    {
        return Err(unprocessable("The chapter no longer matches its series."));
    }
    Ok(NativeChapterMapping {
        source,
        series: series.into(),
        url: url.into(),
        chapter_id: id.into(),
        number: number.ok_or_else(|| unprocessable("The chapter no longer matches its series."))?,
    })
}
pub fn validate_native_chapter_identity(mapping: &NativeChapterMapping) -> Result<(), TypedError> {
    let found = native_reading::chapter_identity(mapping.source, &mapping.series, &mapping.url)
        .map_err(|e| unprocessable(e.message()))?;
    if found.id != mapping.chapter_id || found.number != Some(mapping.number) {
        return Err(unprocessable("The chapter no longer matches its series."));
    }
    Ok(())
}

fn source(value: &str) -> Result<Source, TypedError> {
    match value {
        "webtoon" => Ok(Source::Webtoon),
        "toonily" => Ok(Source::Toonily),
        "mangadex" => Ok(Source::Mangadex),
        _ => Err(invalid("Choose supported native reading sources.")),
    }
}
fn require_active(conn: &Connection, actor: &User) -> Result<bool, TypedError> {
    let row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
            [actor.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    match row {
        Some((admin, 0, None)) => Ok(admin != 0),
        _ => Err(TypedError::Forbidden(
            "An active account is required.".into(),
        )),
    }
}
fn require_admin(conn: &Connection, actor: &User) -> Result<(), TypedError> {
    if !require_active(conn, actor)? {
        Err(TypedError::Forbidden(
            "Administrator access is required.".into(),
        ))
    } else {
        Ok(())
    }
}
pub fn native_reading_settings(
    conn: &Connection,
    actor: &User,
    _params: Value,
) -> Result<Value, TypedError> {
    require_admin(conn, actor)?;
    let settings = native_reading::load_settings(conn).map_err(|e| internal(e.message()))?;
    let sources = [Source::Webtoon,Source::Toonily,Source::Mangadex].into_iter().map(|s|json!({"id":s.id(),"name":s.name(),"enabled":settings.sources.contains(&s),"matureGrantRequired":s==Source::Toonily})).collect::<Vec<_>>();
    Ok(json!({"mangadexDataSaver":settings.mangadex_data_saver,"sources":sources}))
}
pub fn save_native_reading_settings(
    conn: &Connection,
    actor: &User,
    params: Value,
) -> Result<Value, TypedError> {
    require_admin(conn, actor)?;
    let values = params
        .get("sources")
        .and_then(Value::as_array)
        .filter(|v| v.len() <= 3)
        .ok_or_else(|| invalid("Choose supported native reading sources."))?;
    let mut sources = Vec::new();
    for value in values {
        let parsed = source(value.as_str().unwrap_or(""))?;
        if !sources.contains(&parsed) {
            sources.push(parsed);
        }
    }
    sources.sort();
    let saver = match params.get("mangadexDataSaver") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| invalid("Choose a supported MangaDex image quality."))?,
        None => {
            native_reading::load_settings(conn)
                .map_err(|e| internal(e.message()))?
                .mangadex_data_saver
        }
    };
    native_reading::save_settings(
        conn,
        &NativeSettings {
            sources,
            mangadex_data_saver: saver,
        },
    )
    .map_err(|e| internal(e.message()))?;
    Ok(
        json!({"message":"Native reading sources saved. Existing connector downloads and files are kept."}),
    )
}
pub fn resolve_native_reading(
    conn: &Connection,
    actor: &User,
    params: Value,
) -> Result<Value, TypedError> {
    require_active(conn, actor)?;
    let url = params
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Choose a public series address."))?;
    let now = params
        .get("now")
        .and_then(Value::as_f64)
        .unwrap_or_else(crate::auth::now_secs);
    native_reading::check_source_rate(conn, actor.id, now).map_err(|e| match e {
        native_reading::NativeReadingError::RateLimited(v) => TypedError::RateLimited(v),
        _ => internal(e.message()),
    })?;
    let (source,canonical)=native_reading::series_url(url).map_err(|_|unprocessable("This public series page could not be verified. Check that its native source is enabled; a source may reject direct access."))?;
    let settings = native_reading::load_settings(conn).map_err(|e| internal(e.message()))?;
    if !settings.sources.contains(&source) {
        return Err(unprocessable(
            "This public series page could not be verified. Check that its native source is enabled; a source may reject direct access.",
        ));
    }
    let document = params
        .get("document")
        .and_then(Value::as_str)
        .ok_or_else(|| unprocessable("A bounded source document is required."))?;
    let extracted=native_reading::extract_series(source,document).map_err(|_|unprocessable("This public series page could not be verified. Check that its native source is enabled; a source may reject direct access."))?;
    if extracted.canonical != canonical {
        return Err(unprocessable(
            "This public series page could not be verified. Check that its native source is enabled; a source may reject direct access.",
        ));
    }
    let key = native_reading::series_key(source, &canonical);
    Ok(
        json!({"item":{"provider":"native-reading","providerId":key,"kind":source.kind(),"title":extracted.title,"description":extracted.description,"image":extracted.cover,"ref":format!("native-reading:{}:{}",source.kind(),key),"nativeSource":{"source":source.id(),"url":canonical,"key":key},"requiresMature":source==Source::Toonily,"readingFormat":"Pages"}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::Connection;
    use serde_json::json;

    fn actor(admin: bool) -> User {
        User {
            id: 7,
            username: "reader".into(),
            display_name: "Reader".into(),
            is_admin: admin,
            can_request: true,
        }
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER); INSERT INTO gather_user VALUES(7,'reader','Reader',1,1,0,NULL); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); INSERT INTO catalog VALUES(9,'manga','Story','{\"nativeSource\":{\"source\":\"mangadex\",\"url\":\"https://mangadex.org/title/00000000-0000-4000-8000-000000000001\"}}');").unwrap();
        db
    }

    #[test]
    fn pgs_segments_bitmap_and_ocr_job_are_bounded() {
        let mut segment = b"PG".to_vec();
        segment.extend(9000u32.to_be_bytes());
        segment.extend(9000u32.to_be_bytes());
        segment.push(0x14);
        segment.extend(2u16.to_be_bytes());
        segment.extend([0, 0]);
        let rows = pgs_segments(&segment).unwrap();
        assert_eq!((rows[0].milliseconds, rows[0].kind), (100, 0x14));
        assert_eq!(
            decode_pgs_bitmap(2, 1, &[1, 1], &[(1, 0)]).unwrap(),
            vec![0, 0]
        );
        assert_eq!(
            decode_pgs_bitmap(2, 1, &[0, 0x82, 1], &[(1, 0)]).unwrap(),
            vec![0, 0]
        );
        assert_eq!(
            decode_pgs_bitmap(2, 1, &[0, 0x43], &[])
                .unwrap_err()
                .status(),
            422
        );

        let db = Connection::open_in_memory().unwrap();
        initialize_ocr_jobs(&db).unwrap();
        let job = OcrJob {
            id: "job-1".into(),
            actor_id: 7,
            catalog_id: 9,
            media: "Movie.mkv".into(),
            stream_index: 2,
            start_seconds: 10,
            seconds: 30,
            language: "eng".into(),
            state: OcrJobState::Queued,
            message: "Waiting".into(),
            updated: 1.0,
        };
        upsert_ocr_job(&db, &job).unwrap();
        update_ocr_job(&db, "job-1", OcrJobState::Ready, "Captions ready.", 2.0).unwrap();
        assert_eq!(
            load_ocr_job(&db, "job-1").unwrap().unwrap().state,
            OcrJobState::Ready
        );

        struct PgsFixture;
        impl PgsCaptionTransport for PgsFixture {
            fn fetch_cues(&self, _: &OcrJob) -> Result<Vec<OcrCue>, TypedError> {
                Ok(vec![OcrCue {
                    begin_ms: 1000,
                    end_ms: 2500,
                    width: 2,
                    height: 1,
                    pixels: vec![0, 0],
                }])
            }
        }
        struct OcrFixture;
        impl OcrTransport for OcrFixture {
            fn recognize(&self, _: &OcrCue, language: &str) -> Result<String, TypedError> {
                assert_eq!(language, "eng");
                Ok(" Hello   reader ".into())
            }
        }
        assert_eq!(
            fetch_ocr_captions(&PgsFixture, &OcrFixture, &job).unwrap(),
            b"1\n00:00:01,000 --> 00:00:02,500\nHello reader\n"
        );
    }

    struct CaptionFixture;
    impl CaptionTransport for CaptionFixture {
        fn execute(&self, request: &CaptionRequest) -> Result<CaptionResponse, TypedError> {
            assert_eq!(request.method, "POST");
            assert_eq!(request.audio.as_deref(), Some(&b"wave"[..]));
            Ok(CaptionResponse {
                status: 200,
                chunks: vec![b"{\"caption\":\"ok\"}".to_vec()],
            })
        }
    }

    #[test]
    fn caption_io_and_provider_json_are_bounded_and_offline() {
        let request = shape_caption_request(
            "POST",
            "https://captions.test/v1",
            128,
            json!({"x":1}),
            None,
            Some(b"wave"),
            8,
        )
        .unwrap();
        assert_eq!(caption_request_frame(&request)["audio"], "d2F2ZQ==");
        let bytes = fetch_caption(&CaptionFixture, &request).unwrap();
        assert_eq!(
            read_provider_json(bytes.chunks(3), 128).unwrap()["caption"],
            "ok"
        );
        assert_eq!(
            shape_caption_request(
                "TRACE",
                "https://captions.test",
                1,
                Value::Null,
                None,
                None,
                8
            )
            .unwrap_err()
            .status(),
            400
        );
        assert_eq!(read_provider_json([b"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[0]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]".as_slice()], 4096).unwrap_err().status(), 422);
    }

    #[test]
    fn language_catalog_normalizes_aliases_and_regions() {
        let catalog = validate_language_catalog(&json!({"data":[{"language_code":"en","language_name":"English"},{"language_code":"pt-br","language_name":"Portuguese (Brazil)"}]})).unwrap();
        assert_eq!(catalog[0].0, "en");
        assert_eq!(normalize_subtitle_language("por_BR"), Some("pt-br".into()));
        assert!(subtitle_sidecar_codes("pt-br").contains(&"por-BR".to_string()));
        assert_eq!(
            validate_language_catalog(&json!({"data":[]}))
                .unwrap_err()
                .status(),
            400
        );
    }

    #[test]
    fn native_chapter_mapping_rejects_mismatched_series() {
        let item =
            json!({"nativeSource":{"source":"toonily","url":"https://toonily.com/serie/story/"}});
        let unit = json!({"number":2.0,"chapterId":"abc","_native":{"source":"toonily","series":"https://toonily.com/serie/story/","url":"https://toonily.com/serie/story/chapter-2/","id":"abc","number":2.0}});
        let mapped = validate_native_chapter(&item, &unit).unwrap();
        assert_eq!(mapped.chapter_id, "abc");
        let identity =
            native_reading::chapter_identity(Source::Toonily, &mapped.series, &mapped.url).unwrap();
        validate_native_chapter_identity(&NativeChapterMapping {
            chapter_id: identity.id,
            ..mapped.clone()
        })
        .unwrap();
        let mut bad = unit.clone();
        bad["_native"]["series"] = json!("https://toonily.com/serie/other/");
        assert_eq!(
            validate_native_chapter(&item, &bad).unwrap_err().status(),
            422
        );
    }

    #[test]
    fn native_reading_handlers_use_actor_and_sqlite() {
        let db = db();
        let settings = native_reading_settings(&db, &actor(true), Value::Null).unwrap();
        assert_eq!(settings["sources"].as_array().unwrap().len(), 3);
        let saved = save_native_reading_settings(
            &db,
            &actor(true),
            json!({"sources":["mangadex","webtoon","mangadex"],"mangadexDataSaver":true}),
        )
        .unwrap();
        assert_eq!(
            saved["message"],
            "Native reading sources saved. Existing connector downloads and files are kept."
        );
        let loaded = native_reading_settings(&db, &actor(true), Value::Null).unwrap();
        assert_eq!(loaded["mangadexDataSaver"], true);
        assert_eq!(
            loaded["sources"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["enabled"] == true)
                .count(),
            2
        );

        let resolved = resolve_native_reading(&db, &actor(false), json!({"url":"https://www.webtoons.com/en/fantasy/story/list?title_no=12","now":100.0,"document":"<html><head><meta property=\"og:title\" content=\"Story | WEBTOON\"><meta property=\"og:url\" content=\"https://www.webtoons.com/en/fantasy/story/list?title_no=12\"></head></html>"})).unwrap();
        assert_eq!(resolved["item"]["title"], "Story");
        assert_eq!(resolve_native_reading(&db, &actor(false), json!({"url":"https://www.webtoons.com/en/fantasy/story/list?title_no=12","now":110.0,"document":"x"})).unwrap_err().status(), 429);
        db.execute("UPDATE gather_user SET is_admin=0 WHERE id=7", [])
            .unwrap();
        assert_eq!(
            native_reading_settings(&db, &actor(false), Value::Null)
                .unwrap_err()
                .status(),
            403
        );
    }
}
