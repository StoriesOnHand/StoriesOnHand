//! Read-only reader formats and public-web compatibility helpers.
//!
//! Ports the pure/bounded portions of `opds.py`, `cbl_shelf.py`,
//! `comic_pages.py`, `comic_reader.py`, `pdf_reader.py`, `help_pages.py`, and
//! `public_imports.py`. Network transfer and image transcoding remain adapter
//! concerns; this module never writes reader source files or performs network I/O.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path};
use std::sync::Mutex;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

pub const MAX_CBL_UPLOAD: usize = 32 * 1024;
pub const MAX_CBL_ENTRIES: usize = 200;
pub const MAX_PAGE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_COMIC_PAGES: usize = 2500;
pub const MAX_PDF_BYTES: u64 = 48 * 1024 * 1024;
pub const OPDS_FEED_TYPE: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";

#[derive(Debug, Clone, PartialEq)]
pub enum ReaderFormatError {
    Invalid(String),
    NotFound(String),
    Unprocessable(String),
    RateLimited(String),
    Internal(String),
}
impl ReaderFormatError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::NotFound(_) => 404,
            Self::Unprocessable(_) => 422,
            Self::RateLimited(_) => 429,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::NotFound(v)
            | Self::Unprocessable(v)
            | Self::RateLimited(v)
            | Self::Internal(v) => v,
        }
    }
}
fn invalid(v: &str) -> ReaderFormatError {
    ReaderFormatError::Invalid(v.into())
}
fn unreadable(v: &str) -> ReaderFormatError {
    ReaderFormatError::Unprocessable(v.into())
}
fn internal(e: impl std::fmt::Display) -> ReaderFormatError {
    ReaderFormatError::Internal(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CblEntry {
    pub series: String,
    pub issue: String,
    pub volume: String,
    pub start_year: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CblList {
    pub name: String,
    pub entries: Vec<CblEntry>,
}
fn label(value: Option<&str>, limit: usize) -> String {
    value
        .filter(|v| v.chars().all(|c| !c.is_control()))
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(limit)
        .collect()
}
fn year(value: &Value) -> String {
    let s = match value {
        Value::String(v) => v.trim().to_string(),
        Value::Number(v) if v.is_i64() || v.is_u64() => v.to_string(),
        _ => String::new(),
    };
    if Regex::new(r"^[12][0-9]{3}$").unwrap().is_match(&s) {
        s
    } else {
        String::new()
    }
}
pub fn parse_cbl(value: &str) -> Result<CblList, ReaderFormatError> {
    if value.trim().is_empty() || value.len() > MAX_CBL_UPLOAD {
        return Err(invalid("Choose a CBL reading list under 32 KB."));
    }
    let clean = value.trim_start_matches(['\u{feff}', ' ', '\r', '\n', '\t']);
    let (name, rows) = if clean.starts_with('{') {
        let data: Value = serde_json::from_str(value.trim_start_matches('\u{feff}'))
            .map_err(|_| invalid("This CBL is not readable or contains unsupported markup."))?;
        let details = data
            .get("listDetails")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("Choose a CBL reading list JSON file."))?;
        let issues = data
            .get("issueList")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("Choose a CBL reading list JSON file."))?;
        let rows: Vec<CblEntry> = issues
            .iter()
            .take(MAX_CBL_ENTRIES + 1)
            .map(|r| CblEntry {
                series: r
                    .get("seriesName")
                    .and_then(Value::as_str)
                    .filter(|v| v.trim().chars().count() <= 200)
                    .map(|v| label(Some(v), 200))
                    .unwrap_or_default(),
                issue: label(r.get("issueNumber").and_then(Value::as_str), 32),
                volume: String::new(),
                start_year: year(r.get("seriesStartYear").unwrap_or(&Value::Null)),
            })
            .collect();
        (
            label(details.get("name").and_then(Value::as_str), 100),
            rows,
        )
    } else {
        if Regex::new(r"(?i)<!\s*(DOCTYPE|ENTITY)")
            .unwrap()
            .is_match(value)
        {
            return Err(invalid(
                "This CBL is not readable or contains unsupported markup.",
            ));
        }
        let doc = roxmltree::Document::parse(value)
            .map_err(|_| invalid("This CBL is not readable or contains unsupported markup."))?;
        let root = doc.root_element();
        if root.tag_name().name() != "ReadingList" {
            return Err(invalid("Choose a CBL ReadingList file."));
        }
        let books = root
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "Books")
            .ok_or_else(|| invalid("Choose a CBL ReadingList file."))?;
        let name = root
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "Name")
            .and_then(|n| n.text());
        let rows = books
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "Book")
            .take(MAX_CBL_ENTRIES + 1)
            .map(|r| CblEntry {
                series: label(
                    r.attribute("Series")
                        .filter(|v| v.trim().chars().count() <= 200),
                    200,
                ),
                issue: label(r.attribute("Number"), 32),
                volume: label(r.attribute("Volume"), 16),
                start_year: String::new(),
            })
            .collect();
        (label(name, 100), rows)
    };
    if !(1..=MAX_CBL_ENTRIES).contains(&rows.len()) {
        return Err(invalid("Choose a CBL list with 1 to 200 issue entries."));
    }
    Ok(CblList {
        name: if name.is_empty() {
            "Imported reading list".into()
        } else {
            name
        },
        entries: rows,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpdsEdition {
    pub edition: String,
    pub extension: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpdsEntry {
    pub identity: i64,
    pub title: String,
    pub authors: Vec<String>,
    pub description: Option<String>,
    pub editions: Vec<OpdsEdition>,
}
pub fn digest(code: &str) -> String {
    format!("{:x}", Sha256::digest(code.as_bytes()))
}
fn xml(v: &str) -> String {
    v.chars()
        .filter(|c| !matches!(*c as u32,0..=8|11|12|14..=31|0xfffe|0xffff))
        .flat_map(|c| match c {
            '&' => "&amp;".chars().collect::<Vec<_>>(),
            '<' => "&lt;".chars().collect(),
            '>' => "&gt;".chars().collect(),
            '\"' => "&quot;".chars().collect(),
            '\'' => "&apos;".chars().collect(),
            _ => vec![c],
        })
        .collect()
}
fn query_page(url: &str, query: &str, after: i64) -> String {
    let mut s = url.to_string();
    let mut pairs = url::form_urlencoded::Serializer::new(String::new());
    if !query.is_empty() {
        pairs.append_pair("q", query);
    }
    if after != 0 {
        pairs.append_pair("after", &after.to_string());
    }
    let q = pairs.finish();
    if !q.is_empty() {
        s.push('?');
        s.push_str(&q);
    }
    s
}
pub fn opds_atom(
    url: &str,
    after: i64,
    next_id: Option<i64>,
    query: &str,
    entries: &[OpdsEntry],
) -> Result<String, ReaderFormatError> {
    let updated = unix_iso();
    let page = query_page(url, query, after);
    let mut out = format!(
        "<?xml version='1.0' encoding='utf-8'?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\"><id>{}</id><title>Stories on Hand reading library</title><updated>{updated}</updated><author><name>Stories on Hand</name></author><link href=\"{}\" rel=\"self\" type=\"{}\"/><link href=\"{}\" rel=\"start\" type=\"{}\"/>",
        xml(&page),
        xml(&page),
        OPDS_FEED_TYPE,
        xml(url),
        OPDS_FEED_TYPE
    );
    if let Some(n) = next_id {
        out.push_str(&format!(
            "<link href=\"{}\" rel=\"next\" type=\"{}\"/>",
            xml(&query_page(url, query, n)),
            OPDS_FEED_TYPE
        ));
    }
    for e in entries {
        out.push_str(&format!(
            "<entry><id>{}/{}</id><title>{}</title><updated>{updated}</updated>",
            xml(url),
            e.identity,
            xml(&e.title)
        ));
        for a in e.authors.iter().take(12) {
            out.push_str(&format!("<author><name>{}</name></author>", xml(a)));
        }
        if let Some(d) = &e.description {
            out.push_str(&format!(
                "<summary type=\"text\">{}</summary>",
                xml(&d.chars().take(2000).collect::<String>())
            ));
        }
        for ed in &e.editions {
            let mime = match ed.extension.as_str() {
                "epub" => "application/epub+zip",
                "cbz" => "application/vnd.comicbook+zip",
                "pdf" => "application/pdf",
                _ => return Err(invalid("Unsupported reading file format.")),
            };
            out.push_str(&format!("<link href=\"{}/{}/{}.{}\" rel=\"http://opds-spec.org/acquisition\" type=\"{}\" title=\"{}\"/>",xml(url),e.identity,xml(&ed.edition),xml(&ed.extension),mime,xml(&ed.extension.to_uppercase())));
        }
        out.push_str("</entry>");
    }
    out.push_str("</feed>");
    Ok(out)
}
fn unix_iso() -> String {
    let sec = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = sec.div_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 }.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += if m <= 2 { 1 } else { 0 };
    let t = sec.rem_euclid(86400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicReaderData {
    pub edition: String,
    pub pages: usize,
}
#[derive(Clone)]
struct ZipRow {
    name: String,
    flags: u16,
    size: u64,
    method: u16,
    compressed_size: usize,
    local_offset: usize,
}
fn u16le(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(p)?, *b.get(p + 1)?]))
}
fn u32le(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(p)?,
        *b.get(p + 1)?,
        *b.get(p + 2)?,
        *b.get(p + 3)?,
    ]))
}
fn zip_rows(path: &Path) -> Result<Vec<ZipRow>, ReaderFormatError> {
    let b = fs::read(path).map_err(internal)?;
    let e = (0..=b.len().saturating_sub(22))
        .rev()
        .find(|&p| b.get(p..p + 4) == Some(b"PK\x05\x06"))
        .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
    let count = u16le(&b, e + 10)
        .ok_or_else(|| unreadable("This reading archive is incomplete."))? as usize;
    let mut p = u32le(&b, e + 16)
        .ok_or_else(|| unreadable("This reading archive is incomplete."))? as usize;
    let mut rows = Vec::new();
    for _ in 0..count {
        if b.get(p..p + 4) != Some(b"PK\x01\x02") {
            return Err(unreadable("This reading archive is inconsistent."));
        }
        let flags = u16le(&b, p + 8).unwrap_or(1);
        let method = u16le(&b, p + 10).unwrap_or(u16::MAX);
        let compressed_size = u32le(&b, p + 20).unwrap_or(u32::MAX) as usize;
        let size = u32le(&b, p + 24).unwrap_or(u32::MAX) as u64;
        let local_offset = u32le(&b, p + 42).unwrap_or(u32::MAX) as usize;
        let nl = u16le(&b, p + 28).unwrap_or(0) as usize;
        let xl = u16le(&b, p + 30).unwrap_or(0) as usize;
        let cl = u16le(&b, p + 32).unwrap_or(0) as usize;
        let name = String::from_utf8(
            b.get(p + 46..p + 46 + nl)
                .ok_or_else(|| unreadable("This reading archive is incomplete."))?
                .to_vec(),
        )
        .map_err(|_| unreadable("This reading archive has unsupported contents."))?;
        rows.push(ZipRow {
            name,
            flags,
            size,
            method,
            compressed_size,
            local_offset,
        });
        p = p
            .checked_add(46 + nl + xl + cl)
            .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
    }
    Ok(rows)
}
fn natural(a: &str, b: &str) -> Ordering {
    let re = Regex::new(r"\d+|\D+").unwrap();
    let aa: Vec<_> = re.find_iter(a).map(|m| m.as_str()).collect();
    let bb: Vec<_> = re.find_iter(b).map(|m| m.as_str()).collect();
    for (x, y) in aa.iter().zip(&bb) {
        let o = if x.bytes().all(|c| c.is_ascii_digit()) && y.bytes().all(|c| c.is_ascii_digit()) {
            x.parse::<u64>()
                .unwrap_or(0)
                .cmp(&y.parse::<u64>().unwrap_or(0))
        } else {
            x.to_lowercase().cmp(&y.to_lowercase())
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    aa.len().cmp(&bb.len())
}
pub fn comic_page_names(path: &Path, edition: &str) -> Result<Vec<String>, ReaderFormatError> {
    let meta = crate::book_reader::validate_file(
        path.parent().unwrap_or(Path::new(".")),
        Path::new(path.file_name().unwrap_or_default()),
        edition,
        crate::book_reader::MAX_BOOK,
    )
    .map_err(|e| match e.status() {
        404 => ReaderFormatError::NotFound(e.message().into()),
        400 => invalid(e.message()),
        _ => unreadable(e.message()),
    })?;
    if meta.content_type != "application/vnd.comicbook+zip" {
        return Err(invalid("Unsupported reading file format."));
    }
    let rows = zip_rows(path)?;
    let mut seen = BTreeSet::new();
    let mut pages = Vec::new();
    for r in rows {
        if !seen.insert(r.name.clone()) {
            return Err(unreadable("This CBZ contains duplicate files."));
        }
        let p = Path::new(&r.name);
        if p.is_absolute()
            || r.name.contains('\\')
            || p.components().any(|c| matches!(c, Component::ParentDir))
        {
            return Err(unreadable("This CBZ contains unsupported paths."));
        }
        let ext = p
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !["jpg","jpeg","png","webp"].contains(&ext.as_str())||r.name.ends_with('/')||p.components().any(|c|matches!(c,Component::Normal(v) if v.to_string_lossy().starts_with('.')||v.to_string_lossy()=="__MACOSX")){continue}
        if r.flags & 1 != 0 || r.size == 0 || r.size > MAX_PAGE_BYTES {
            return Err(unreadable("A CBZ page is protected or too large."));
        }
        pages.push(r.name);
    }
    if !(1..=MAX_COMIC_PAGES).contains(&pages.len()) {
        return Err(unreadable(
            "The CBZ has no supported pages or exceeds the page limit.",
        ));
    }
    pages.sort_by(|a, b| natural(a, b));
    Ok(pages)
}

/// Safely extract one naturally ordered CBZ page with bounded decompression.
pub fn comic_page(
    path: &Path,
    edition: &str,
    number: usize,
) -> Result<(Vec<u8>, &'static str), ReaderFormatError> {
    let names = comic_page_names(path, edition)?;
    let name = names
        .get(number)
        .ok_or_else(|| ReaderFormatError::NotFound("Comic page not found.".into()))?;
    let bytes = fs::read(path).map_err(internal)?;
    let row = zip_rows(path)?
        .into_iter()
        .find(|r| &r.name == name)
        .ok_or_else(|| unreadable("This reading archive is inconsistent."))?;
    let p = row.local_offset;
    if bytes.get(p..p + 4) != Some(b"PK\x03\x04") {
        return Err(unreadable("This reading archive is inconsistent."));
    }
    let nl = u16le(&bytes, p + 26)
        .ok_or_else(|| unreadable("This reading archive is incomplete."))? as usize;
    let xl = u16le(&bytes, p + 28)
        .ok_or_else(|| unreadable("This reading archive is incomplete."))? as usize;
    let start = p
        .checked_add(30 + nl + xl)
        .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
    let data = bytes
        .get(
            start
                ..start
                    .checked_add(row.compressed_size)
                    .ok_or_else(|| unreadable("This reading archive is incomplete."))?,
        )
        .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
    let mut out = Vec::with_capacity(row.size as usize);
    match row.method {
        0 => out.extend_from_slice(data),
        8 => {
            flate2::read::DeflateDecoder::new(data)
                .take(MAX_PAGE_BYTES + 1)
                .read_to_end(&mut out)
                .map_err(internal)?;
        }
        _ => return Err(unreadable("This CBZ uses unsupported compression.")),
    }
    if out.len() as u64 != row.size || out.len() as u64 > MAX_PAGE_BYTES {
        return Err(unreadable("A CBZ page is protected or too large."));
    }
    let mime = match Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => return Err(unreadable("Unsupported comic page format.")),
    };
    Ok((out, mime))
}
pub fn comic_reader_data(path: &Path, edition: &str) -> Result<ComicReaderData, ReaderFormatError> {
    Ok(ComicReaderData {
        edition: edition.into(),
        pages: comic_page_names(path, edition)?.len(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfReaderData {
    pub path: std::path::PathBuf,
    pub size: u64,
    pub edition: String,
    pub content_type: String,
}
pub fn pdf_metadata(path: &Path, edition: &str) -> Result<PdfReaderData, ReaderFormatError> {
    let meta = crate::book_reader::validate_file(
        path.parent().unwrap_or(Path::new(".")),
        Path::new(path.file_name().unwrap_or_default()),
        edition,
        MAX_PDF_BYTES,
    )
    .map_err(|e| match e.status() {
        404 => ReaderFormatError::NotFound(e.message().into()),
        400 => invalid(e.message()),
        _ => unreadable(e.message()),
    })?;
    let head = fs::read(path).map_err(internal)?;
    if head.len() < 5 || &head[..5] != b"%PDF-" {
        return Err(unreadable(
            "This PDF is unsupported or exceeds the preview limit.",
        ));
    }
    Ok(PdfReaderData {
        path: meta.path,
        size: meta.size,
        edition: edition.into(),
        content_type: "application/pdf".into(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpSection {
    pub id: String,
    pub title: String,
    pub text: String,
    pub html: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpGuide {
    pub title: String,
    pub sections: Vec<HelpSection>,
    pub revision: String,
}
fn html_escape(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
}
fn inline(v: &str) -> String {
    let re = Regex::new(r"`([^`]+)`|\*\*([^*]+)\*\*|\[([^\]]+)\]\(([^\s)]+)\)").unwrap();
    let mut out = String::new();
    let mut at = 0;
    for c in re.captures_iter(v) {
        let m = c.get(0).unwrap();
        out.push_str(&html_escape(&v[at..m.start()]));
        if let Some(x) = c.get(1) {
            out.push_str(&format!("<code>{}</code>", html_escape(x.as_str())))
        } else if let Some(x) = c.get(2) {
            out.push_str(&format!("<strong>{}</strong>", html_escape(x.as_str())))
        } else {
            let label = html_escape(c.get(3).unwrap().as_str());
            let u = c.get(4).unwrap().as_str();
            if Regex::new(r"^#[a-z0-9-]+$|^/(?:help|disclaimer|license)(?:/guide\.md)?$")
                .unwrap()
                .is_match(u)
            {
                let target = if u.starts_with('#') {
                    format!("/help{u}")
                } else {
                    u.into()
                };
                out.push_str(&format!("<a href=\"{}\">{label}</a>", html_escape(&target)))
            } else {
                out.push_str(&label)
            }
        }
        at = m.end()
    }
    out.push_str(&html_escape(&v[at..]));
    out
}
fn render_body(v: &str) -> String {
    let mut out = String::new();
    let mut para = Vec::new();
    let mut list: Option<&str> = None;
    let mut code: Option<Vec<&str>> = None;
    fn flush(out: &mut String, para: &mut Vec<&str>, list: &mut Option<&str>) {
        if !para.is_empty() {
            out.push_str(&format!("<p>{}</p>", inline(&para.join(" "))));
            para.clear()
        }
        if let Some(x) = list.take() {
            out.push_str(&format!("</{x}>"))
        }
    }
    for line in v.lines() {
        if line.starts_with("```") {
            if code.is_none() {
                flush(&mut out, &mut para, &mut list);
                code = Some(Vec::new())
            } else {
                out.push_str(&format!(
                    "<pre><code>{}</code></pre>",
                    html_escape(&code.take().unwrap().join("\n"))
                ))
            }
        } else if let Some(c) = code.as_mut() {
            c.push(line)
        } else if line.trim().is_empty() {
            flush(&mut out, &mut para, &mut list)
        } else if let Some(c) = Regex::new(r"^(?:- |\d+\. )(.*)").unwrap().captures(line) {
            let wanted = if line.starts_with("- ") { "ul" } else { "ol" };
            if list != Some(wanted) {
                flush(&mut out, &mut para, &mut list);
                list = Some(wanted);
                out.push_str(&format!("<{wanted}>"))
            }
            out.push_str(&format!("<li>{}</li>", inline(&c[1])))
        } else {
            if list.is_some() {
                flush(&mut out, &mut para, &mut list)
            }
            para.push(line.trim())
        }
    }
    flush(&mut out, &mut para, &mut list);
    if let Some(c) = code {
        out.push_str(&format!(
            "<pre><code>{}</code></pre>",
            html_escape(&c.join("\n"))
        ))
    }
    out
}
fn help_sections(source: &str) -> Result<HelpGuide, ReaderFormatError> {
    if source.len() > 256_000 {
        return Err(unreadable("Packaged help exceeds its size limit"));
    }
    let mut raw: Vec<(String, String)> = Vec::new();
    let mut title: Option<String> = None;
    let mut body = Vec::new();
    for line in source.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some(previous) = title.take() {
                raw.push((previous, body.join("\n").trim().to_string()));
                body.clear();
            }
            title = Some(heading.to_string());
        } else if title.is_some() {
            body.push(line);
        }
    }
    if let Some(previous) = title {
        raw.push((previous, body.join("\n").trim().to_string()));
    }
    let mut ids = BTreeSet::new();
    let mut sections = Vec::new();
    for (title, text) in raw {
        let id = Regex::new(r"[^a-z0-9]+")
            .unwrap()
            .replace_all(&title.to_lowercase(), "-")
            .trim_matches('-')
            .to_string();
        if !ids.insert(id.clone()) {
            return Err(unreadable("Duplicate help heading"));
        }
        let html = render_body(&text);
        sections.push(HelpSection {
            id,
            title,
            html,
            text,
        });
    }
    if !(1..=64).contains(&sections.len()) {
        return Err(unreadable("Invalid packaged help sections"));
    }
    Ok(HelpGuide {
        title: "Stories on Hand help".into(),
        sections,
        revision: digest(&source),
    })
}

pub fn help_guide(path: &Path) -> Result<HelpGuide, ReaderFormatError> {
    let source = fs::read_to_string(path).map_err(internal)?;
    help_sections(&source)
}

/// Render the packaged help Markdown as a complete, responsive documentation page.
///
/// The page keeps the section renderer used by the in-app Help dialog so the
/// standalone /help route and the dialog never drift apart.
pub fn help_page(source: &str) -> Result<String, ReaderFormatError> {
    let guide = help_sections(source)?;
    let mut intro = String::new();
    for line in source.lines() {
        if line.starts_with("## ") {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            continue;
        }
        if !intro.is_empty() {
            intro.push(' ');
        }
        intro.push_str(trimmed);
    }
    let intro_html = if intro.is_empty() {
        String::new()
    } else {
        format!("<p>{}</p>", inline(&intro))
    };
    let mut toc = String::new();
    let mut options = String::new();
    let mut articles = String::new();
    for section in &guide.sections {
        let id = html_escape(&section.id);
        let title = html_escape(&section.title);
        toc.push_str(&format!(
            "<a href=\"#{id}\" data-help-toc=\"{id}\">{title}</a>"
        ));
        options.push_str(&format!("<option value=\"#{id}\">{title}</option>"));
        articles.push_str(&format!(
            "<section class=\"help-article\" id=\"{id}\" data-help-article><h2>{title}</h2>{}</section>",
            section.html
        ));
    }
    Ok(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Help · Stories on Hand</title><link rel=\"stylesheet\" href=\"/help-assets/help.css?v=2\"><script src=\"/help-assets/help-ui.js?v=2\" defer></script></head><body class=\"help-site\"><a class=\"help-skip\" href=\"#help-topics\">Skip to topics</a><header class=\"help-site-header\"><a href=\"/\" class=\"soh-brand-wordmark\">Stories on Hand</a><nav aria-label=\"Stories on Hand\"><a href=\"/\">Open the app</a><a href=\"/disclaimer\">Responsible use</a><a href=\"/license\">License</a></nav></header><main class=\"help-site-main\" id=\"help-topics\"><div class=\"help-intro\"><p class=\"help-eyebrow\">HELP &amp; DOCUMENTATION</p><h1>Help &amp; documentation</h1>{intro_html}<label for=\"help-page-search\">Search these topics</label><input id=\"help-page-search\" type=\"search\" autocomplete=\"off\" placeholder=\"Folders, language, chapters or a request status\"><p class=\"help-status\" id=\"help-page-status\" role=\"status\" aria-live=\"polite\"></p><select class=\"help-page-topics\" data-help-page-topics aria-label=\"Jump to a topic\"><option value=\"\">Jump to a topic…</option>{options}</select></div><div class=\"help-guide-layout\"><nav class=\"help-toc\" aria-label=\"Topics\">{toc}</nav><div class=\"help-articles\"><p class=\"help-status\" id=\"help-page-empty\" hidden>No matching topics. Try folders, language, chapters or a request status.</p>{articles}</div></div></main><footer class=\"help-site-footer\"><span>Stories on Hand help guide. Only access and copy material you are authorized to use.</span><a href=\"/help/guide.md\">Download the guide as Markdown</a><a href=\"/disclaimer\">Responsible use</a><a href=\"/license\">License</a></footer></body></html>"
    ))
}

pub fn allowed_public_url(value: &str, hosts: &[&str]) -> bool {
    let Ok(u) = Url::parse(value) else {
        return false;
    };
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
        || u.port_or_known_default() != Some(443)
    {
        return false;
    }
    let h = u.host_str().unwrap_or("");
    hosts.iter().any(|allowed| {
        h == *allowed
            || allowed
                .strip_prefix("*.")
                .is_some_and(|suffix| h.ends_with(&format!(".{suffix}")) && h != suffix)
    })
}
pub fn import_state_signature(
    engine: &Value,
    db: &Connection,
    catalog_id: i64,
) -> Result<Vec<u8>, ReaderFormatError> {
    let metadata: Option<String> = db
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            [catalog_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let mut tables = BTreeMap::new();
    for name in [
        "library_folder",
        "library_scan_only",
        "media_naming",
        "reading_profile",
    ] {
        let exists = db
            .query_row("SELECT 1 FROM sqlite_master WHERE name=?", [name], |_| {
                Ok(())
            })
            .optional()
            .map_err(internal)?
            .is_some();
        let mut rows = Vec::new();
        if exists {
            let mut stmt = db
                .prepare(&format!("SELECT * FROM {name} ORDER BY 1"))
                .map_err(internal)?;
            let cols = stmt.column_count();
            let mapped = stmt
                .query_map([], |row| {
                    let mut v = Vec::new();
                    for i in 0..cols {
                        let x = row.get_ref(i)?;
                        v.push(match x {
                            rusqlite::types::ValueRef::Null => Value::Null,
                            rusqlite::types::ValueRef::Integer(n) => json!(n),
                            rusqlite::types::ValueRef::Real(n) => json!(n),
                            rusqlite::types::ValueRef::Text(s) => {
                                Value::String(String::from_utf8_lossy(s).into())
                            }
                            rusqlite::types::ValueRef::Blob(b) => {
                                Value::String(format!("{:x}", Sha256::digest(b)))
                            }
                        });
                    }
                    Ok(v)
                })
                .map_err(internal)?;
            for r in mapped {
                rows.push(r.map_err(internal)?);
            }
        }
        tables.insert(name, rows);
    }
    let bytes = serde_json::to_vec(&json!([engine, metadata, tables])).map_err(internal)?;
    Ok(Sha256::digest(bytes).to_vec())
}
#[derive(Default)]
pub struct PublicImportList {
    active: Mutex<BTreeSet<i64>>,
}
impl PublicImportList {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn start(&self, id: i64) -> Result<(), ReaderFormatError> {
        let mut a = self.active.lock().map_err(internal)?;
        if a.contains(&id) {
            return Ok(());
        }
        if a.len() >= 2 {
            return Err(ReaderFormatError::RateLimited(
                "Public downloads are busy; this request will retry.".into(),
            ));
        }
        a.insert(id);
        Ok(())
    }
    pub fn finish(&self, id: i64) {
        if let Ok(mut a) = self.active.lock() {
            a.remove(&id);
        }
    }
    pub fn active(&self) -> Vec<i64> {
        self.active
            .lock()
            .map(|a| a.iter().copied().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn packaged_help_page_renders_markdown_structure() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/HELP.md");
        let source = fs::read_to_string(path).unwrap();
        let page = help_page(&source).unwrap();
        assert!(page.contains("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"));
        assert!(page.contains("<ul><li>"));
        assert!(page.contains("<a href=\"/help#sign-in\">Sign in</a>"));
        assert!(page.contains("data-help-article"));
        assert!(page.contains("id=\"getting-started\""));
        assert!(!page.contains("**"), "raw markdown bold leaked");
        assert!(!page.contains("\n- "), "raw markdown bullets leaked");
        assert!(!page.contains("]("), "raw markdown links leaked");
        assert!(!page.contains("<p>- "), "bullets collapsed into paragraphs");
    }

    #[test]
    fn cbl_json_and_xml_are_bounded() {
        let json_list = parse_cbl(r#"{"listDetails":{"name":" Picks "},"issueList":[{"seriesName":"Saga","issueNumber":"1","seriesStartYear":2012}]}"#).unwrap();
        assert_eq!(json_list.name, "Picks");
        assert_eq!(json_list.entries[0].start_year, "2012");
        let xml = parse_cbl(r#"<ReadingList><Name>List</Name><Books><Book Series="X" Number="2" Volume="2020"/></Books></ReadingList>"#).unwrap();
        assert_eq!(xml.entries[0].volume, "2020");
        assert_eq!(parse_cbl("").unwrap_err().status(), 400);
    }

    #[test]
    fn feed_help_pdf_and_public_helpers_are_compatible() {
        let feed = opds_atom(
            "https://example.test/opds",
            0,
            Some(9),
            "books",
            &[OpdsEntry {
                identity: 4,
                title: "A & B".into(),
                authors: vec!["Writer".into()],
                description: Some("Summary".into()),
                editions: vec![OpdsEdition {
                    edition: "abc".into(),
                    extension: "epub".into(),
                }],
            }],
        )
        .unwrap();
        assert!(feed.contains("A &amp; B"));
        assert!(feed.contains("after=9"));
        let d = tempdir().unwrap();
        let help = d.path().join("HELP.md");
        std::fs::write(&help, "# Help\n\n## Start Here\nUse **bold** and `code`.\n").unwrap();
        let guide = help_guide(&help).unwrap();
        assert_eq!(guide.sections[0].id, "start-here");
        assert!(guide.sections[0].html.contains("<strong>bold</strong>"));
        let pdf = d.path().join("a.pdf");
        std::fs::write(&pdf, b"%PDF-fixture").unwrap();
        let edition = crate::book_reader::edition_key(&pdf).unwrap();
        assert_eq!(pdf_metadata(&pdf, &edition).unwrap().size, 12);
        assert!(allowed_public_url(
            "https://cdn.example.test/a",
            &["*.example.test"]
        ));
        assert!(!allowed_public_url(
            "https://example.test/a",
            &["*.example.test"]
        ));
    }

    #[test]
    fn comic_pages_are_naturally_ordered_and_public_list_is_bounded() {
        let d = tempdir().unwrap();
        let p = d.path().join("a.cbz");
        write_zip(
            &p,
            &[
                ("10.jpg", b"x"),
                ("2.jpg", b"x"),
                (".hidden/1.jpg", b"x"),
                ("ComicInfo.xml", b"<x/>"),
            ],
        );
        let edition = crate::book_reader::edition_key(&p).unwrap();
        assert_eq!(
            comic_page_names(&p, &edition).unwrap(),
            vec!["2.jpg", "10.jpg"]
        );
        let data = comic_reader_data(&p, &edition).unwrap();
        assert_eq!(data.pages, 2);
        let imports = PublicImportList::new();
        imports.start(1).unwrap();
        imports.start(1).unwrap();
        imports.start(2).unwrap();
        assert_eq!(imports.start(3).unwrap_err().status(), 429);
        imports.finish(1);
        assert_eq!(imports.active(), vec![2]);
    }

    #[test]
    fn import_signature_tracks_sqlite_routing_state() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,metadata TEXT);INSERT INTO catalog VALUES(1,'{}');CREATE TABLE library_folder(id INTEGER PRIMARY KEY,path TEXT);INSERT INTO library_folder VALUES(1,'/books');").unwrap();
        let a = import_state_signature(&json!({"mode":"x"}), &db, 1).unwrap();
        db.execute("UPDATE library_folder SET path='/new'", [])
            .unwrap();
        let b = import_state_signature(&json!({"mode":"x"}), &db, 1).unwrap();
        assert_ne!(a, b);
    }

    fn write_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let off = out.len() as u32;
            out.extend(b"PK\x03\x04");
            out.extend(20u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend([0; 4]);
            out.extend(0u32.to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(*data);
            central.extend(b"PK\x01\x02");
            central.extend(20u16.to_le_bytes());
            central.extend(20u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend([0; 4]);
            central.extend(0u32.to_le_bytes());
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0; 12]);
            central.extend(off.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&central);
        out.extend(b"PK\x05\x06");
        out.extend([0; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        std::fs::File::create(path)
            .unwrap()
            .write_all(&out)
            .unwrap();
    }
}
