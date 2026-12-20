//! Bounded EPUB reader, edition validation, and per-edition progress.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use flate2::read::DeflateDecoder;
use regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const MAX_MEMBERS: usize = 12_000;
pub const MAX_XML: usize = 2 * 1024 * 1024;
pub const MAX_CHAPTER: usize = 4 * 1024 * 1024;
pub const MAX_BOOK: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_SPINE: usize = 2_500;
pub const MAX_IMAGE: usize = 12 * 1024 * 1024;
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS book_position(owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,edition TEXT NOT NULL,chapter INTEGER NOT NULL,offset INTEGER NOT NULL,PRIMARY KEY(owner_id,catalog_id,edition));";

#[derive(Debug, Clone, PartialEq)]
pub enum BookReaderError {
    Invalid(String),
    NotFound(String),
    Unprocessable(String),
    Internal(String),
}
impl BookReaderError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::NotFound(_) => 404,
            Self::Unprocessable(_) => 422,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::NotFound(v) | Self::Unprocessable(v) | Self::Internal(v) => v,
        }
    }
}
fn invalid(s: &str) -> BookReaderError {
    BookReaderError::Invalid(s.into())
}
fn unreadable(s: &str) -> BookReaderError {
    BookReaderError::Unprocessable(s.into())
}
fn internal<E: std::fmt::Display>(e: E) -> BookReaderError {
    BookReaderError::Internal(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub edition: String,
    pub chapter: i64,
    pub offset: i64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentEntry {
    pub chapter: usize,
    pub title: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub chapter: usize,
    pub chapters: usize,
    pub blocks: Vec<Block>,
    pub contents: Vec<ContentEntry>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileMetadata {
    pub path: PathBuf,
    pub size: u64,
    pub edition: String,
    pub content_type: String,
    pub attachment_name: String,
}

fn percent_decode(value: &str) -> Result<String, BookReaderError> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(invalid("Unsupported EPUB path."));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| invalid("Unsupported EPUB path."))?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| invalid("Unsupported EPUB path."))?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| invalid("Unsupported EPUB path."))
}

pub fn member_path(href: &str, base: &str) -> Result<String, BookReaderError> {
    let without_fragment = href.split('#').next().unwrap_or("");
    if without_fragment.contains('?')
        || without_fragment.contains('\0')
        || without_fragment.contains('\\')
        || without_fragment.starts_with('/')
        || Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:")
            .unwrap()
            .is_match(without_fragment)
        || without_fragment.starts_with("//")
    {
        return Err(invalid("Unsupported EPUB path."));
    }
    let decoded = percent_decode(without_fragment)?;
    if decoded.is_empty() {
        return Err(invalid("Unsupported EPUB path."));
    }
    let mut parts: Vec<&str> = base.split('/').filter(|v| !v.is_empty()).collect();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(invalid("Unsupported EPUB path."));
                }
            }
            value => parts.push(value),
        }
    }
    if parts.is_empty() {
        return Err(invalid("Unsupported EPUB path."));
    }
    Ok(parts.join("/"))
}

pub fn asset_id(path: &str) -> String {
    format!("{:x}", Sha256::digest(path.as_bytes()))
}

pub fn edition_key(path: &Path) -> Result<String, BookReaderError> {
    let m = std::fs::metadata(path).map_err(internal)?;
    let mtime_ns = m
        .mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec());
    let value = format!(
        "{}\0{}\0{}\0{}\0{}",
        path.display(),
        m.dev(),
        m.ino(),
        m.size(),
        mtime_ns
    );
    Ok(format!("{:x}", Sha256::digest(value.as_bytes())))
}

fn safe_relative(path: &Path) -> bool {
    !path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_)|Component::CurDir)) && !path.components().any(|c| matches!(c, Component::Normal(v) if v.to_string_lossy().eq_ignore_ascii_case(".storiesonhand-recycle")))
}

pub fn validate_file(
    root: &Path,
    relative: &Path,
    expected: &str,
    max_size: u64,
) -> Result<FileMetadata, BookReaderError> {
    if !safe_relative(relative) {
        return Err(BookReaderError::NotFound(
            "This book is not available.".into(),
        ));
    }
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|_| BookReaderError::NotFound("This book is not available.".into()))?;
    let path = root.join(relative);
    let canonical = std::fs::canonicalize(&path)
        .map_err(|_| BookReaderError::NotFound("This book is not available.".into()))?;
    if !canonical.starts_with(&canonical_root) || canonical != path {
        return Err(BookReaderError::NotFound(
            "This book is not available.".into(),
        ));
    }
    let m = std::fs::metadata(&path).map_err(internal)?;
    if !m.is_file() || m.len() == 0 || m.len() > max_size || edition_key(&path)? != expected {
        return Err(unreadable(
            "This edition has changed. Reopen the book from the library.",
        ));
    }
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (content_type, suffix) = match ext.as_str() {
        "epub" => ("application/epub+zip", "epub"),
        "pdf" => ("application/pdf", "pdf"),
        "cbz" => ("application/vnd.comicbook+zip", "cbz"),
        _ => return Err(invalid("Unsupported reading file format.")),
    };
    Ok(FileMetadata {
        path,
        size: m.len(),
        edition: expected.into(),
        content_type: content_type.into(),
        attachment_name: format!("document.{suffix}"),
    })
}

pub fn positions(
    db: &Connection,
    owner: i64,
    catalog: i64,
) -> Result<Vec<Position>, BookReaderError> {
    db.execute_batch(SCHEMA).map_err(internal)?;
    let mut stmt = db.prepare("SELECT edition,chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? ORDER BY edition").map_err(internal)?;
    stmt.query_map(params![owner, catalog], |r| {
        Ok(Position {
            edition: r.get(0)?,
            chapter: r.get(1)?,
            offset: r.get(2)?,
        })
    })
    .map_err(internal)?
    .collect::<Result<Vec<_>, _>>()
    .map_err(internal)
}

pub fn save_position(
    db: &Connection,
    owner: i64,
    catalog: i64,
    edition: &str,
    chapter: i64,
    offset: i64,
) -> Result<(), BookReaderError> {
    if !Regex::new(r"^[0-9a-f]{64}$|^[A-Za-z0-9._-]{1,128}$")
        .unwrap()
        .is_match(edition)
        || !(0..MAX_SPINE as i64).contains(&chapter)
        || !(0..=10_000).contains(&offset)
    {
        return Err(invalid("Choose a valid reading position."));
    }
    db.execute_batch(SCHEMA).map_err(internal)?;
    db.execute("INSERT INTO book_position(owner_id,catalog_id,edition,chapter,offset) VALUES(?,?,?,?,?) ON CONFLICT(owner_id,catalog_id,edition) DO UPDATE SET chapter=excluded.chapter,offset=excluded.offset", params![owner,catalog,edition,chapter,offset]).map_err(internal)?;
    Ok(())
}

fn u16at(v: &[u8], p: usize) -> Result<u16, BookReaderError> {
    v.get(p..p + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| unreadable("This reading archive is incomplete."))
}
fn u32at(v: &[u8], p: usize) -> Result<u32, BookReaderError> {
    v.get(p..p + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| unreadable("This reading archive is incomplete."))
}
#[derive(Clone)]
struct ZipEntry {
    method: u16,
    flags: u16,
    compressed: usize,
    size: usize,
    local: usize,
}
struct Archive {
    bytes: Vec<u8>,
    entries: HashMap<String, ZipEntry>,
}
impl Archive {
    fn open(path: &Path, expected: &str) -> Result<Self, BookReaderError> {
        let m = std::fs::metadata(path).map_err(internal)?;
        if !m.is_file() || m.len() > MAX_BOOK || edition_key(path)? != expected {
            return Err(unreadable(
                "This edition has changed. Reopen the book from the library.",
            ));
        }
        let mut f = File::open(path).map_err(internal)?;
        let tail_len = (m.len().min(65_557)) as usize;
        f.seek(SeekFrom::End(-(tail_len as i64)))
            .map_err(internal)?;
        let mut tail = vec![0; tail_len];
        f.read_exact(&mut tail).map_err(internal)?;
        let eocd = (0..=tail.len().saturating_sub(22))
            .rev()
            .find(|&i| tail.get(i..i + 4) == Some(b"PK\x05\x06"))
            .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
        let count = u16at(&tail, eocd + 10)? as usize;
        let total = u16at(&tail, eocd + 8)? as usize;
        let central_size = u32at(&tail, eocd + 12)? as usize;
        let central_off = u32at(&tail, eocd + 16)? as usize;
        let comment = u16at(&tail, eocd + 20)? as usize;
        if count != total
            || count > MAX_MEMBERS
            || central_size > 4 * 1024 * 1024
            || eocd + 22 + comment != tail.len()
        {
            return Err(unreadable("This reading archive has unsupported contents."));
        }
        let mut bytes = Vec::with_capacity(m.len() as usize);
        f.seek(SeekFrom::Start(0)).map_err(internal)?;
        f.read_to_end(&mut bytes).map_err(internal)?;
        if central_off.checked_add(central_size) != Some(bytes.len() - tail.len() + eocd) {
            return Err(unreadable("This reading archive has unsupported contents."));
        }
        let mut p = central_off;
        let mut entries = HashMap::new();
        for _ in 0..count {
            if bytes.get(p..p + 4) != Some(b"PK\x01\x02") {
                return Err(unreadable(
                    "This reading archive has inconsistent contents.",
                ));
            }
            let flags = u16at(&bytes, p + 8)?;
            let method = u16at(&bytes, p + 10)?;
            let compressed = u32at(&bytes, p + 20)? as usize;
            let size = u32at(&bytes, p + 24)? as usize;
            let nl = u16at(&bytes, p + 28)? as usize;
            let xl = u16at(&bytes, p + 30)? as usize;
            let cl = u16at(&bytes, p + 32)? as usize;
            let local = u32at(&bytes, p + 42)? as usize;
            let name = String::from_utf8(
                bytes
                    .get(p + 46..p + 46 + nl)
                    .ok_or_else(|| unreadable("This reading archive is incomplete."))?
                    .to_vec(),
            )
            .map_err(|_| unreadable("This reading archive has unsupported contents."))?;
            if entries
                .insert(
                    name,
                    ZipEntry {
                        method,
                        flags,
                        compressed,
                        size,
                        local,
                    },
                )
                .is_some()
            {
                return Err(unreadable("This reading archive has unsupported contents."));
            }
            p = p
                .checked_add(46 + nl + xl + cl)
                .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
        }
        Ok(Self { bytes, entries })
    }
    fn member(&self, name: &str, limit: usize) -> Result<Vec<u8>, BookReaderError> {
        let e = self
            .entries
            .get(name)
            .ok_or_else(|| unreadable("This EPUB does not describe a book."))?;
        if e.size > limit || e.flags & 1 != 0 {
            return Err(unreadable("This EPUB section is protected or too large."));
        }
        let p = e.local;
        if self.bytes.get(p..p + 4) != Some(b"PK\x03\x04") {
            return Err(unreadable("This reading archive is inconsistent."));
        }
        let start =
            p + 30 + u16at(&self.bytes, p + 26)? as usize + u16at(&self.bytes, p + 28)? as usize;
        let raw = self
            .bytes
            .get(start..start + e.compressed)
            .ok_or_else(|| unreadable("This reading archive is incomplete."))?;
        let out = match e.method {
            0 => raw.to_vec(),
            8 => {
                let d = DeflateDecoder::new(raw);
                let mut v = Vec::with_capacity(e.size.min(limit));
                d.take((limit + 1) as u64)
                    .read_to_end(&mut v)
                    .map_err(internal)?;
                v
            }
            _ => {
                return Err(unreadable(
                    "This EPUB section uses unsupported compression.",
                ));
            }
        };
        if out.len() != e.size || out.len() > limit {
            return Err(unreadable("This EPUB section is too large."));
        }
        Ok(out)
    }
    fn text(&self, name: &str, limit: usize) -> Result<String, BookReaderError> {
        let mut b = self.member(name, limit)?;
        if b.starts_with(&[0xef, 0xbb, 0xbf]) {
            b.drain(..3);
        }
        String::from_utf8(b).map_err(|_| unreadable("This EPUB section is not UTF-8."))
    }
}
fn attrs(tag: &str) -> HashMap<String, String> {
    let re = Regex::new(r#"([:\w-]+)\s*=\s*["']([^"']*)["']"#).unwrap();
    re.captures_iter(tag)
        .map(|c| (c[1].to_string(), c[2].to_string()))
        .collect()
}
fn tags<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let re = Regex::new(&format!(
        r"(?is)<(?:[\w-]+:)?{}\b[^>]*>",
        regex::escape(name)
    ))
    .unwrap();
    re.find_iter(text).map(|m| m.as_str()).collect()
}
fn xml_text(text: &str, name: &str) -> String {
    let re = Regex::new(&format!(
        r"(?is)<(?:[\w-]+:)?{}\b[^>]*>(.*?)</(?:[\w-]+:)?{}\s*>",
        regex::escape(name),
        regex::escape(name)
    ))
    .unwrap();
    re.captures(text).map(|c| plain(&c[1])).unwrap_or_default()
}
fn ensure_xml(text: &str) -> Result<(), BookReaderError> {
    if Regex::new(r"(?i)<!\s*(DOCTYPE|ENTITY)")
        .unwrap()
        .is_match(text)
    {
        Err(unreadable("Unsupported EPUB metadata."))
    } else {
        Ok(())
    }
}
struct Index {
    sections: Vec<String>,
    assets: HashMap<String, String>,
    nav: Option<String>,
    ncx: Option<String>,
    opf: String,
    package: String,
}
fn index(a: &Archive) -> Result<Index, BookReaderError> {
    let container = a.text("META-INF/container.xml", MAX_XML)?;
    ensure_xml(&container)?;
    let root = tags(&container, "rootfile")
        .into_iter()
        .next()
        .ok_or_else(|| unreadable("This EPUB does not describe a book."))?;
    let opf = member_path(
        attrs(root)
            .get("full-path")
            .map(String::as_str)
            .unwrap_or(""),
        "",
    )?;
    let package = a.text(&opf, MAX_XML)?;
    ensure_xml(&package)?;
    let base = Path::new(&opf)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("")
        .replace('\\', "/");
    let mut manifest = HashMap::new();
    for t in tags(&package, "item") {
        let x = attrs(t);
        if let Some(id) = x.get("id") {
            manifest.insert(id.clone(), x);
        }
    }
    let mut sections = Vec::new();
    for t in tags(&package, "itemref") {
        let x = attrs(t);
        if x.get("linear").map(String::as_str) == Some("no") {
            continue;
        }
        if let Some(item) = x.get("idref").and_then(|id| manifest.get(id)) {
            if matches!(
                item.get("media-type").map(String::as_str),
                Some("application/xhtml+xml" | "text/html")
            ) {
                sections.push(member_path(
                    item.get("href").map(String::as_str).unwrap_or(""),
                    &base,
                )?);
            }
        }
    }
    if sections.is_empty() || sections.len() > MAX_SPINE {
        return Err(unreadable("This EPUB has no supported reading order."));
    }
    let mut assets = HashMap::new();
    let mut nav = None;
    let mut ncx = None;
    for item in manifest.values() {
        let mime = item.get("media-type").map(String::as_str).unwrap_or("");
        let props = item.get("properties").map(String::as_str).unwrap_or("");
        if let Ok(p) = member_path(item.get("href").map(String::as_str).unwrap_or(""), &base) {
            if ["image/jpeg", "image/png", "image/webp", "image/gif"].contains(&mime) {
                assets.insert(p.clone(), mime.into());
            }
            if props.split_whitespace().any(|v| v == "nav")
                && matches!(mime, "application/xhtml+xml" | "text/html")
            {
                nav = Some(p.clone());
            }
            if mime == "application/x-dtbncx+xml" {
                ncx = Some(p);
            }
        }
    }
    Ok(Index {
        sections,
        assets,
        nav,
        ncx,
        opf,
        package,
    })
}
fn entities(v: &str) -> String {
    v.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}
fn plain(v: &str) -> String {
    let no = Regex::new(r"(?is)<[^>]*>").unwrap().replace_all(v, " ");
    entities(&no)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn chapter_blocks(
    html: &str,
    path: &str,
    assets: &HashMap<String, String>,
) -> Result<Vec<Block>, BookReaderError> {
    let mut omitted = html.to_string();
    for tag in [
        "head", "style", "script", "svg", "math", "iframe", "object", "template", "audio", "video",
        "noscript",
    ] {
        let re = Regex::new(&format!(r"(?is)<{}\b[^>]*>.*?</{}\s*>", tag, tag)).unwrap();
        omitted = re.replace_all(&omitted, "").to_string();
    }
    let token = Regex::new(r"(?is)<[^>]+>|[^<]+").unwrap();
    let heading = Regex::new(r"(?i)^<h[1-6]\b").unwrap();
    let block = Regex::new(r"(?i)^<(p|div|section|li|blockquote|pre|tr|figcaption|figure|ol|ul)\b")
        .unwrap();
    let end =
        Regex::new(r"(?i)^</(h[1-6]|p|div|section|li|blockquote|pre|tr|figcaption|figure|ol|ul)")
            .unwrap();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut kind = "p".to_string();
    let base = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("")
        .replace('\\', "/");
    let flush =
        |out: &mut Vec<Block>, buf: &mut String, kind: &str| -> Result<(), BookReaderError> {
            let text = entities(buf)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !text.is_empty() {
                if out.len() >= 10_000 {
                    return Err(unreadable("This chapter has too many text sections."));
                }
                out.push(Block {
                    kind: kind.into(),
                    text,
                    asset: None,
                });
            }
            buf.clear();
            Ok(())
        };
    for m in token.find_iter(&omitted) {
        let s = m.as_str();
        if s.starts_with('<') {
            let low = s.to_ascii_lowercase();
            if heading.is_match(s) {
                flush(&mut out, &mut buf, &kind)?;
                kind = "heading".into();
            } else if block.is_match(s) {
                flush(&mut out, &mut buf, &kind)?;
                kind = if low.starts_with("<blockquote") {
                    "quote"
                } else if low.starts_with("<figcaption") {
                    "caption"
                } else if low.starts_with("<li") {
                    "ul"
                } else {
                    "p"
                }
                .into();
            } else if end.is_match(s) {
                flush(&mut out, &mut buf, &kind)?;
                kind = "p".into();
            } else if low.starts_with("<br") {
                buf.push('\n');
            } else if low.starts_with("<img") {
                let x = attrs(s);
                let alt = x.get("alt").cloned().unwrap_or_default();
                if let Ok(p) = member_path(x.get("src").map(String::as_str).unwrap_or(""), &base) {
                    if assets.contains_key(&p)
                        && out.iter().filter(|b| b.kind == "image").count() < 48
                    {
                        flush(&mut out, &mut buf, &kind)?;
                        out.push(Block {
                            kind: "image".into(),
                            text: alt.chars().take(500).collect(),
                            asset: Some(asset_id(&p)),
                        });
                    } else {
                        buf.push_str(&alt);
                    }
                }
            }
        } else {
            buf.push_str(s)
        }
    }
    flush(&mut out, &mut buf, &kind)?;
    Ok(out)
}
fn contents(a: &Archive, idx: &Index) -> Vec<ContentEntry> {
    let mut mapped = HashMap::new();
    for (i, p) in idx.sections.iter().enumerate() {
        mapped.entry(p.clone()).or_insert(i);
    }
    for path in [&idx.nav, &idx.ncx].into_iter().flatten() {
        let Ok(text) = a.text(path, MAX_XML) else {
            continue;
        };
        let base = Path::new(path)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or("")
            .replace('\\', "/");
        let re = Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>|<content\b([^>]*)>"#).unwrap();
        let mut titles = BTreeMap::new();
        for c in re.captures_iter(&text).take(MAX_SPINE) {
            let at = attrs(c.get(1).or(c.get(3)).map(|m| m.as_str()).unwrap_or(""));
            let href = at
                .get("href")
                .or(at.get("src"))
                .map(String::as_str)
                .unwrap_or("");
            if let Ok(p) = member_path(href, &base) {
                if let Some(&chapter) = mapped.get(&p) {
                    let title = plain(c.get(2).map(|m| m.as_str()).unwrap_or(""));
                    if !title.is_empty() {
                        titles
                            .entry(chapter)
                            .or_insert(title.chars().take(180).collect());
                    }
                }
            }
        }
        if !titles.is_empty() {
            return titles
                .into_iter()
                .map(|(chapter, title)| ContentEntry { chapter, title })
                .collect();
        }
    }
    Vec::new()
}

pub fn read_chapter(
    path: &Path,
    edition: &str,
    chapter: usize,
) -> Result<Chapter, BookReaderError> {
    let a = Archive::open(path, edition)?;
    let idx = index(&a)?;
    if chapter >= idx.sections.len() {
        return Err(invalid("Choose an available chapter."));
    }
    let html = a.text(&idx.sections[chapter], MAX_CHAPTER)?;
    let blocks = chapter_blocks(&html, &idx.sections[chapter], &idx.assets)?;
    Ok(Chapter {
        chapter,
        chapters: idx.sections.len(),
        blocks,
        contents: contents(&a, &idx),
    })
}
pub fn epub_metadata(path: &Path, edition: &str) -> Result<Value, BookReaderError> {
    let a = Archive::open(path, edition)?;
    let idx = index(&a)?;
    Ok(
        json!({"title":xml_text(&idx.package,"title"),"authors":tags(&idx.package,"creator").into_iter().map(|t|plain(t)).filter(|v|!v.is_empty()).collect::<Vec<_>>(),"language":xml_text(&idx.package,"language"),"chapters":idx.sections.len(),"opf":idx.opf}),
    )
}
pub fn read_asset(
    path: &Path,
    edition: &str,
    identity: &str,
) -> Result<(Vec<u8>, String), BookReaderError> {
    let a = Archive::open(path, edition)?;
    let idx = index(&a)?;
    let name = idx
        .assets
        .keys()
        .find(|p| asset_id(p) == identity)
        .ok_or_else(|| BookReaderError::NotFound("Book image not found.".into()))?;
    Ok((a.member(name, MAX_IMAGE)?, idx.assets[name].clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    fn le16(v: u16) -> [u8; 2] {
        v.to_le_bytes()
    }
    fn le32(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }
    fn zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let off = out.len() as u32;
            out.extend(b"PK\x03\x04");
            out.extend(le16(20));
            out.extend(le16(0));
            out.extend(le16(0));
            out.extend([0; 4]);
            out.extend(le32(0));
            out.extend(le32(data.len() as u32));
            out.extend(le32(data.len() as u32));
            out.extend(le16(name.len() as u16));
            out.extend(le16(0));
            out.extend(name.as_bytes());
            out.extend(*data);
            central.extend(b"PK\x01\x02");
            central.extend(le16(20));
            central.extend(le16(20));
            central.extend(le16(0));
            central.extend(le16(0));
            central.extend([0; 4]);
            central.extend(le32(0));
            central.extend(le32(data.len() as u32));
            central.extend(le32(data.len() as u32));
            central.extend(le16(name.len() as u16));
            central.extend(le16(0));
            central.extend(le16(0));
            central.extend(le16(0));
            central.extend(le16(0));
            central.extend(le32(0));
            central.extend(le32(off));
            central.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&central);
        out.extend(b"PK\x05\x06");
        out.extend([0; 4]);
        out.extend(le16(files.len() as u16));
        out.extend(le16(files.len() as u16));
        out.extend(le32(central.len() as u32));
        out.extend(le32(start));
        out.extend(le16(0));
        std::fs::File::create(path)
            .unwrap()
            .write_all(&out)
            .unwrap();
    }
    fn fixture(path: &Path) {
        zip(path,&[("META-INF/container.xml",br#"<container><rootfiles><rootfile full-path="book/content.opf"/></rootfiles></container>"#),("book/content.opf",br#"<package><metadata><dc:title>Fixture</dc:title><dc:creator>Author</dc:creator></metadata><manifest><item id="one" href="one.xhtml" media-type="application/xhtml+xml"/><item id="two" href="two.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="one"/><itemref idref="two"/></spine></package>"#),("book/one.xhtml",b"<h1>Opening</h1><p>Hello <b>reader</b>.</p>"),("book/two.xhtml",b"<p>Closing</p>")]);
    }
    #[test]
    fn paths_are_bounded() {
        assert_eq!(
            member_path("chapter.xhtml#x", "OPS").unwrap(),
            "OPS/chapter.xhtml"
        );
        assert_eq!(
            member_path("%2e%2e/%2e%2e/secret", "OPS")
                .unwrap_err()
                .status(),
            400
        );
        assert!(member_path("https://example.test/x", "").is_err());
    }
    #[test]
    fn progress_uses_python_schema() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY);CREATE TABLE catalog(id INTEGER PRIMARY KEY);INSERT INTO gather_user VALUES(7);INSERT INTO catalog VALUES(42);").unwrap();
        db.execute_batch(SCHEMA).unwrap();
        save_position(&db, 7, 42, "e", 1, 6250).unwrap();
        save_position(&db, 7, 42, "e", 2, 9).unwrap();
        assert_eq!(
            positions(&db, 7, 42).unwrap(),
            vec![Position {
                edition: "e".into(),
                chapter: 2,
                offset: 9
            }]
        );
        assert_eq!(
            save_position(&db, 7, 42, "e", 0, 10001)
                .unwrap_err()
                .status(),
            400
        );
    }
    #[test]
    fn minimal_epub_is_parsed() {
        let d = tempdir().unwrap();
        let p = d.path().join("fixture.epub");
        fixture(&p);
        let e = edition_key(&p).unwrap();
        let c = read_chapter(&p, &e, 0).unwrap();
        assert_eq!((c.chapter, c.chapters), (0, 2));
        assert_eq!(c.blocks[0].kind, "heading");
        assert!(c.blocks.iter().any(|b| b.text.contains("Hello reader.")));
        assert_eq!(epub_metadata(&p, &e).unwrap()["title"], "Fixture");
    }
    #[test]
    fn file_validation_rejects_escape_and_change() {
        let d = tempdir().unwrap();
        let p = d.path().join("a.epub");
        fixture(&p);
        let e = edition_key(&p).unwrap();
        assert_eq!(
            validate_file(d.path(), Path::new("a.epub"), &e, MAX_BOOK)
                .unwrap()
                .content_type,
            "application/epub+zip"
        );
        assert_eq!(
            validate_file(d.path(), Path::new("../a.epub"), &e, MAX_BOOK)
                .unwrap_err()
                .status(),
            404
        );
    }
    #[test]
    fn metadata_entities_are_forbidden() {
        let d = tempdir().unwrap();
        let p = d.path().join("bad.epub");
        zip(&p, &[("META-INF/container.xml", b"<!DOCTYPE x><x/>")]);
        let e = edition_key(&p).unwrap();
        assert_eq!(read_chapter(&p, &e, 0).unwrap_err().status(), 422);
    }
}
