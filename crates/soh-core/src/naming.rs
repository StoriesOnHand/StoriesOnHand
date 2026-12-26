//! Bounded media naming templates; formatting never performs filesystem work.
//! Mirrors Python `naming.py`.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::auth::User;

pub const FORMATS: [(&str, &str); 10] = [
    ("movieFolder", "Movie folder"),
    ("movieFile", "Movie filename"),
    ("seriesFolder", "Series folder"),
    ("seasonFolder", "Season folder"),
    ("specialsFolder", "Specials folder"),
    ("episodeFile", "Standard episode"),
    ("dailyFile", "Daily episode"),
    ("animeFile", "Anime episode"),
    ("bookFolder", "Book folder"),
    ("bookFile", "Book filename"),
];
pub const TOKENS: [(&str, &str); 35] = [
    ("Movie Title", "Catalog movie title"),
    ("Movie CleanTitle", "Movie title with punctuation removed"),
    ("Release Year", "Movie release year"),
    ("Series Title", "Catalog series title"),
    ("Series CleanTitle", "Series title with punctuation removed"),
    ("Series TitleYear", "Series title and first-release year"),
    ("Series Year", "Series first-release year"),
    ("season", "Verified season number; :00 pads to two digits"),
    ("episode", "Verified episode number; :00 pads to two digits"),
    ("absolute", "Verified anime absolute number; :000 pads to three digits"),
    ("Episode Title", "Catalog episode name"),
    ("Air-Date", "Verified air date, YYYY-MM-DD"),
    ("ImdbId", "Verified IMDb identifier"),
    ("TmdbId", "Verified TMDB identifier"),
    ("TvdbId", "Verified TVDB identifier"),
    ("Edition Tags", "Known edition tags"),
    ("Custom Formats", "Evaluated custom-format names, when provided"),
    ("Quality Full", "Known quality label or measured video resolution"),
    ("Quality Title", "Known quality label"),
    ("MediaInfo VideoCodec", "Measured video codec"),
    ("MediaInfo VideoBitDepth", "Measured video bit depth"),
    ("MediaInfo AudioCodec", "Measured audio codec"),
    ("MediaInfo AudioChannels", "Measured channel count"),
    ("MediaInfo AudioLanguages", "Declared audio languages"),
    ("MediaInfo SubtitleLanguages", "Declared subtitle languages"),
    ("MediaInfo Full", "Measured codec/audio/language summary"),
    ("MediaInfo 3D", "Known 3D format, when provided"),
    ("Release Group", "Known release group"),
    ("Original Title", "Original release filename"),
    ("Original Filename", "Original release filename"),
    ("Author", "Book author name"),
    ("Book Title", "Catalog book title"),
    ("Book CleanTitle", "Book title with punctuation removed"),
    ("Book Series", "Book series name"),
    ("Publisher", "Book publisher name"),
];
const NUMBERS: [&str; 3] = ["season", "episode", "absolute"];

fn key(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

fn known(name: &str) -> Option<&'static str> {
    TOKENS.iter().find(|(n, _)| key(n) == name).map(|(_, v)| *v)
}

fn key_to_token(key_name: &str) -> Option<&'static str> {
    TOKENS.iter().find(|(n, _)| key(n) == key_name).map(|(n, _)| *n)
}

pub fn defaults() -> Value {
    json!({
        "renameMovies": true, "renameEpisodes": true, "renameBooks": true,
        "replaceIllegalCharacters": true, "colonReplacement": "smart",
        "createMissingFolders": true, "multiEpisodeStyle": "prefixed-range",
        "tvFormat": "standard",
        "movieFolder": "{Movie Title} ({Release Year})",
        "movieFile": "{Movie Title} ({Release Year}) {imdb-{ImdbId}} [{Quality Full}]",
        "seriesFolder": "{Series TitleYear}",
        "seasonFolder": "Season {season:00}",
        "specialsFolder": "Season {season:00}",
        "episodeFile": "{Series TitleYear} - S{season:00}E{episode:00} - {Episode Title}",
        "dailyFile": "{Series TitleYear} - {Air-Date} - S{season:00}E{episode:00} - {Episode Title}",
        "animeFile": "{Series TitleYear} - S{season:00}E{episode:00} - {Episode Title}",
        "bookFolder": "{Author} - {Book Series}",
        "bookFile": "{Author} - {Book Title} ({Release Year})",
        "extraFileExtensions": []
    })
}

static ILLEGAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[<>"/\\|?*\x00-\x1f\x7f]"#).unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static RESERVED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$").unwrap());
static EMPTY_GROUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\s*\)|\[\s*\]|\{\s*\}").unwrap());
static TRAILING_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\s+-\s*)+$").unwrap());
static BAD_TEMPLATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[/\\\x00-\x1f\x7f]").unwrap());
static CLEAN_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w\s-]").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}$").unwrap());
static IMDB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^tt\d{5,12}$").unwrap());
static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[1-9]\d{0,11}$").unwrap());

pub fn clean(value: &str, options: &Value, limit: usize) -> String {
    let colon = options.get("colonReplacement").and_then(Value::as_str).unwrap_or("smart");
    let replace_illegal = options.get("replaceIllegalCharacters").and_then(Value::as_bool).unwrap_or(true);
    let normalized: String = value.nfc().collect();
    let mut text = normalized.replace(
        ':',
        match colon {
            "delete" => "",
            "smart" => " - ",
            _ => "-",
        },
    );
    let illegal_replacement = if replace_illegal { "_" } else { "" };
    text = ILLEGAL.replace_all(&text, illegal_replacement).to_string();
    text = SPACES.replace_all(&text, " ").to_string();
    text = text.trim_matches(|c| c == '.' || c == ' ').to_string();
    if RESERVED.is_match(&text) {
        text = format!("_{text}");
    }
    let mut bytes = text.as_bytes();
    if bytes.len() > limit {
        bytes = &bytes[..limit];
    }
    let mut text = String::from_utf8_lossy(bytes).to_string();
    text = text.trim_matches(|c| c == '.' || c == ' ').to_string();
    if text.is_empty() {
        "Untitled".to_string()
    } else {
        text
    }
}

struct Token {
    normal: String,
    format: String,
    prefix: char,
    suffix: char,
}

fn token(raw: &str) -> Result<Token, String> {
    let mut body = raw.trim();
    let mut prefix = '\0';
    let mut suffix = '\0';
    let chars: Vec<char> = body.chars().collect();
    if chars.len() > 2
        && ((chars[0] == '[' && chars[chars.len() - 1] == ']')
            || (chars[0] == '(' && chars[chars.len() - 1] == ')'))
    {
        prefix = chars[0];
        suffix = chars[chars.len() - 1];
        body = &body[prefix.len_utf8()..body.len() - suffix.len_utf8()];
    }
    let (name, format) = match body.split_once(':') {
        Some((n, f)) => (n, f.to_string()),
        None => (body, String::new()),
    };
    let normal = key(name);
    if known(&normal).is_none() {
        return Err(format!("Unsupported naming token: {}", name.chars().take(70).collect::<String>()));
    }
    if !format.is_empty()
        && (!NUMBERS.contains(&normal.as_str())
            || format.is_empty()
            || format.len() > 3
            || !format.chars().all(|c| c == '0'))
    {
        return Err("Number tokens support :0, :00 or :000.".to_string());
    }
    Ok(Token { normal, format, prefix, suffix })
}

fn walk(
    template: &str,
    values: &BTreeMap<String, Value>,
    options: &Value,
    used: &mut BTreeSet<String>,
    missing: &mut BTreeSet<String>,
) -> Result<(String, bool), String> {
    let chars: Vec<char> = template.chars().collect();
    let mut result = String::new();
    let mut has_value = false;
    let mut position = 0usize;
    while position < chars.len() {
        let ch = chars[position];
        if ch == '}' {
            return Err("A naming template has an unmatched closing brace.".to_string());
        }
        if ch != '{' {
            result.push(ch);
            position += 1;
            continue;
        }
        let mut end = position + 1;
        let mut depth = 1i32;
        while end < chars.len() && depth != 0 {
            depth += i32::from(chars[end] == '{') - i32::from(chars[end] == '}');
            end += 1;
        }
        if depth != 0 {
            return Err("A naming template has an unmatched opening brace.".to_string());
        }
        let raw: String = chars[position + 1..end - 1].iter().collect();
        if raw.contains('{') {
            let (rendered, present) = walk(&raw, values, options, used, missing)?;
            if present {
                result.push('{');
                result.push_str(&rendered);
                result.push('}');
                has_value = true;
            }
        } else {
            let parsed = token(&raw)?;
            used.insert(parsed.normal.clone());
            let value = values.get(&parsed.normal);
            let is_empty = match value {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.is_empty(),
                _ => false,
            };
            if is_empty {
                if let Some(label) = key_to_token(&parsed.normal) {
                    missing.insert(label.to_string());
                }
            } else {
                let value = value.unwrap();
                let rendered = if NUMBERS.contains(&parsed.normal.as_str()) {
                    let Some(number) = value.as_i64().filter(|n| *n >= 0 && value.is_i64()) else {
                        return Err(format!("A verified number is required for {}.", parsed.normal));
                    };
                    let width = parsed.format.len();
                    let mut text = format_number(number, width);
                    let last_key = format!("{}end", parsed.normal);
                    if let Some(last) = values.get(&last_key).and_then(Value::as_i64) {
                        if last > number {
                            let style = options
                                .get("multiEpisodeStyle")
                                .and_then(Value::as_str)
                                .unwrap_or("prefixed-range");
                            let separator = if parsed.normal == "episode" && style == "prefixed-range" {
                                "-E"
                            } else {
                                "-"
                            };
                            text.push_str(separator);
                            text.push_str(&format_number(last, width));
                        }
                    }
                    text
                } else {
                    match value {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }
                };
                if parsed.prefix != '\0' {
                    result.push(parsed.prefix);
                }
                result.push_str(&rendered);
                if parsed.suffix != '\0' {
                    result.push(parsed.suffix);
                }
                has_value = true;
            }
        }
        position = end;
    }
    Ok((result, has_value))
}

fn format_number(value: i64, width: usize) -> String {
    let text = value.to_string();
    if text.len() >= width {
        text
    } else {
        format!("{}{}", "0".repeat(width - text.len()), text)
    }
}

pub fn render(template: &str, values: &BTreeMap<String, Value>, options: &Value) -> Result<(String, Vec<String>), String> {
    let mut used = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let (rendered, _) = walk(template, values, options, &mut used, &mut missing)?;
    let rendered = EMPTY_GROUP.replace_all(&rendered, "").to_string();
    let stripped = TRAILING_DASH.replace(rendered.trim(), "").to_string();
    Ok((clean(&stripped, options, 200), missing.into_iter().collect()))
}

pub fn validate(body: &Value) -> Result<Value, String> {
    let Some(map) = body.as_object() else {
        return Err("Check the naming settings fields.".to_string());
    };
    let defaults_value = defaults();
    let default_map = defaults_value.as_object().unwrap();
    if map.keys().any(|k| !default_map.contains_key(k)) {
        return Err("Check the naming settings fields.".to_string());
    }
    let mut settings = default_map.clone();
    for (k, v) in map {
        settings.insert(k.clone(), v.clone());
    }
    let mut settings = Value::Object(settings);
    for name in ["renameMovies", "renameEpisodes", "renameBooks", "replaceIllegalCharacters", "createMissingFolders"] {
        if !matches!(settings.get(name), Some(Value::Bool(_))) {
            return Err(format!("Choose on or off for {name}."));
        }
    }
    if !matches!(settings.get("colonReplacement").and_then(Value::as_str), Some("delete" | "dash" | "smart")) {
        return Err("Choose a colon replacement.".to_string());
    }
    if !matches!(settings.get("multiEpisodeStyle").and_then(Value::as_str), Some("prefixed-range" | "range")) {
        return Err("Choose a supported multi-episode style.".to_string());
    }
    if !matches!(settings.get("tvFormat").and_then(Value::as_str), Some("standard" | "daily")) {
        return Err("Choose standard or daily television naming.".to_string());
    }
    for (name, label) in FORMATS {
        let Some(Value::String(template)) = settings.get(name) else {
            return Err(format!("{label} must be a single filename component, under 500 characters."));
        };
        let len = template.chars().count();
        if !(1..=500).contains(&len) || BAD_TEMPLATE.is_match(template) {
            return Err(format!("{label} must be a single filename component, under 500 characters."));
        }
        let mut used = BTreeSet::new();
        let empty = BTreeMap::new();
        walk(template, &empty, &settings, &mut used, &mut BTreeSet::new())?;
        let has_any = |names: &[&str]| names.iter().any(|n| used.contains(*n));
        if name.starts_with("movie")
            && !has_any(&["movietitle", "moviecleantitle", "originaltitle", "originalfilename"])
        {
            return Err("Movie naming needs a movie-title token.".to_string());
        }
        if name == "seriesFolder" && !has_any(&["seriestitle", "seriescleantitle", "seriestitleyear"]) {
            return Err("Series folders need a series-title token.".to_string());
        }
        if (name == "seasonFolder" || name == "specialsFolder") && !used.contains("season") {
            return Err("Season folders need a season-number token.".to_string());
        }
        if ["episodeFile", "dailyFile", "animeFile"].contains(&name) {
            if !has_any(&["seriestitle", "seriescleantitle", "seriestitleyear"])
                || !used.contains("season")
                || !used.contains("episode")
            {
                return Err("Episode names need a series title and season/episode tokens so media servers can identify them.".to_string());
            }
        }
        if name == "dailyFile" && !used.contains("airdate") {
            return Err("Daily names need an Air-Date token.".to_string());
        }
        if name == "bookFolder" && !has_any(&["booktitle", "bookcleantitle", "author", "bookseries"]) {
            return Err("Book folders need an author or book-title token.".to_string());
        }
        if name == "bookFile" && !has_any(&["booktitle", "bookcleantitle", "author"]) {
            return Err("Book names need an author or book-title token.".to_string());
        }
    }
    let extra = validate_extra_extensions(settings.get("extraFileExtensions"))?;
    settings
        .as_object_mut()
        .ok_or_else(|| "Check the naming settings fields.".to_string())?
        .insert("extraFileExtensions".into(), extra);
    Ok(settings)
}

/// Sidecar extensions copied beside an imported media file. Accepts an array
/// of extensions or a comma/space separated string, with or without the dot.
pub fn validate_extra_extensions(value: Option<&Value>) -> Result<Value, String> {
    let raw: Vec<String> = match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err("Extra file extensions must be text.".to_string());
                };
                out.push(text.to_string());
            }
            out
        }
        Some(Value::String(text)) => text
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter(|part| !part.trim().is_empty())
            .map(str::to_string)
            .collect(),
        Some(_) => return Err("Choose extra file extensions as a list or comma-separated text.".to_string()),
    };
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let ext = item.trim().trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() {
            continue;
        }
        if ext.len() > 10 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("Extra file extensions must be letters or numbers, for example srt, nfo or ass.".to_string());
        }
        if !out.contains(&ext) {
            out.push(ext);
        }
        if out.len() > 20 {
            return Err("Choose at most 20 extra file extensions.".to_string());
        }
    }
    Ok(json!(out))
}

fn text_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True".to_string() } else { "False".to_string() },
        Some(other) => other.to_string(),
    }
}

/// Evaluated custom formats (`{name, score}` rows) and edition tags render as
/// their names joined by a space, matching Radarr/Sonarr tokens.
fn list_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Object(map) => map
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn safe_iso_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i64 = text[..4].parse().ok()?;
    let m: i64 = text[5..7].parse().ok()?;
    let d: i64 = text[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap { 29 } else { 28 },
        _ => return None,
    };
    if d > max {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

pub fn values(item: &Value, unit: &Value, source_stem: Option<&str>) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    let title = match item.get("title") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => "Untitled".to_string(),
    };
    let year = match item.get("year") {
        Some(v) if !v.is_null() => match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
        _ => String::new(),
    };
    let year = if YEAR.is_match(&year) { year } else { String::new() };
    let metadata = item.get("_namingMetadata").cloned().unwrap_or(json!({}));
    let release = item.get("_release").cloned().unwrap_or(json!({}));
    let clean_title = CLEAN_TITLE.replace_all(&title, "").to_string();
    out.insert("movietitle".into(), json!(title));
    out.insert("moviecleantitle".into(), json!(clean_title));
    out.insert("releaseyear".into(), json!(year));
    out.insert("seriestitle".into(), json!(title));
    out.insert("seriescleantitle".into(), json!(clean_title));
    out.insert("seriesyear".into(), json!(year));
    out.insert(
        "seriestitleyear".into(),
        json!(if year.is_empty() { title.clone() } else { format!("{title} ({year})") }),
    );
    out.insert("episodetitle".into(), json!(unit.get("name").cloned().unwrap_or(json!(""))));
    for field in ["season", "episode", "absolute", "episodeEnd", "absoluteEnd"] {
        let key = if field == "episodeEnd" {
            "episodeend".to_string()
        } else if field == "absoluteEnd" {
            "absoluteend".to_string()
        } else {
            field.to_string()
        };
        out.insert(key, unit.get(field).cloned().unwrap_or(Value::Null));
    }
    let imdb_raw = item
        .get("imdbId")
        .filter(|v| !v.is_null())
        .or_else(|| item.get("imdb_id"))
        .map(|v| text_value(Some(v)))
        .unwrap_or_default();
    let tmdb_raw = if item.get("provider").and_then(Value::as_str) == Some("tmdb") {
        text_value(item.get("providerId"))
    } else {
        text_value(item.get("tmdbId"))
    };
    let tvdb_raw = text_value(item.get("tvdbId"));
    let valid = |pattern: &Regex, text: &str| if pattern.is_match(text) { text.to_string() } else { String::new() };
    out.insert("imdbid".into(), json!(valid(&IMDB, &imdb_raw)));
    out.insert("tmdbid".into(), json!(valid(&ID, &tmdb_raw)));
    out.insert("tvdbid".into(), json!(valid(&ID, &tvdb_raw)));
    let edition = item.get("editionTags").filter(|v| !v.is_null()).or_else(|| release.get("editionTags"));
    out.insert("editiontags".into(), json!(list_text(edition)));
    let formats = item.get("customFormats").filter(|v| !v.is_null()).or_else(|| release.get("customFormats"));
    out.insert("customformats".into(), json!(list_text(formats)));
    let quality = |key: &str| -> Value {
        release
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| metadata.get("quality"))
            .cloned()
            .unwrap_or(json!(""))
    };
    out.insert("qualityfull".into(), quality("qualityFull"));
    out.insert("qualitytitle".into(), quality("qualityTitle"));
    out.insert("releasegroup".into(), json!(text_value(release.get("releaseGroup"))));
    out.insert("originalfilename".into(), json!(source_stem.unwrap_or("")));
    out.insert("originaltitle".into(), json!(source_stem.unwrap_or("")));
    let air = unit
        .get("airDate")
        .filter(|v| !v.is_null())
        .or_else(|| unit.get("air_date"))
        .and_then(Value::as_str);
    out.insert("airdate".into(), json!(air.and_then(safe_iso_date).unwrap_or_default()));
    for (token_name, field) in [
        ("mediainfovideocodec", "videoCodec"),
        ("mediainfovideobitdepth", "videoBitDepth"),
        ("mediainfoaudiocodec", "audioCodec"),
        ("mediainfoaudiochannels", "audioChannels"),
        ("mediainfoaudiolanguages", "audioLanguages"),
        ("mediainfosubtitlelanguages", "subtitleLanguages"),
        ("mediainfo3d", "threeD"),
    ] {
        out.insert(token_name.into(), json!(text_value(metadata.get(field))));
    }
    let full = ["mediainfovideocodec", "mediainfoaudiocodec", "mediainfoaudiochannels", "mediainfoaudiolanguages"]
        .iter()
        .filter_map(|k| out.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from))
        .collect::<Vec<_>>()
        .join(" ");
    out.insert("mediainfofull".into(), json!(full));
    // Book tokens: read from the item or its naming metadata, accepting
    // strings, arrays and `{name: ...}` objects from provider metadata.
    let pick = |keys: &[&str]| -> String {
        for key in keys {
            let candidate = item
                .get(*key)
                .filter(|value| !value.is_null())
                .or_else(|| metadata.get(*key).filter(|value| !value.is_null()));
            let text = book_text(candidate);
            if !text.is_empty() {
                return text;
            }
        }
        String::new()
    };
    let author = pick(&["author", "authors", "Author", "Authors"]);
    let book_series = pick(&["bookSeries", "series", "Series"]);
    let publisher = pick(&["publisher", "Publisher", "publishers"]);
    out.insert("author".into(), json!(author));
    out.insert("booktitle".into(), json!(title));
    out.insert("bookcleantitle".into(), json!(clean_title));
    out.insert("bookseries".into(), json!(book_series));
    out.insert("publisher".into(), json!(publisher));
    out
}

/// Renders book metadata values from strings, arrays or named objects.
fn book_text(value: Option<&Value>) -> String {
    fn one(value: &Value) -> String {
        match value {
            Value::String(text) => text.trim().to_string(),
            Value::Object(map) => map
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string(),
            Value::Array(items) => items
                .iter()
                .map(one)
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            Value::Null => String::new(),
            other => other.to_string(),
        }
    }
    value.map(one).unwrap_or_default()
}

fn setting<'a>(settings: &'a Value, name: &str) -> &'a str {
    settings.get(name).and_then(Value::as_str).unwrap_or("")
}

pub fn preview(body: Option<&Value>) -> Result<Value, String> {
    let settings = validate(&body.cloned().unwrap_or_else(|| json!({})))?;
    let item = json!({
        "title": "Example Movie", "year": 2010, "kind": "movie", "imdbId": "tt0000001",
        "editionTags": ["Extended Edition"],
        "_namingMetadata": {"quality": "Bluray-1080p", "videoCodec": "AVC", "videoBitDepth": 10,
            "audioCodec": "DTS", "audioChannels": "5.1", "audioLanguages": ["EN", "DE"]}
    });
    let show = json!({"title": "Example Series", "year": 2010, "kind": "tv", "imdbId": "tt0000001",
        "editionTags": ["Extended Edition"],
        "_namingMetadata": {"quality": "Bluray-1080p", "videoCodec": "AVC", "videoBitDepth": 10,
            "audioCodec": "DTS", "audioChannels": "5.1", "audioLanguages": ["EN", "DE"]}});
    let mut paths: Map<String, Value> = Map::new();
    let mut warnings: BTreeSet<String> = BTreeSet::new();
    let mut make = |label: &str, item: &Value, unit: &Value, template: &str| -> Result<(), String> {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("movie");
        let is_movie = kind == "movie";
        let is_book = kind == "book";
        let source = match kind {
            "movie" => "Original.Movie.Release",
            "book" => "Original.Book.Release",
            _ => "Original.Series.Release",
        };
        let data = values(item, unit, Some(source));
        let folder_key = if is_movie {
            "movieFolder"
        } else if is_book {
            "bookFolder"
        } else {
            "seriesFolder"
        };
        let (folder, missing) = render(setting(&settings, folder_key), &data, &settings)?;
        warnings.extend(missing);
        let mut parts = vec![folder];
        if !is_movie && !is_book {
            let season_key = if unit.get("season").and_then(Value::as_i64) == Some(0) { "specialsFolder" } else { "seasonFolder" };
            let (season, missing) = render(setting(&settings, season_key), &data, &settings)?;
            warnings.extend(missing);
            parts.push(season);
        }
        let (mut filename, missing) = render(setting(&settings, template), &data, &settings)?;
        warnings.extend(missing);
        let rename_key = if is_movie {
            "renameMovies"
        } else if is_book {
            "renameBooks"
        } else {
            "renameEpisodes"
        };
        if settings.get(rename_key).and_then(Value::as_bool) != Some(true) {
            filename = clean(source, &settings, 200);
        }
        parts.push(format!("{filename}.{}", if is_book { "epub" } else { "mkv" }));
        paths.insert(label.to_string(), json!(parts.join("/")));
        Ok(())
    };
    make("movie", &item, &json!({}), "movieFile")?;
    make("episode", &show, &json!({"season": 1, "episode": 1, "name": "A new beginning"}), "episodeFile")?;
    make("daily", &show, &json!({"season": 1, "episode": 2, "name": "The daily edition", "airDate": "2026-11-28"}), "dailyFile")?;
    let anime = json!({"title": "Example Series", "year": 2010, "kind": "anime", "imdbId": "tt0000001",
        "editionTags": ["Extended Edition"],
        "_namingMetadata": {"quality": "Bluray-1080p", "videoCodec": "AVC", "videoBitDepth": 10,
            "audioCodec": "DTS", "audioChannels": "5.1", "audioLanguages": ["EN", "DE"]}});
    make("anime", &anime, &json!({"season": 2, "episode": 3, "absolute": 15, "name": "The next chapter"}), "animeFile")?;
    make("special", &show, &json!({"season": 0, "episode": 1, "name": "A special story"}), "episodeFile")?;
    make("multiple", &show, &json!({"season": 1, "episode": 1, "episodeEnd": 3, "name": "A longer story"}), "episodeFile")?;
    let book = json!({"title": "Example Book", "year": 2010, "kind": "book",
        "author": "Example Author", "series": {"name": "Example Series"}, "publisher": "Example Press"});
    make("book", &book, &json!({}), "bookFile")?;
    Ok(json!({
        "paths": paths,
        "missingMetadata": warnings.into_iter().collect::<Vec<_>>(),
        "sampleOnly": true,
        "note": "Examples use fictional metadata. Missing optional metadata is omitted; unsupported tokens are rejected. Enable season-pack searches in the video profile to import verified episode ranges."
    }))
}

pub struct Naming<'a> {
    pub db: &'a Connection,
}

impl<'a> Naming<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, String> {
        db.execute(
            "CREATE TABLE IF NOT EXISTS media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { db })
    }

    pub fn get(&self) -> Result<Value, String> {
        let row: Option<String> = self
            .db
            .query_row("SELECT settings FROM media_naming WHERE id=1", [], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        match row {
            Some(text) => validate(&serde_json::from_str(&text).map_err(|e| e.to_string())?),
            None => Ok(defaults()),
        }
    }

    pub fn save(&self, principal: &User, body: &Value) -> Result<Value, String> {
        if !principal.is_admin {
            return Err("Only administrators can change media naming.".to_string());
        }
        let settings = validate(body)?;
        self.db
            .execute(
                "INSERT INTO media_naming VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
                params![settings.to_string()],
            )
            .map_err(|e| e.to_string())?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values_ok() -> BTreeMap<String, Value> {
        let mut v = BTreeMap::new();
        v.insert("movietitle".into(), json!("Movie"));
        v.insert("releaseyear".into(), json!("2020"));
        v
    }

    #[test]
    fn defaults_validate_and_preview() {
        let settings = validate(&json!({})).unwrap();
        assert_eq!(settings["movieFile"], "{Movie Title} ({Release Year}) {imdb-{ImdbId}} [{Quality Full}]");
        assert!(validate(&json!({"bogus": 1})).is_err());
        assert!(validate(&json!({"renameMovies": "yes"})).is_err());
        assert!(validate(&json!({"colonReplacement": "x"})).is_err());
        assert!(validate(&json!({"movieFile": "{Release Year}"})).is_err());
        assert!(validate(&json!({"movieFile": "a/b {Movie Title}"})).is_err());
        assert!(validate(&json!({"episodeFile": "{Series Title} S{season:00}"})).is_err());
        assert!(validate(&json!({"dailyFile": "{Series TitleYear} - S{season:00}E{episode:00}"})).is_err());
        assert!(validate(&json!({"movieFile": "{Bogus}"})).is_err());
        assert!(validate(&json!({"seasonFolder": "S{season:0000}"})).is_err());
        let preview = preview(None).unwrap();
        assert_eq!(preview["paths"]["movie"], "Example Movie (2010)/Example Movie (2010) {imdb-tt0000001} [Bluray-1080p].mkv");
        assert_eq!(preview["paths"]["episode"], "Example Series (2010)/Season 01/Example Series (2010) - S01E01 - A new beginning.mkv");
        assert_eq!(preview["paths"]["multiple"], "Example Series (2010)/Season 01/Example Series (2010) - S01E01-E03 - A longer story.mkv");
        assert_eq!(preview["paths"]["daily"], "Example Series (2010)/Season 01/Example Series (2010) - 2026-11-28 - S01E02 - The daily edition.mkv");
    }

    #[test]
    fn clean_and_render_rules() {
        let options = defaults();
        assert_eq!(clean("  A: B  ", &options, 200), "A - B");
        assert_eq!(clean("CON", &options, 200), "_CON");
        assert_eq!(clean("???", &options, 200), "___");
        assert_eq!(clean("", &options, 200), "Untitled");
        let values = values_ok();
        let (text, missing) = render("{Movie Title} ({Release Year})", &values, &options).unwrap();
        assert_eq!(text, "Movie (2020)");
        assert!(missing.is_empty());
        let (text, missing) = render("{Movie Title} ({Edition Tags})", &values, &options).unwrap();
        assert_eq!(text, "Movie");
        assert_eq!(missing, vec!["Edition Tags"]);
        let (text, _) = render("{Movie Title} [{Release Year}]", &values, &options).unwrap();
        assert_eq!(text, "Movie [2020]");
        // Missing number stays absent and does not error.
        let (text, missing) = render("{Movie Title} - S{season:00}", &values, &options).unwrap();
        assert_eq!(text, "Movie - S");
        assert_eq!(missing, vec!["season"]);
    }

    #[test]
    fn book_tokens_render_author_series_and_publisher() {
        let settings = validate(&json!({})).unwrap();
        let options = defaults();
        let item = json!({
            "title": "The Example: A Novel", "year": 2021, "kind": "book",
            "author": "Ada Writer", "series": {"name": "Example Saga"}, "publisher": "Example Press"
        });
        let data = values(&item, &json!({}), None);
        let (text, missing) = render("{Author} - {Book Series} - {Book Title} ({Release Year})", &data, &options).unwrap();
        assert_eq!(text, "Ada Writer - Example Saga - The Example - A Novel (2021)");
        assert!(missing.is_empty());
        let (text, _) = render("{Publisher}", &data, &options).unwrap();
        assert_eq!(text, "Example Press");
        assert_eq!(settings["bookFile"], "{Author} - {Book Title} ({Release Year})");
        assert_eq!(settings["extraFileExtensions"], json!([]));
        assert_eq!(
            validate(&json!({"extraFileExtensions": [".SRT", "nfo", "srt"]})).unwrap()["extraFileExtensions"],
            json!(["srt", "nfo"])
        );
        assert_eq!(
            validate(&json!({"extraFileExtensions": "srt, .ASS"})).unwrap()["extraFileExtensions"],
            json!(["srt", "ass"])
        );
        assert!(validate(&json!({"extraFileExtensions": "../evil"})).is_err());
        assert!(validate(&json!({"bookFile": "{Release Year}"})).is_err());
        let preview = preview(None).unwrap();
        assert_eq!(preview["paths"]["book"], "Example Author - Example Series/Example Author - Example Book (2010).epub");
    }

    #[test]
    fn evaluated_release_populates_group_custom_formats_and_edition_tokens() {
        let options = defaults();
        let item = json!({
            "title": "Example Movie", "year": 2020, "kind": "movie",
            "_release": {
                "releaseGroup": "FLUX",
                "editionTags": ["Extended Edition"],
                "customFormats": [{"name": "WEB Tier 01", "score": 500}, {"name": "HDR", "score": 10}]
            }
        });
        let data = values(&item, &json!({}), None);
        let (text, missing) = render(
            "{Movie Title} [{Release Group}] [{Custom Formats}] [{Edition Tags}]",
            &data,
            &options,
        )
        .unwrap();
        assert_eq!(text, "Example Movie [FLUX] [WEB Tier 01 HDR] [Extended Edition]");
        assert!(missing.is_empty());
        // Evaluated names arrive as objects; plain string lists also render.
        let plain = values(
            &json!({"title": "Example Movie", "year": 2020, "kind": "movie",
                "_release": {"customFormats": ["x265"], "editionTags": "Extended Edition"}}),
            &json!({}),
            None,
        );
        let (text, _) = render("[{Custom Formats}] [{Edition Tags}]", &plain, &options).unwrap();
        assert_eq!(text, "[x265] [Extended Edition]");
    }
}
