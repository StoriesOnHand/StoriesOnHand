//! Embedded ebook metadata write-back.
//!
//! EPUB files are updated in place after a copy-on-write backup. The package
//! document (`content.opf`) inside the archive is refreshed with current
//! catalog metadata, an optional cover image can be embedded, and an external
//! OPF sidecar can be generated alongside the book. Existing files edited by
//! hand are never replaced.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use regex::Regex;
use serde_json::{Value, json};

use crate::sidecars::{TEXT_MARKER, write_generated_text, xml_escape};

struct Entry {
    name: String,
    data: Vec<u8>,
    deflate: bool,
}

struct Archive {
    entries: Vec<Entry>,
}

impl Archive {
    fn read(bytes: &[u8]) -> Result<Archive, String> {
        let eocd = find_eocd(bytes).ok_or_else(|| "The EPUB archive has no central directory.".to_string())?;
        let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
        let directory_offset = u32::from_le_bytes([
            bytes[eocd + 16],
            bytes[eocd + 17],
            bytes[eocd + 18],
            bytes[eocd + 19],
        ]) as usize;
        if directory_offset >= bytes.len() {
            return Err("The EPUB central directory offset is invalid.".into());
        }
        let mut cursor = directory_offset;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if cursor + 46 > bytes.len() || &bytes[cursor..cursor + 4] != b"PK\x01\x02" {
                return Err("The EPUB central directory entry is invalid.".into());
            }
            let method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
            let compressed = u32::from_le_bytes([
                bytes[cursor + 20],
                bytes[cursor + 21],
                bytes[cursor + 22],
                bytes[cursor + 23],
            ]) as usize;
            let uncompressed = u32::from_le_bytes([
                bytes[cursor + 24],
                bytes[cursor + 25],
                bytes[cursor + 26],
                bytes[cursor + 27],
            ]) as usize;
            let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
            let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
            let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
            let local_offset = u32::from_le_bytes([
                bytes[cursor + 42],
                bytes[cursor + 43],
                bytes[cursor + 44],
                bytes[cursor + 45],
            ]) as usize;
            if cursor + 46 + name_len > bytes.len() || local_offset + 30 > bytes.len() {
                return Err("The EPUB entry metadata is truncated.".into());
            }
            let name = String::from_utf8_lossy(&bytes[cursor + 46..cursor + 46 + name_len]).to_string();
            cursor += 46 + name_len + extra_len + comment_len;
            if local_offset + 30 > bytes.len() || &bytes[local_offset..local_offset + 4] != b"PK\x03\x04" {
                return Err("The EPUB local header is invalid.".into());
            }
            let local_name = u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
            let local_extra = u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
            let start = local_offset + 30 + local_name + local_extra;
            if start + compressed > bytes.len() || uncompressed > 512 * 1024 * 1024 {
                return Err("The EPUB entry data is truncated or too large.".into());
            }
            let raw = &bytes[start..start + compressed];
            let data = match method {
                0 => raw.to_vec(),
                8 => {
                    let mut decoder = DeflateDecoder::new(raw);
                    let mut out = Vec::with_capacity(uncompressed.min(16 * 1024 * 1024));
                    decoder
                        .read_to_end(&mut out)
                        .map_err(|_| "The EPUB entry could not be decompressed.".to_string())?;
                    if out.len() != uncompressed {
                        return Err("The EPUB entry size does not match its directory record.".into());
                    }
                    out
                }
                other => return Err(format!("Unsupported EPUB compression method {other}.")),
            };
            entries.push(Entry {
                name,
                data,
                deflate: method == 8,
            });
        }
        Ok(Archive { entries })
    }

    fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for entry in &self.entries {
            let offset = out.len() as u32;
            let name = entry.name.as_bytes();
            let deflate = entry.deflate || !entry.name.ends_with('/');
            let (method, payload) = if deflate {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder
                    .write_all(&entry.data)
                    .map_err(|error| error.to_string())?;
                (8u16, encoder.finish().map_err(|error| error.to_string())?)
            } else {
                (0u16, entry.data.clone())
            };
            let mut crc = Crc::new();
            crc.update(&entry.data);
            let crc = crc.sum();
            let size = entry.data.len() as u32;
            let compressed = payload.len() as u32;
            out.extend_from_slice(&0x04034b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0x0800u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&compressed.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(&payload);
            central.extend_from_slice(&0x02014b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0x0800u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&compressed.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let directory_offset = out.len() as u32;
        let directory_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x06054b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&directory_size.to_le_bytes());
        out.extend_from_slice(&directory_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        Ok(out)
    }

    fn get(&self, name: &str) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.data.as_slice())
    }

    fn set(&mut self, name: &str, data: Vec<u8>) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.name == name) {
            entry.data = data;
        } else {
            self.entries.push(Entry {
                name: name.to_string(),
                data,
                deflate: true,
            });
        }
    }
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let start = bytes.len().saturating_sub(65_557);
    (start..=bytes.len() - 22)
        .rev()
        .find(|offset| &bytes[*offset..*offset + 4] == b"PK\x05\x06")
}

fn text_items(item: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys {
        match item.get(*key) {
            Some(Value::String(text)) if !text.trim().is_empty() => out.push(text.trim().to_string()),
            Some(Value::Array(values)) => {
                for value in values {
                    if let Some(text) = value.as_str() {
                        let text = text.trim();
                        if !text.is_empty() && !out.iter().any(|existing| existing == text) {
                            out.push(text.to_string());
                        }
                    } else if let Some(number) = value.as_i64() {
                        let text = number.to_string();
                        if !out.iter().any(|existing| existing == &text) {
                            out.push(text);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn first_text(item: &Value, keys: &[&str]) -> String {
    text_items(item, keys).into_iter().next().unwrap_or_default()
}

/// Build the OPF metadata block for a catalog item.
pub fn opf_metadata(item: &Value, cover_id: Option<&str>, original_identifiers: &[String]) -> String {
    let title = first_text(item, &["title", "name"]);
    let title = if title.is_empty() { "Untitled".to_string() } else { title };
    let language = first_text(item, &["language"]).chars().take(2).collect::<String>();
    let language = if language.is_empty() { "en".to_string() } else { language };
    let mut out = String::from(
        "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:opf=\"http://www.idpf.org/2007/opf\">\n",
    );
    out.push_str(&format!("  <dc:title>{}</dc:title>\n", xml_escape(&title)));
    for author in text_items(item, &["authors", "author", "creators"]) {
        out.push_str(&format!("  <dc:creator>{}</dc:creator>\n", xml_escape(&author)));
    }
    out.push_str(&format!("  <dc:language>{}</dc:language>\n", xml_escape(&language)));
    for identifier in original_identifiers {
        if !identifier.is_empty() {
            out.push_str(&format!("  <dc:identifier>{}</dc:identifier>\n", xml_escape(identifier)));
        }
    }
    for isbn in text_items(item, &["isbn"]) {
        if !original_identifiers.iter().any(|existing| existing == &isbn) {
            out.push_str(&format!(
                "  <dc:identifier opf:scheme=\"ISBN\">{}</dc:identifier>\n",
                xml_escape(&isbn)
            ));
        }
    }
    let publisher = first_text(item, &["publisher", "publishers"]);
    if !publisher.is_empty() {
        out.push_str(&format!("  <dc:publisher>{}</dc:publisher>\n", xml_escape(&publisher)));
    }
    let date = first_text(item, &["year", "release_date", "releaseDate"]);
    if !date.is_empty() {
        out.push_str(&format!("  <dc:date>{}</dc:date>\n", xml_escape(&date)));
    }
    let description = first_text(item, &["description", "overview", "summary"]);
    if !description.is_empty() {
        out.push_str(&format!("  <dc:description>{}</dc:description>\n", xml_escape(&description)));
    }
    for subject in text_items(item, &["subjects", "genres"]) {
        out.push_str(&format!("  <dc:subject>{}</dc:subject>\n", xml_escape(&subject)));
    }
    if let Some(cover_id) = cover_id {
        out.push_str(&format!("  <meta name=\"cover\" content=\"{}\"/>\n", xml_escape(cover_id)));
    }
    out.push_str("</metadata>");
    out
}

/// A standalone OPF package document for an external `.opf` sidecar.
pub fn opf_document(item: &Value) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" unique-identifier=\"bookid\">\n");
    out.push_str(&format!("  {}\n", opf_metadata(item, None, &[])));
    out.push_str("  <manifest>\n    <item id=\"bookid\" href=\"content.xhtml\" media-type=\"application/xhtml+xml\"/>\n  </manifest>\n");
    out.push_str("  <spine><itemref idref=\"bookid\"/></spine>\n</package>\n");
    out
}

fn original_identifiers(metadata: &str) -> Vec<String> {
    let Ok(pattern) = Regex::new(r"(?is)<dc:identifier\b[^>]*>\s*([^<]+?)\s*</dc:identifier>") else {
        return Vec::new();
    };
    pattern
        .captures_iter(metadata)
        .filter_map(|capture| capture.get(1).map(|value| value.as_str().trim().to_string()))
        .filter(|value| {
            let trimmed = value.trim();
            !trimmed.is_empty()
                && !((trimmed.len() == 10 || trimmed.len() == 13)
                    && trimmed.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .collect()
}

fn find_opf_path(archive: &Archive) -> Result<String, String> {
    let container = archive
        .get("META-INF/container.xml")
        .ok_or_else(|| "The EPUB has no META-INF/container.xml.".to_string())?;
    let text = String::from_utf8_lossy(container);
    let document = roxmltree::Document::parse(&text)
        .map_err(|_| "The EPUB container document is invalid.".to_string())?;
    for node in document.descendants() {
        if node.is_element() && node.tag_name().name() == "rootfile" {
            if let Some(path) = node.attribute("full-path").filter(|value| !value.is_empty()) {
                return Ok(path.to_string());
            }
        }
    }
    Err("The EPUB container does not name its package document.".into())
}

fn cover_media(cover: &[u8]) -> (&'static str, &'static str) {
    if cover.starts_with(b"\x89PNG") {
        ("image/png", "cover-image.png")
    } else {
        ("image/jpeg", "cover-image.jpg")
    }
}

fn join_entry(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), name)
    }
}

/// Update an EPUB's package metadata, optionally embed a cover, and optionally
/// write an external OPF sidecar. Returns a summary with the backup path.
pub fn write_epub_metadata(
    path: &Path,
    item: &Value,
    cover: Option<&[u8]>,
    write_sidecar: bool,
) -> Result<Value, String> {
    let metadata = fs::metadata(path).map_err(|_| "The selected book file is not available.".to_string())?;
    if !metadata.is_file() {
        return Err("The selected book file is not available.".into());
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_none_or(|value| !value.eq_ignore_ascii_case("epub"))
    {
        return Err("Choose an EPUB file for embedded metadata write-back.".into());
    }
    let original = fs::read(path).map_err(|_| "The selected book file could not be read.".to_string())?;
    let mut archive = Archive::read(&original).map_err(|error| format!("This EPUB could not be read: {error}"))?;
    let opf_path = find_opf_path(&archive)?;
    let opf_text = String::from_utf8_lossy(
        archive
            .get(&opf_path)
            .ok_or_else(|| "The EPUB package document is missing.".to_string())?,
    )
    .to_string();
    let metadata_re = Regex::new(r"(?is)<metadata\b[^>]*>.*?</metadata>").map_err(|error| error.to_string())?;
    let original_block = metadata_re
        .find(&opf_text)
        .map(|found| found.as_str().to_string())
        .unwrap_or_default();
    let identifiers = original_identifiers(&original_block);

    let base = opf_path.rsplit_once('/').map(|(dir, _)| dir.to_string()).unwrap_or_default();
    let opf_name = opf_path.rsplit('/').next().unwrap_or(&opf_path).to_string();

    let mut cover_id = Regex::new(r#"<(?:item|reference)\b[^>]*\bid="([^"]+)"[^>]*properties="[^"]*cover-image[^"]*""#)
        .ok()
        .and_then(|pattern| pattern.captures(&opf_text))
        .and_then(|capture| capture.get(1).map(|value| value.as_str().to_string()));
    let mut added_cover_entry = None;
    if cover.is_some() && cover_id.is_none() {
        cover_id = Some("cover-image".to_string());
        added_cover_entry = Some(true);
    }
    let metadata_block = opf_metadata(item, cover_id.as_deref(), &identifiers);
    let mut updated_opf = if metadata_re.is_match(&opf_text) {
        metadata_re
            .replacen(&opf_text, 1, &metadata_block)
            .to_string()
    } else if let Some(index) = opf_text.find("<manifest") {
        format!("{}\n  {}\n{}", &opf_text[..index], metadata_block, &opf_text[index..])
    } else {
        return Err("The EPUB package document has no metadata or manifest section.".into());
    };

    let mut cover_entry_path = None;
    if let Some(cover) = cover {
        let (media_type, default_href) = cover_media(cover);
        let existing_href = cover_id.as_ref().and_then(|id| {
            let pattern = Regex::new(&format!(
                r#"<item\b[^>]*\bid="{}"[^>]*\bhref="([^"]+)""#,
                regex::escape(id)
            ))
            .ok()?;
            pattern
                .captures(&updated_opf)
                .and_then(|capture| capture.get(1).map(|value| value.as_str().to_string()))
        });
        let href = existing_href.unwrap_or_else(|| default_href.to_string());
        if added_cover_entry == Some(true) {
            let line = format!(
                "    <item id=\"cover-image\" href=\"{}\" media-type=\"{}\" properties=\"cover-image\"/>\n",
                xml_escape(&href),
                media_type
            );
            if let Some(index) = updated_opf.find("</manifest>") {
                updated_opf.insert_str(index, &line);
            } else {
                return Err("The EPUB package document has no manifest section.".into());
            }
        }
        let entry_path = join_entry(&base, &href);
        archive.set(&entry_path, cover.to_vec());
        cover_entry_path = Some(entry_path);
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("book.epub");
    let backup_path = path.with_file_name(format!("{file_name}.bak"));
    let mut changed = false;
    if archive.get(&opf_path) != Some(updated_opf.as_bytes()) {
        archive.set(&opf_path, updated_opf.clone().into_bytes());
        changed = true;
    }
    // The package document must appear at its original path, so only replace
    // the archive when something actually changed.
    if changed {
        let rebuilt = archive.to_bytes()?;
        if !backup_path.exists() {
            fs::write(&backup_path, &original)
                .map_err(|error| format!("Could not back up the book before editing: {error}"))?;
            let _ = fs::File::open(&backup_path).and_then(|file| file.sync_all());
        }
        crate::sidecars::atomic_write(path, &rebuilt)
            .map_err(|error| format!("Could not write the updated EPUB: {error}"))?;
    }
    let backup = backup_path;
    let mut sidecar = Value::Null;
    if write_sidecar {
        let sidecar_path = path.with_extension("opf");
        sidecar = write_generated_text(&sidecar_path, &opf_document(item))?;
    }
    let title = first_text(item, &["title", "name"]);
    Ok(json!({
        "path": path,
        "backup": backup,
        "changed": changed,
        "opfEntry": opf_path,
        "opfName": opf_name,
        "title": title,
        "coverEmbedded": cover.is_some(),
        "coverEntry": cover_entry_path,
        "sidecar": sidecar,
        "marker": TEXT_MARKER
    }))
}

/// Locate the optional Calibre `ebook-meta` executable without invoking a
/// shell or installing any dependency. Returns `None` when it is unavailable.
pub fn find_ebook_meta_tool() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ebook-meta.exe" } else { "ebook-meta" };
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let candidate = directory.join(name);
        let Ok(metadata) = fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(candidate);
    }
    None
}

fn mobi_extension(path: &Path) -> Option<String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)?;
    (extension == "mobi" || extension == "azw3" || extension == "azw").then_some(extension)
}

/// Update MOBI/AZW3 metadata when the optional `ebook-meta` tool is already
/// installed. The tool is run directly (no shell); a `.bak` copy preserves the
/// original bytes whenever the file changes.
pub fn write_mobi_metadata(path: &Path, item: &Value) -> Result<Value, String> {
    let tool = find_ebook_meta_tool();
    write_mobi_metadata_with_tool(path, item, tool.as_deref())
}

/// Same as [`write_mobi_metadata`] but with an explicit optional tool path,
/// which keeps the unavailable/available behavior testable offline.
pub fn write_mobi_metadata_with_tool(
    path: &Path,
    item: &Value,
    tool: Option<&Path>,
) -> Result<Value, String> {
    let metadata = fs::metadata(path).map_err(|_| "The selected book file is not available.".to_string())?;
    if !metadata.is_file() {
        return Err("The selected book file is not available.".into());
    }
    let extension = mobi_extension(path)
        .ok_or_else(|| "Choose a MOBI or AZW3 file for embedded metadata write-back.".to_string())?;
    let Some(tool) = tool else {
        return Err(
            "MOBI/AZW3 metadata write-back needs the optional ebook-meta tool, which is not installed."
                .to_string(),
        );
    };
    if !tool.is_file() {
        return Err("The configured ebook-meta tool is not available.".into());
    }
    let mut args: Vec<String> = Vec::new();
    let mut flag = |name: &str, value: String| {
        if !value.trim().is_empty() {
            args.push(name.to_string());
            args.push(value.trim().to_string());
        }
    };
    flag("--title", first_text(item, &["title", "name"]));
    flag(
        "--authors",
        text_items(item, &["authors", "author", "creators"]).join(" & "),
    );
    flag("--publisher", first_text(item, &["publisher", "publishers"]));
    flag(
        "--comments",
        first_text(item, &["description", "overview", "summary"]),
    );
    flag(
        "--tags",
        text_items(item, &["subjects", "genres", "tags"]).join(" & "),
    );
    flag("--languages", first_text(item, &["language"]));
    flag("--isbn", first_text(item, &["isbn"]));
    if args.is_empty() {
        return Err("This reading item has no metadata to write into the book.".into());
    }
    let original = fs::read(path).map_err(|_| "The selected book file could not be read.".to_string())?;
    let output = std::process::Command::new(tool)
        .arg(path)
        .args(&args)
        .output()
        .map_err(|error| format!("Could not run the ebook-meta tool: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        let detail: String = detail.chars().take(200).collect();
        return Err(if detail.is_empty() {
            format!("The ebook-meta tool could not update the book (status {}).", output.status)
        } else {
            format!("The ebook-meta tool could not update the book: {detail}")
        });
    }
    let updated = fs::read(path).map_err(|_| "The updated book file could not be read.".to_string())?;
    let changed = updated != original;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("book.mobi");
    let backup_path = path.with_file_name(format!("{file_name}.bak"));
    if changed && !backup_path.exists() {
        fs::write(&backup_path, &original)
            .map_err(|error| format!("Could not back up the book before editing: {error}"))?;
    }
    Ok(json!({
        "path": path,
        "backup": backup_path,
        "changed": changed,
        "format": extension,
        "title": first_text(item, &["title", "name"]),
        "tool": tool,
        "sidecar": Value::Null
    }))
}

#[cfg(test)]
pub(crate) fn test_epub_bytes() -> Vec<u8> {
    let entries = vec![
        Entry { name: "mimetype".into(), data: b"application/epub+zip".to_vec(), deflate: false },
        Entry {
            name: "META-INF/container.xml".into(),
            data: br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec(),
            deflate: true,
        },
        Entry {
            name: "OEBPS/content.opf".into(),
            data: br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="bookid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Old Title</dc:title><dc:identifier id="bookid">urn:uuid:1234</dc:identifier></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest><spine><itemref idref="ncx"/></spine></package>"#.to_vec(),
            deflate: true,
        },
        Entry { name: "OEBPS/chapter1.xhtml".into(), data: b"<html><body>Chapter</body></html>".to_vec(), deflate: true },
    ];
    Archive { entries }.to_bytes().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_epub(entries: Vec<Entry>) -> Vec<u8> {
        Archive { entries }.to_bytes().unwrap()
    }

    fn sample() -> Vec<Entry> {
        vec![
            Entry { name: "mimetype".into(), data: b"application/epub+zip".to_vec(), deflate: false },
            Entry {
                name: "META-INF/container.xml".into(),
                data: br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec(),
                deflate: true,
            },
            Entry {
                name: "OEBPS/content.opf".into(),
                data: br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="bookid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Old Title</dc:title><dc:identifier id="bookid">urn:uuid:1234</dc:identifier></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest><spine><itemref idref="ncx"/></spine></package>"#.to_vec(),
                deflate: true,
            },
            Entry { name: "OEBPS/chapter1.xhtml".into(), data: b"<html><body>Chapter</body></html>".to_vec(), deflate: true },
        ]
    }

    #[test]
    fn epub_metadata_write_back_creates_backup_opf_and_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Dune.epub");
        let original = sample_epub(sample());
        fs::write(&path, &original).unwrap();
        let item = json!({
            "kind":"book","title":"Dune","authors":["Frank Herbert"],
            "isbn":"9780441013593","year":1965,"publisher":"Chilton",
            "description":"Desert planet <Arrakis>","subjects":["Science Fiction"],"language":"en"
        });
        let cover = b"\xFF\xD8\xFF\xE0cover-bytes";
        let result = write_epub_metadata(&path, &item, Some(cover), true).unwrap();
        assert_eq!(result["changed"], json!(true), "{result}");
        let backup = Path::new(result["backup"].as_str().unwrap());
        assert!(backup.exists());
        assert_eq!(fs::read(backup).unwrap(), original);
        let updated = fs::read(&path).unwrap();
        assert_ne!(updated, original);
        let archive = Archive::read(&updated).unwrap();
        let opf = String::from_utf8(archive.get("OEBPS/content.opf").unwrap().to_vec()).unwrap();
        assert!(opf.contains("<dc:title>Dune</dc:title>"), "{opf}");
        assert!(opf.contains("<dc:creator>Frank Herbert</dc:creator>"));
        assert!(opf.contains("<dc:identifier opf:scheme=\"ISBN\">9780441013593</dc:identifier>"));
        assert!(opf.contains("urn:uuid:1234"), "original identifier preserved: {opf}");
        assert!(opf.contains("name=\"cover\" content=\"cover-image\""));
        assert_eq!(archive.get("OEBPS/cover-image.jpg").unwrap(), cover);
        assert_eq!(archive.get("OEBPS/chapter1.xhtml").unwrap(), b"<html><body>Chapter</body></html>");
        assert_eq!(archive.get("mimetype").unwrap(), b"application/epub+zip");
        let sidecar = dir.path().join("Dune.opf");
        let opf_sidecar = fs::read_to_string(&sidecar).unwrap();
        assert!(opf_sidecar.contains("Generated by Stories on Hand"));
        assert!(opf_sidecar.contains("<dc:title>Dune</dc:title>"));
        let doc = roxmltree::Document::parse(&opf_sidecar).unwrap();
        let title = doc
            .descendants()
            .find(|node| node.has_tag_name("title"))
            .and_then(|node| node.text())
            .unwrap_or("");
        assert_eq!(title, "Dune");
        // A repeated identical write is a no-op and the backup is untouched.
        let again = write_epub_metadata(&path, &item, Some(cover), true).unwrap();
        assert_eq!(again["changed"], json!(false));
        assert_eq!(fs::read(backup).unwrap(), original);
    }

    #[test]
    fn mobi_write_back_refuses_non_mobi_and_reports_missing_tool() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.mobi");
        fs::write(&path, b"original-mobi").unwrap();
        let item = json!({"kind":"book","title":"Book","authors":["Author"]});
        let error = write_mobi_metadata_with_tool(&path, &item, None).unwrap_err();
        assert!(error.contains("ebook-meta"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"original-mobi");
        let wrong = dir.path().join("Book.txt");
        fs::write(&wrong, b"text").unwrap();
        assert!(write_mobi_metadata_with_tool(&wrong, &item, Some(&path)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn mobi_metadata_uses_available_tool_and_preserves_backup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.azw3");
        fs::write(&path, b"original-azw3").unwrap();
        let tool = dir.path().join("ebook-meta");
        fs::write(
            &tool,
            "#!/bin/sh\nfile=\"$1\"\nshift\nprintf '%s\\n' \"$@\" > \"$file.args\"\nprintf 'updated' >> \"$file\"\n",
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let item = json!({
            "kind":"book","title":"New Title","authors":["Author One","Author Two"],
            "subjects":["Fantasy"],"isbn":"9780441013593"
        });
        let result = write_mobi_metadata_with_tool(&path, &item, Some(&tool)).unwrap();
        assert_eq!(result["changed"], json!(true), "{result}");
        let backup = Path::new(result["backup"].as_str().unwrap());
        assert_eq!(fs::read(backup).unwrap(), b"original-azw3");
        assert_eq!(fs::read(&path).unwrap(), b"original-azw3updated");
        let args = fs::read_to_string(dir.path().join("Book.azw3.args")).unwrap();
        assert!(args.contains("--title\nNew Title"), "{args}");
        assert!(args.contains("--authors\nAuthor One & Author Two"), "{args}");
        assert!(args.contains("--tags\nFantasy"), "{args}");
        // A second identical tool run keeps the original backup.
        let again = write_mobi_metadata_with_tool(&path, &item, Some(&tool)).unwrap();
        assert_eq!(again["changed"], json!(true));
        assert_eq!(fs::read(backup).unwrap(), b"original-azw3");
    }

    #[test]
    fn epub_write_back_refuses_hand_edited_opf_sidecar_and_non_epub() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.epub");
        fs::write(&path, sample_epub(sample())).unwrap();
        let sidecar = dir.path().join("Book.opf");
        fs::write(&sidecar, "<package>hand edited</package>").unwrap();
        let item = json!({"kind":"book","title":"Book"});
        let error = write_epub_metadata(&path, &item, None, true).unwrap_err();
        assert!(error.contains("Refusing to overwrite"), "{error}");
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "<package>hand edited</package>");
        let other = dir.path().join("notes.txt");
        fs::write(&other, "x").unwrap();
        assert!(write_epub_metadata(&other, &item, None, false).is_err());
    }
}
