//! Cardigann-style YAML indexer definitions.
//!
//! Supports the practical definition subset documented in
//! `docs/arr-parity/cardigann.md`: indentation YAML maps/sequences/scalars,
//! optional login, templated search paths, an HTML/JSON result table, field
//! selectors (CSS subset) with the common filters, and download templates.
//! Definitions are dropped in as text on a `kind = "cardigann"` indexer; no
//! code changes are needed for a new definition.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

// ---------------------------------------------------------------------------
// Minimal YAML parser (maps, sequences, quoted/plain scalars, block scalars)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Line {
    indent: usize,
    text: String,
}

pub fn parse_yaml(source: &str) -> Result<Value, String> {
    if source.len() > 400_000 {
        return Err("The Cardigann definition is too large.".into());
    }
    let mut lines = Vec::new();
    for raw in source.replace("\r\n", "\n").split('\n') {
        let without_tabs = raw.replace('\t', "  ");
        let trimmed_end = without_tabs.trim_end();
        let indent = trimmed_end.len() - trimmed_end.trim_start_matches(' ').len();
        let text = trimmed_end.trim_start();
        if text.is_empty() || text.starts_with('#') || text == "---" || text == "..." {
            continue;
        }
        lines.push(Line {
            indent,
            text: text.to_string(),
        });
    }
    if lines.is_empty() {
        return Err("The definition is empty.".into());
    }
    let mut cursor = 0usize;
    let value = parse_block(&lines, &mut cursor, lines[0].indent)?;
    if cursor < lines.len() {
        return Err("The definition has unexpected indentation.".into());
    }
    Ok(value)
}

fn parse_block(lines: &[Line], cursor: &mut usize, indent: usize) -> Result<Value, String> {
    if *cursor >= lines.len() {
        return Ok(Value::Null);
    }
    if lines[*cursor].text.starts_with('-') && lines[*cursor].indent == indent {
        parse_sequence(lines, cursor, indent)
    } else {
        parse_map(lines, cursor, indent)
    }
}

fn parse_sequence(lines: &[Line], cursor: &mut usize, indent: usize) -> Result<Value, String> {
    let mut items = Vec::new();
    while *cursor < lines.len() {
        let line = &lines[*cursor];
        if line.indent < indent || !line.text.starts_with('-') {
            break;
        }
        if line.indent != indent {
            return Err("The definition has inconsistent indentation.".into());
        }
        let rest = line.text[1..].trim_start().to_string();
        let item_indent = line.indent + 2;
        *cursor += 1;
        if rest.is_empty() {
            if *cursor < lines.len() && lines[*cursor].indent > indent {
                items.push(parse_block(lines, cursor, lines[*cursor].indent)?);
            } else {
                items.push(Value::Null);
            }
            continue;
        }
        if let Some((key, raw_value)) = split_key_value(&rest) {
            let mut map = Map::new();
            if raw_value.is_empty() {
                if *cursor < lines.len() && lines[*cursor].indent > indent {
                    map.insert(key, parse_block(lines, cursor, lines[*cursor].indent)?);
                } else {
                    map.insert(key, Value::Null);
                }
            } else {
                map.insert(key, parse_scalar(&raw_value)?);
            }
            // Continuation keys belonging to this sequence item.
            while *cursor < lines.len() && lines[*cursor].indent > indent && !lines[*cursor].text.starts_with('-') {
                let child_indent = lines[*cursor].indent;
                let continuation = parse_map(lines, cursor, child_indent)?;
                if let Value::Object(more) = continuation {
                    for (k, v) in more {
                        map.insert(k, v);
                    }
                }
                if *cursor < lines.len() && lines[*cursor].indent <= indent {
                    break;
                }
            }
            items.push(Value::Object(map));
            let _ = item_indent;
            continue;
        }
        items.push(parse_scalar(&rest)?);
    }
    Ok(Value::Array(items))
}

fn parse_map(lines: &[Line], cursor: &mut usize, indent: usize) -> Result<Value, String> {
    let mut map = Map::new();
    while *cursor < lines.len() {
        let line = &lines[*cursor];
        if line.indent < indent {
            break;
        }
        if line.indent > indent {
            return Err("The definition has unexpected indentation.".into());
        }
        if line.text.starts_with('-') {
            break;
        }
        let Some((key, raw_value)) = split_key_value(&line.text) else {
            return Err(format!("The definition line is missing a ':' near '{}'.", line.text.chars().take(40).collect::<String>()));
        };
        *cursor += 1;
        if raw_value == "|" || raw_value == "|-" || raw_value == ">" || raw_value == ">-" || raw_value == "|+" || raw_value == ">+" {
            let folded = raw_value.starts_with('>');
            let keep_trailing = raw_value.ends_with('+');
            let chomp = raw_value.ends_with('-');
            let mut block_lines: Vec<String> = Vec::new();
            let mut block_indent: Option<usize> = None;
            while *cursor < lines.len() && lines[*cursor].indent > indent {
                let line = &lines[*cursor];
                let base = *block_indent.get_or_insert(line.indent);
                let strip = line.indent.saturating_sub(base);
                let original_start = line.indent + line.text.len().min(0);
                let _ = original_start;
                let mut content = " ".repeat(strip) + &line.text;
                if line.text.is_empty() {
                    content = String::new();
                }
                block_lines.push(content);
                *cursor += 1;
            }
            // Preserve internal blank lines that were stripped from `lines`:
            // block scalars in definitions are typically single-line regexes.
            let mut joined = if folded {
                block_lines.join(" ")
            } else {
                block_lines.join("\n")
            };
            if !chomp && !folded && keep_trailing {
                joined.push('\n');
            }
            map.insert(key, Value::String(joined));
            continue;
        }
        if raw_value.is_empty() {
            if *cursor < lines.len() && (lines[*cursor].indent > indent || (lines[*cursor].indent == indent && lines[*cursor].text.starts_with('-'))) {
                let child = parse_block(lines, cursor, lines[*cursor].indent)?;
                map.insert(key, child);
            } else {
                map.insert(key, Value::Null);
            }
            continue;
        }
        map.insert(key, parse_scalar(&raw_value)?);
    }
    Ok(Value::Object(map))
}

fn split_key_value(text: &str) -> Option<(String, String)> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut depth = 0i32;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'"' | b'\'' => {
                if quote == Some(*byte) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(*byte);
                }
            }
            b'[' | b'{' => {
                if quote.is_none() {
                    depth += 1;
                }
            }
            b']' | b'}' => {
                if quote.is_none() {
                    depth -= 1;
                }
            }
            b':' if quote.is_none() && depth == 0 => {
                let next = bytes.get(index + 1);
                if next.is_none() || next == Some(&b' ') || next == Some(&b'\t') {
                    let key = text[..index].trim().trim_matches('"').trim_matches('\'').to_string();
                    let value = text[index + 1..].trim().to_string();
                    if key.is_empty() {
                        return None;
                    }
                    return Some((key, unquote_comment(&value)));
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_trailing_comment(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'"' | b'\'' => {
                if quote == Some(*byte) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(*byte);
                }
            }
            b'#' if quote.is_none() && (index == 0 || bytes[index - 1] == b' ') => {
                return text[..index].trim_end().to_string();
            }
            _ => {}
        }
    }
    text.trim().to_string()
}

fn unquote_comment(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        // A quoted scalar may still carry a trailing comment after the quote.
        let quote = trimmed.chars().next().unwrap();
        let mut escaped = false;
        for (i, ch) in trimmed.char_indices().skip(1) {
            if ch == quote && !escaped {
                let rest = trimmed[i + ch.len_utf8()..].trim();
                if rest.is_empty() || rest.starts_with('#') {
                    return trimmed[..=i].to_string();
                }
                break;
            }
            escaped = ch == '\\' && !escaped;
            if ch != '\\' {
                escaped = false;
            }
        }
        trimmed.to_string()
    } else {
        strip_trailing_comment(trimmed)
    }
}

fn parse_scalar(raw: &str) -> Result<Value, String> {
    let raw = unquote_comment(raw);
    if raw.is_empty() || raw == "~" || raw == "null" {
        return Ok(Value::Null);
    }
    if raw.starts_with('[') && raw.ends_with(']') {
        let inner = &raw[1..raw.len() - 1];
        let mut items = Vec::new();
        for part in split_flow(inner) {
            let part = part.trim();
            if !part.is_empty() {
                items.push(parse_scalar(part)?);
            }
        }
        return Ok(Value::Array(items));
    }
    if raw.starts_with('{') && raw.ends_with('}') {
        let inner = &raw[1..raw.len() - 1];
        let mut map = Map::new();
        for part in split_flow(inner) {
            if let Some((key, value)) = split_key_value(part.trim()) {
                map.insert(key, if value.is_empty() { Value::Null } else { parse_scalar(&value)? });
            }
        }
        return Ok(Value::Object(map));
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let mut out = String::new();
        let mut chars = raw[1..raw.len() - 1].chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(Value::String(out));
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return Ok(Value::String(raw[1..raw.len() - 1].replace("''", "'")));
    }
    match raw.as_str() {
        "true" | "True" | "yes" => return Ok(Value::Bool(true)),
        "false" | "False" | "no" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if let Ok(number) = raw.parse::<i64>() {
        return Ok(json!(number));
    }
    if let Ok(number) = raw.parse::<f64>() {
        if raw.contains('.') {
            return Ok(json!(number));
        }
    }
    Ok(Value::String(raw))
}

fn split_flow(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    for ch in text.chars() {
        match ch {
            '"' | '\'' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                }
                current.push(ch);
            }
            '[' | '{' => {
                if quote.is_none() {
                    depth += 1;
                }
                current.push(ch);
            }
            ']' | '}' => {
                if quote.is_none() {
                    depth -= 1;
                }
                current.push(ch);
            }
            ',' if quote.is_none() && depth == 0 => {
                parts.push(current.clone());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

// ---------------------------------------------------------------------------
// HTML tree + CSS selector subset
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum HtmlNode {
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
        children: Vec<HtmlNode>,
    },
    Text(String),
}

impl HtmlNode {
    fn tag(&self) -> Option<&str> {
        match self {
            HtmlNode::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        match self {
            HtmlNode::Element { attrs, .. } => attrs
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str()),
            _ => None,
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        match self {
            HtmlNode::Text(value) => out.push_str(value),
            HtmlNode::Element { children, .. } => {
                for child in children {
                    child.collect_text(out);
                }
            }
        }
    }

    fn children_elements(&self) -> Vec<&HtmlNode> {
        match self {
            HtmlNode::Element { children, .. } => {
                children.iter().filter(|child| child.tag().is_some()).collect()
            }
            _ => Vec::new(),
        }
    }

    fn descendants<'a>(&'a self, out: &mut Vec<&'a HtmlNode>) {
        if let HtmlNode::Element { children, .. } = self {
            for child in children {
                if child.tag().is_some() {
                    out.push(child);
                    child.descendants(out);
                }
            }
        }
    }
}

fn decode_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&#038;", "&")
        .replace("&#x2F;", "/")
        .replace("&#47;", "/")
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];
const AUTO_CLOSE_P: &[&str] = &["p", "li", "option", "dt", "dd", "tr", "td", "th"];

fn parse_html(source: &str) -> HtmlNode {
    let chars: Vec<char> = source.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut stack: Vec<(String, Vec<(String, String)>, Vec<HtmlNode>)> = vec![(
        "#root".to_string(),
        Vec::new(),
        Vec::new(),
    )];
    let mut text = String::new();
    let flush = |text: &mut String, stack: &mut Vec<(String, Vec<(String, String)>, Vec<HtmlNode>)>| {
        if !text.is_empty() {
            let decoded = decode_entities(text);
            if let Some(top) = stack.last_mut() {
                top.2.push(HtmlNode::Text(decoded));
            }
            text.clear();
        }
    };
    while i < len {
        if chars[i] == '<' {
            flush(&mut text, &mut stack);
            // Comment / doctype / closing tag / opening tag
            if chars.get(i + 1) == Some(&'!') {
                let mut j = i + 2;
                while j < len && chars[j] != '>' {
                    j += 1;
                }
                i = (j + 1).min(len);
                continue;
            }
            if chars.get(i + 1) == Some(&'/') {
                let mut j = i + 2;
                while j < len && chars[j] != '>' {
                    j += 1;
                }
                let name: String = chars[i + 2..j.min(len)].iter().collect::<String>().trim().to_ascii_lowercase();
                i = (j + 1).min(len);
                if stack.len() > 1 {
                    // Find the nearest matching open tag; pop unclosed tags above it.
                    if let Some(position) = stack.iter().rposition(|(tag, _, _)| *tag == name) {
                        if position > 0 {
                            while stack.len() > position {
                                let (tag, attrs, children) = stack.pop().unwrap();
                                if let Some(top) = stack.last_mut() {
                                    top.2.push(HtmlNode::Element { tag, attrs, children });
                                }
                            }
                        }
                    }
                }
                continue;
            }
            // Opening tag
            let mut j = i + 1;
            let mut tag = String::new();
            while j < len && !chars[j].is_whitespace() && chars[j] != '>' && chars[j] != '/' {
                tag.push(chars[j]);
                j += 1;
            }
            let tag = tag.to_ascii_lowercase();
            if tag.is_empty() {
                text.push('<');
                i += 1;
                continue;
            }
            // attributes
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut self_closing = false;
            loop {
                while j < len && chars[j].is_whitespace() {
                    j += 1;
                }
                if j >= len {
                    break;
                }
                if chars[j] == '>' {
                    j += 1;
                    break;
                }
                if chars[j] == '/' {
                    if chars.get(j + 1) == Some(&'>') {
                        self_closing = true;
                        j += 2;
                        break;
                    }
                    j += 1;
                    continue;
                }
                let mut name = String::new();
                while j < len && !chars[j].is_whitespace() && chars[j] != '=' && chars[j] != '>' && chars[j] != '/' {
                    name.push(chars[j]);
                    j += 1;
                }
                while j < len && chars[j].is_whitespace() {
                    j += 1;
                }
                let mut value = String::new();
                if j < len && chars[j] == '=' {
                    j += 1;
                    while j < len && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if j < len && (chars[j] == '"' || chars[j] == '\'') {
                        let quote = chars[j];
                        j += 1;
                        while j < len && chars[j] != quote {
                            value.push(chars[j]);
                            j += 1;
                        }
                        if j < len {
                            j += 1;
                        }
                    } else {
                        while j < len && !chars[j].is_whitespace() && chars[j] != '>' {
                            value.push(chars[j]);
                            j += 1;
                        }
                    }
                }
                if !name.is_empty() {
                    attrs.push((name.to_ascii_lowercase(), decode_entities(&value)));
                }
            }
            flush(&mut text, &mut stack);
            i = j;
            if tag == "script" || tag == "style" {
                // Skip raw content until the closing tag.
                let closing = format!("</{tag}");
                let rest: String = chars[i..].iter().collect();
                let lower = rest.to_ascii_lowercase();
                if let Some(position) = lower.find(&closing) {
                    i += rest[..position].chars().count();
                }
                continue;
            }
            if !self_closing && !VOID_TAGS.contains(&tag.as_str()) {
                if AUTO_CLOSE_P.contains(&tag.as_str()) {
                    if let Some((top_tag, _, _)) = stack.last() {
                        if (tag == "li" && top_tag == "li")
                            || (tag == "option" && top_tag == "option")
                            || ((tag == "td" || tag == "th") && (top_tag == "td" || top_tag == "th"))
                            || (tag == "tr" && top_tag == "tr")
                        {
                            let (popped_tag, popped_attrs, popped_children) = stack.pop().unwrap();
                            if let Some(top) = stack.last_mut() {
                                top.2.push(HtmlNode::Element {
                                    tag: popped_tag,
                                    attrs: popped_attrs,
                                    children: popped_children,
                                });
                            }
                        }
                    }
                }
                stack.push((tag, attrs, Vec::new()));
            } else {
                let element = HtmlNode::Element {
                    tag,
                    attrs,
                    children: Vec::new(),
                };
                if let Some(top) = stack.last_mut() {
                    top.2.push(element);
                }
            }
            continue;
        }
        // Text (decode `{{`? no).
        text.push(chars[i]);
        i += 1;
    }
    while stack.len() > 1 {
        let (tag, attrs, children) = stack.pop().unwrap();
        if let Some(top) = stack.last_mut() {
            top.2.push(HtmlNode::Element { tag, attrs, children });
        }
    }
    let (_, _, children) = stack.pop().unwrap();
    HtmlNode::Element {
        tag: "#root".into(),
        attrs: Vec::new(),
        children,
    }
}

#[derive(Debug, Clone)]
enum Combinator {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

#[derive(Debug, Clone, Default)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>, Option<String>)>, // name, operator, value
    first_child: bool,
    last_child: bool,
    nth_child: Option<(i64, i64, i64)>, // a, b
    not: Option<Box<Compound>>,
    has: Option<String>,
}

fn parse_compound(text: &str) -> Result<Compound, String> {
    let mut compound = Compound::default();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '*' => i += 1,
            '.' => {
                i += 1;
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
                    i += 1;
                }
                if start == i {
                    return Err("Invalid selector.".into());
                }
                compound.classes.push(chars[start..i].iter().collect());
            }
            '#' => {
                i += 1;
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
                    i += 1;
                }
                compound.id = Some(chars[start..i].iter().collect());
            }
            '[' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != ']' {
                    i += 1;
                }
                let body: String = chars[start..i.min(chars.len())].iter().collect();
                if i < chars.len() {
                    i += 1;
                }
                let (name_part, op, value) = if let Some(pos) = body.find(['^', '$', '*', '=', '~', '|']) {
                    let op_char = body[pos..].chars().next().unwrap();
                    let op_end = if body[pos..].starts_with("^=") || body[pos..].starts_with("$=") || body[pos..].starts_with("*=") || body[pos..].starts_with("~=") || body[pos..].starts_with("|=") {
                        pos + 2
                    } else {
                        pos + 1
                    };
                    let value = body[op_end..].trim().trim_matches('"').trim_matches('\'').to_string();
                    (body[..pos].trim().to_string(), Some(body[pos..op_end].to_string()), Some(value))
                } else {
                    (body.trim().to_string(), None, None)
                };
                compound.attrs.push((name_part.to_ascii_lowercase(), op, value));
            }
            ':' => {
                i += 1;
                let start = i;
                let mut depth = 0;
                while i < chars.len() {
                    if chars[i] == '(' {
                        if depth == 0 {
                            break;
                        }
                        depth += 1;
                    } else if chars[i] == ')' {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    } else if depth == 0 && (chars[i].is_whitespace() || chars[i] == '>' || chars[i] == '+' || chars[i] == '~' || chars[i] == ',') {
                        break;
                    }
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect::<String>().to_ascii_lowercase();
                let mut arg = None;
                if i < chars.len() && chars[i] == '(' {
                    let arg_start = i + 1;
                    let mut depth = 0;
                    while i < chars.len() {
                        if chars[i] == '(' {
                            depth += 1;
                        } else if chars[i] == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        i += 1;
                    }
                    arg = Some(chars[arg_start..i.min(chars.len())].iter().collect::<String>());
                    if i < chars.len() {
                        i += 1;
                    }
                }
                match name.as_str() {
                    "first-child" => compound.first_child = true,
                    "last-child" => compound.last_child = true,
                    "nth-child" => {
                        let raw = arg.unwrap_or_default().trim().to_ascii_lowercase();
                        compound.nth_child = match raw.as_str() {
                            "odd" => Some((2, 1, 0)),
                            "even" => Some((2, 0, 0)),
                            other => {
                                let other = other.split('+').next().unwrap_or(other).trim();
                                if let Ok(n) = other.parse::<i64>() {
                                    Some((0, n, 0))
                                } else if let Some((a, b)) = other.split_once("n+") {
                                    let a = a.trim().parse::<i64>().unwrap_or(1);
                                    let b = b.trim().parse::<i64>().unwrap_or(0);
                                    Some((a, b, 0))
                                } else {
                                    None
                                }
                            }
                        };
                    }
                    "not" => {
                        if let Some(inner) = arg {
                            compound.not = Some(Box::new(parse_compound(inner.trim())?));
                        }
                    }
                    "has" => {
                        compound.has = arg;
                    }
                    "contains" => {
                        // :contains("text") — stored as an attribute-like check.
                        compound.attrs.push((":contains".into(), None, arg));
                    }
                    _ => {}
                }
            }
            ch if ch.is_alphanumeric() || ch == '-' || ch == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
                    i += 1;
                }
                compound.tag = Some(chars[start..i].iter().collect::<String>().to_ascii_lowercase());
            }
            _ => return Err(format!("Unsupported selector near '{}'.", chars[i..].iter().take(12).collect::<String>())),
        }
    }
    Ok(compound)
}

#[derive(Debug, Clone)]
struct SelectorPart {
    combinator: Combinator,
    compound: Compound,
}

fn parse_selector(selector: &str) -> Result<Vec<Vec<SelectorPart>>, String> {
    let mut groups = Vec::new();
    for group in split_flow(selector) {
        let group = group.trim();
        if group.is_empty() {
            continue;
        }
        let chars: Vec<char> = group.chars().collect();
        let mut parts: Vec<SelectorPart> = Vec::new();
        let mut i = 0usize;
        let mut pending: Combinator = Combinator::Descendant;
        while i < chars.len() {
            let mut compound_text = String::new();
            let mut depth = 0;
            let mut bracket = 0;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                } else if ch == '[' {
                    bracket += 1;
                } else if ch == ']' {
                    bracket -= 1;
                }
                if depth == 0 && bracket == 0 && (ch.is_whitespace() || ch == '>' || ch == '+' || ch == '~') {
                    break;
                }
                compound_text.push(ch);
                i += 1;
            }
            if !compound_text.is_empty() {
                parts.push(SelectorPart {
                    combinator: pending,
                    compound: parse_compound(&compound_text)?,
                });
                pending = Combinator::Descendant;
            }
            let mut saw_ws = false;
            while i < chars.len() && chars[i].is_whitespace() {
                saw_ws = true;
                i += 1;
            }
            if i < chars.len() && matches!(chars[i], '>' | '+' | '~') {
                pending = match chars[i] {
                    '>' => Combinator::Child,
                    '+' => Combinator::Adjacent,
                    _ => Combinator::Sibling,
                };
                i += 1;
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
            } else if saw_ws {
                pending = Combinator::Descendant;
            }
        }
        if !parts.is_empty() {
            groups.push(parts);
        }
    }
    Ok(groups)
}

fn matches_compound(node: &HtmlNode, compound: &Compound, position: (usize, usize)) -> bool {
    let Some(tag) = node.tag() else {
        return false;
    };
    if let Some(wanted) = &compound.tag {
        if !tag.eq_ignore_ascii_case(wanted) {
            return false;
        }
    }
    if let Some(id) = &compound.id {
        if node.attr("id") != Some(id.as_str()) {
            return false;
        }
    }
    if !compound.classes.is_empty() {
        let classes = node.attr("class").unwrap_or("");
        let set: Vec<&str> = classes.split_whitespace().collect();
        if !compound.classes.iter().all(|wanted| set.contains(&wanted.as_str())) {
            return false;
        }
    }
    for (name, op, value) in &compound.attrs {
        if name == ":contains" {
            let needle = value.as_deref().unwrap_or("");
            if !node.text().to_ascii_lowercase().contains(&needle.to_ascii_lowercase()) {
                return false;
            }
            continue;
        }
        let Some(actual) = node.attr(name) else {
            return false;
        };
        let wanted = value.as_deref().unwrap_or("");
        match op.as_deref() {
            None => {}
            Some("=") => {
                if actual != wanted {
                    return false;
                }
            }
            Some("^=") => {
                if !actual.starts_with(wanted) {
                    return false;
                }
            }
            Some("$=") => {
                if !actual.ends_with(wanted) {
                    return false;
                }
            }
            Some("*=") => {
                if !actual.contains(wanted) {
                    return false;
                }
            }
            Some("~=") => {
                if !actual.split_whitespace().any(|item| item == wanted) {
                    return false;
                }
            }
            Some("|=") => {
                if actual != wanted && !actual.starts_with(&format!("{wanted}-")) {
                    return false;
                }
            }
            _ => {}
        }
    }
    if compound.first_child && position.0 != 1 {
        return false;
    }
    if compound.last_child && position.0 != position.1 {
        return false;
    }
    if let Some((a, b, _)) = compound.nth_child {
        let n = position.0 as i64;
        if a == 0 {
            if n != b {
                return false;
            }
        } else if (n - b) % a != 0 || (n - b) / a < 0 {
            return false;
        }
    }
    if let Some(not) = &compound.not {
        if matches_compound(node, not, position) {
            return false;
        }
    }
    if let Some(has) = &compound.has {
        let Ok(selector) = parse_selector(has) else {
            return false;
        };
        let mut found = Vec::new();
        node.descendants(&mut found);
        if !found.iter().any(|child| matches_groups(child, &selector, Some(node))) {
            return false;
        }
    }
    true
}

fn node_siblings(node: &HtmlNode, parent: Option<&HtmlNode>) -> (usize, usize) {
    let Some(parent) = parent else {
        return (1, 1);
    };
    let siblings = parent.children_elements();
    let position = siblings
        .iter()
        .position(|candidate| std::ptr::eq(*candidate, node))
        .map(|index| index + 1)
        .unwrap_or(1);
    (position, siblings.len())
}

fn matches_groups(node: &HtmlNode, groups: &[Vec<SelectorPart>], parent: Option<&HtmlNode>) -> bool {
    groups.iter().any(|parts| matches_with_parent(node, parts, parent))
}

/// Used for `:has()` where the full ancestor chain is not available: only a
/// single-part selector is evaluated against the descendant node.
fn matches_with_parent(node: &HtmlNode, parts: &[SelectorPart], parent: Option<&HtmlNode>) -> bool {
    if parts.len() != 1 {
        return false;
    }
    matches_compound(node, &parts[0].compound, node_siblings(node, parent))
}

/// Select descendants of `root` matching `selector`. Supports tag, `.class`,
/// `#id`, attribute predicates, `:first-child`, `:last-child`, `:nth-child`,
/// `:not`, `:has`, `:contains`, descendant and child combinators.
pub fn select<'a>(root: &'a HtmlNode, selector: &str) -> Result<Vec<&'a HtmlNode>, String> {
    let groups = parse_selector(selector)?;
    let mut all = Vec::new();
    root.descendants(&mut all);
    let mut matched: Vec<&'a HtmlNode> = Vec::new();
    for node in all {
        if matches_with_ancestors(node, &groups, root) && !matched.iter().any(|existing| std::ptr::eq(*existing, node)) {
            matched.push(node);
        }
    }
    Ok(matched)
}

fn matches_with_ancestors<'a>(node: &'a HtmlNode, groups: &[Vec<SelectorPart>], root: &'a HtmlNode) -> bool {
    let mut path: Vec<&HtmlNode> = Vec::new();
    if !find_path(root, node, &mut path) {
        return false;
    }
    for parts in groups {
        if backtrack(&path, path.len() - 1, parts, parts.len() - 1) {
            return true;
        }
    }
    false
}

fn find_path<'a>(root: &'a HtmlNode, target: &'a HtmlNode, path: &mut Vec<&'a HtmlNode>) -> bool {
    if std::ptr::eq(root, target) {
        path.push(root);
        return true;
    }
    if let HtmlNode::Element { children, .. } = root {
        path.push(root);
        for child in children {
            if find_path(child, target, path) {
                return true;
            }
        }
        path.pop();
    }
    false
}

fn backtrack(path: &[&HtmlNode], node_index: usize, parts: &[SelectorPart], part_index: usize) -> bool {
    let node = path[node_index];
    let parent = if node_index > 0 { Some(path[node_index - 1]) } else { None };
    let position = node_siblings(node, parent);
    if !matches_compound(node, &parts[part_index].compound, position) {
        return false;
    }
    if part_index == 0 {
        return true;
    }
    match parts[part_index].combinator {
        Combinator::Child => {
            if node_index == 0 {
                return false;
            }
            backtrack(path, node_index - 1, parts, part_index - 1)
        }
        Combinator::Descendant => {
            let mut index = node_index;
            while index > 0 {
                index -= 1;
                if backtrack(path, index, parts, part_index - 1) {
                    return true;
                }
            }
            false
        }
        Combinator::Adjacent => {
            if node_index == 0 {
                return false;
            }
            let parent = path[node_index - 1];
            let siblings = parent.children_elements();
            let current = node_siblings(node, Some(parent)).0;
            if current < 2 {
                return false;
            }
            let previous = siblings[current - 2];
            let mut adjusted: Vec<&HtmlNode> = path.to_vec();
            adjusted[node_index] = previous;
            backtrack(&adjusted, node_index, parts, part_index - 1)
        }
        Combinator::Sibling => {
            if node_index == 0 {
                return false;
            }
            let parent = path[node_index - 1];
            let siblings = parent.children_elements();
            let current = node_siblings(node, Some(parent)).0;
            for position in (1..current).rev() {
                let previous = siblings[position - 1];
                let mut adjusted: Vec<&HtmlNode> = path.to_vec();
                adjusted[node_index] = previous;
                if backtrack(&adjusted, node_index, parts, part_index - 1) {
                    return true;
                }
            }
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Filters and templates
// ---------------------------------------------------------------------------

fn go_template(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = after[..end].trim();
        let key = expr.trim_start_matches('.').trim();
        if let Some(value) = vars.get(key) {
            out.push_str(value);
        } else if let Some(path) = key.strip_prefix("Config.") {
            out.push_str(&vars.get(&format!("Config.{path}")).cloned().unwrap_or_default());
        } else if key == "Keywords" || key == "Categories" || key == "DownloadUri" || key == "Result.Title" {
            out.push_str(&vars.get(key).cloned().unwrap_or_default());
        } else {
            out.push_str(&vars.get(key).cloned().unwrap_or_default());
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn apply_filter(value: Value, filter: &Value) -> Value {
    let Some(name) = filter.get("name").and_then(Value::as_str) else {
        return value;
    };
    let args: Vec<Value> = filter.get("args").and_then(Value::as_array).cloned().unwrap_or_default();
    let text = match value {
        Value::String(v) => v,
        Value::Number(v) => v.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let arg = |index: usize| -> String {
        args.get(index).map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }).unwrap_or_default()
    };
    let result = match name {
        "trim" => text.trim().to_string(),
        "trimPrefix" => text.strip_prefix(&arg(0)).unwrap_or(&text).to_string(),
        "trimSuffix" => text.strip_suffix(&arg(0)).unwrap_or(&text).to_string(),
        "tolower" => text.to_lowercase(),
        "toupper" => text.to_uppercase(),
        "replace" => text.replace(&arg(0), &arg(1)),
        "re_replace" => regex::Regex::new(&arg(0))
            .map(|re| re.replace_all(&text, arg(1).as_str()).to_string())
            .unwrap_or(text),
        "split" => {
            let sep = arg(0);
            let index = args.get(1).and_then(Value::as_i64).unwrap_or(0);
            let parts: Vec<&str> = text.split(&sep).collect();
            let resolved = if index < 0 {
                let from_end = parts.len() as i64 + index;
                if from_end >= 0 { parts[from_end as usize].to_string() } else { String::new() }
            } else {
                parts.get(index as usize).copied().unwrap_or("").to_string()
            };
            resolved
        }
        "prepend" => format!("{}{}", arg(0), text),
        "append" => format!("{}{}", text, arg(0)),
        "urldecode" => url::form_urlencoded::parse(format!("x={}", text.replace('+', "%20")).as_bytes())
            .next()
            .map(|(_, v)| v.to_string())
            .unwrap_or(text),
        "urlencode" => url::form_urlencoded::byte_serialize(text.as_bytes()).collect(),
        "htmldecode" => decode_entities(&text),
        "base64encode" => {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
        }
        "dateparse" | "timeparse" => text,
        "default" => {
            if text.is_empty() { arg(0) } else { text }
        }
        "regexp" => {
            // keep the captured group
            regex::Regex::new(&arg(0))
                .ok()
                .and_then(|re| re.captures(&text))
                .and_then(|caps| caps.get(1).or_else(|| caps.get(0)).map(|m| m.as_str().to_string()))
                .unwrap_or(text)
        }
        _ => text,
    };
    Value::String(result)
}

// ---------------------------------------------------------------------------
// Definition + search
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Definition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub raw: Value,
}

pub fn validate_definition(source: &str) -> Result<Definition, String> {
    let raw = parse_yaml(source)?;
    let id = raw.get("id").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if id.is_empty() || id.len() > 80 || id.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The Cardigann definition needs an id without spaces.".into());
    }
    let name = raw.get("name").and_then(Value::as_str).unwrap_or(&id).trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("The Cardigann definition needs a name of 1–80 characters.".into());
    }
    let description = raw.get("description").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let search = raw.get("search").cloned().unwrap_or(Value::Null);
    let has_paths = search.get("paths").is_some() || search.get("path").is_some() || search.get("path").and_then(Value::as_str).is_some();
    if !has_paths {
        return Err("The Cardigann definition has no search path.".into());
    }
    if let Some(rows) = search.get("rows").and_then(Value::as_str) {
        parse_selector(rows).map_err(|_| "The definition's rows selector is not supported.".to_string())?;
    } else if let Some(selector) = search.pointer("/rows/selector").and_then(Value::as_str) {
        parse_selector(selector).map_err(|_| "The definition's rows selector is not supported.".to_string())?;
    }
    Ok(Definition { id, name, description, raw })
}

pub fn summary(source: &str) -> Result<Value, String> {
    let def = validate_definition(source)?;
    let settings = def.raw.get("settings").and_then(Value::as_array).cloned().unwrap_or_default();
    let fields: Vec<Value> = settings
        .iter()
        .map(|setting| {
            json!({
                "name": setting.get("name").cloned().unwrap_or(Value::Null),
                "label": setting.get("label").cloned().unwrap_or(Value::Null),
                "type": setting.get("type").cloned().unwrap_or(json!("text")),
                "default": setting.get("default").cloned().unwrap_or(Value::Null)
            })
        })
        .collect();
    Ok(json!({
        "id": def.id,
        "name": def.name,
        "description": def.description,
        "type": def.raw.get("type").cloned().unwrap_or(json!("public")),
        "settings": fields,
        "login": def.raw.get("login").is_some()
    }))
}

fn newznab_cat_for(item: &Value) -> &'static str {
    match item.get("kind").and_then(Value::as_str).unwrap_or("") {
        "movie" => "2000",
        "tv" | "anime" => "5000",
        "audiobook" => "3030",
        "book" => "7020",
        _ => "7030",
    }
}

fn parse_size(text: &str) -> i64 {
    let lower = text.trim().to_ascii_lowercase();
    let number: String = lower.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let Ok(value) = number.parse::<f64>() else {
        return lower.parse::<i64>().unwrap_or(0);
    };
    let multiplier = if lower.contains("tb") || lower.contains("tib") {
        1_099_511_627_776.0
    } else if lower.contains("gb") || lower.contains("gib") {
        1_073_741_824.0
    } else if lower.contains("mb") || lower.contains("mib") {
        1_048_576.0
    } else if lower.contains("kb") || lower.contains("kib") {
        1024.0
    } else {
        1.0
    };
    (value * multiplier) as i64
}

fn config_map(indexer: &Value) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    vars.insert(
        "Config.api_key".into(),
        indexer.get("api_key").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    if let Some(object) = indexer.get("config").and_then(Value::as_object) {
        for (key, value) in object {
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            vars.insert(format!("Config.{key}"), text);
        }
    }
    vars
}

/// Run a Cardigann definition search for one item, returning raw result rows
/// normalized to the Prowlarr result shape (same as `native_indexers::search`).
pub fn search(indexer: &Value, item: &Value, unit: &Value) -> Result<Vec<Value>, String> {
    let source = indexer
        .get("definition")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "This Cardigann indexer has no definition.".to_string())?;
    let definition = validate_definition(source)?;
    let raw = &definition.raw;
    let queries = crate::services::search_queries(item, unit).unwrap_or_default();
    let Some(query) = queries.first().cloned() else {
        return Ok(Vec::new());
    };
    let base_url = definition
        .raw
        .get("links")
        .and_then(Value::as_array)
        .and_then(|links| links.first())
        .and_then(Value::as_str)
        .or_else(|| raw.get("url").and_then(Value::as_str))
        .unwrap_or("")
        .trim_end_matches('/')
        .to_string();
    let Some(definition_url) = raw
        .get("links")
        .and_then(Value::as_array)
        .and_then(|links| links.first())
        .and_then(Value::as_str)
        .or_else(|| raw.get("url").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err("The Cardigann definition has no site link.".into());
    };
    let base = definition_url.trim_end_matches('/').to_string();
    let newznab_cat = newznab_cat_for(item);
    let search = raw.get("search").cloned().unwrap_or(Value::Null);

    // Optional login (form GET/POST), capturing cookies for the search call.
    let mut cookie = String::new();
    if let Some(login) = raw.get("login").and_then(Value::as_object) {
        let method = login.get("method").and_then(Value::as_str).unwrap_or("post").to_ascii_lowercase();
        let path = login.get("path").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
        if !path.is_empty() {
            let mut vars = config_map(indexer);
            for (key, value) in login.get("inputs").and_then(Value::as_object).into_iter().flatten() {
                if let Value::String(template) = value {
                    vars.insert(format!("Config.{key}"), go_template(template, &vars));
                }
            }
            let url = format!("{base}{path}");
            let mut pairs: Vec<(String, String)> = Vec::new();
            for key in login.get("inputs").and_then(Value::as_object).into_iter().flatten().map(|(k, _)| k) {
                let value = vars.get(&format!("Config.{key}")).cloned().unwrap_or_default();
                pairs.push((key.clone(), value));
            }
            let request = if method == "get" {
                let query: String = pairs.iter().map(|(k, v)| format!("{}={}", k, crate::native_indexers::encode_value(v))).collect::<Vec<_>>().join("&");
                let url = if query.is_empty() { url } else { format!("{url}?{query}") };
                crate::native_indexers::indexer_agent(indexer, 15)
                    .get(&url)
                    .set("User-Agent", "StoriesOnHand/1.0")
                    .call()
            } else {
                let body: String = pairs.iter().map(|(k, v)| format!("{}={}", k, crate::native_indexers::encode_value(v))).collect::<Vec<_>>().join("&");
                crate::native_indexers::indexer_agent(indexer, 15)
                    .post(&url)
                    .set("User-Agent", "StoriesOnHand/1.0")
                    .set("Content-Type", "application/x-www-form-urlencoded")
                    .send_string(&body)
            };
            let response = request.map_err(|error| format!("Cardigann login failed: {error}"))?;
            if let Some(set_cookie) = response.header("set-cookie") {
                cookie = set_cookie.split(';').next().unwrap_or("").to_string();
            }
            let _ = response.into_string();
        }
    }

    // Collect search paths.
    let mut paths: Vec<(String, String, Option<Vec<String>>, Vec<(String, String)>)> = Vec::new();
    if let Some(list) = search.get("paths").and_then(Value::as_array) {
        for entry in list {
            if let Some(path) = entry.get("path").and_then(Value::as_str) {
                let method = entry.get("method").and_then(Value::as_str).unwrap_or("get").to_ascii_lowercase();
                let categories = entry.get("categories").and_then(Value::as_array).map(|cats| {
                    cats.iter().filter_map(|c| c.as_str().or_else(|| c.as_i64().map(|_| "")).map(str::to_string))
                        .filter(|c| !c.is_empty()).collect::<Vec<_>>()
                });
                let inputs: Vec<(String, String)> = entry
                    .get("inputs")
                    .and_then(Value::as_object)
                    .map(|map| map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                    .unwrap_or_default();
                paths.push((path.to_string(), method, categories, inputs));
            }
        }
    } else if let Some(path) = search.get("path").and_then(Value::as_str) {
        let method = search.get("method").and_then(Value::as_str).unwrap_or("get").to_ascii_lowercase();
        let inputs: Vec<(String, String)> = search
            .get("inputs")
            .and_then(Value::as_object)
            .map(|map| map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
            .unwrap_or_default();
        paths.push((path.to_string(), method, None, inputs));
    }
    if paths.is_empty() {
        return Err("The Cardigann definition has no usable search path.".into());
    }

    let rows_selector = search
        .get("rows")
        .and_then(|rows| rows.get("selector").and_then(Value::as_str).or_else(|| rows.as_str()))
        .unwrap_or("")
        .to_string();
    let fields = search.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    let filters = search.get("rows").and_then(|rows| rows.get("filters")).and_then(Value::as_array).cloned().unwrap_or_default();
    let download_template = raw
        .get("download")
        .and_then(Value::as_str)
        .unwrap_or("{{ .DownloadUri }}")
        .to_string();
    let protocol = if raw.get("type").and_then(Value::as_str) == Some("usenet") { "usenet" } else { "torrent" };

    let mut vars = config_map(indexer);
    vars.insert("Keywords".into(), query.clone());
    // Newznab categories expansion for the query path.
    let category_values: String = match paths.first().and_then(|p| p.2.clone()) {
        Some(categories) if !categories.is_empty() => categories.join(","),
        _ => newznab_cat.to_string(),
    };
    vars.insert("Categories".into(), category_values);

    let mut rows_out: Vec<Value> = Vec::new();
    for (path, method, categories, inputs) in paths {
        if let Some(categories) = &categories {
            if !categories.is_empty() {
                // Path categories may be tracker ids; resolve via categorymappings when present.
                let mappings = raw.get("categorymappings").and_then(Value::as_object);
                let wanted = mappings.map(|map| {
                    map.iter()
                        .filter(|(_, value)| value.as_str().is_some_and(|cat| cat.starts_with(newznab_cat)))
                        .map(|(key, _)| key.clone())
                        .collect::<Vec<_>>()
                });
                let matches = if let Some(wanted) = wanted.filter(|w| !w.is_empty()) {
                    categories.iter().any(|c| wanted.contains(c))
                } else {
                    categories.iter().any(|c| c.starts_with(newznab_cat) || newznab_cat.starts_with(c.trim_end_matches('0')))
                };
                if !matches {
                    continue;
                }
            }
        }
        let url_template = go_template(&path, &vars);
        let mut full = if url_template.starts_with("http://") || url_template.starts_with("https://") {
            url_template
        } else {
            format!("{base}/{}", url_template.trim_start_matches('/'))
        };
        if method != "post" && !inputs.is_empty() {
            let query_string: String = inputs
                .iter()
                .map(|(k, v)| format!("{}={}", k, crate::native_indexers::encode_value(&go_template(v, &vars))))
                .collect::<Vec<_>>()
                .join("&");
            let separator = if full.contains('?') { '&' } else { '?' };
            full = format!("{full}{separator}{query_string}");
        }
        let agent = crate::native_indexers::indexer_agent(indexer, 20);
        let response = if method == "post" {
            let encoded: String = inputs
                .iter()
                .map(|(k, v)| format!("{}={}", k, crate::native_indexers::encode_value(&go_template(v, &vars))))
                .collect::<Vec<_>>()
                .join("&");
            let mut request = agent
                .post(&full)
                .set("User-Agent", "StoriesOnHand/1.0")
                .set("Content-Type", "application/x-www-form-urlencoded");
            if !cookie.is_empty() {
                request = request.set("Cookie", &cookie);
            }
            request.send_string(&encoded).map_err(|error| format!("The indexer could not be reached: {error}"))?
        } else {
            let mut request = agent.get(&full).set("User-Agent", "StoriesOnHand/1.0");
            if !cookie.is_empty() {
                request = request.set("Cookie", &cookie);
            }
            request.call().map_err(|error| format!("The indexer could not be reached: {error}"))?
        };
        let body = response.into_string().map_err(|_| "The indexer returned an unreadable response.".to_string())?;
        let mut row_values: Vec<Value> = Vec::new();
        if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
            let array = parsed.as_array().cloned().or_else(|| {
                parsed.get("results").and_then(Value::as_array).cloned()
                    .or_else(|| parsed.get("data").and_then(Value::as_array).cloned())
            });
            if let Some(array) = array {
                for row in array {
                    row_values.push(row);
                }
            }
        } else if !rows_selector.is_empty() {
            let tree = parse_html(&body);
            let selected = select(&tree, &rows_selector)?;
            for node in selected {
                let mut object = Map::new();
                for (field, spec) in &fields {
                    let selector = spec.get("selector").and_then(Value::as_str).unwrap_or("");
                    let attribute = spec.get("attribute").and_then(Value::as_str).unwrap_or("");
                    let mut value: Value = Value::Null;
                    if selector.is_empty() {
                        if attribute == "text" || attribute.is_empty() {
                            value = Value::String(node.text().trim().to_string());
                        } else {
                            value = node.attr(attribute).map(|v| Value::String(v.to_string())).unwrap_or(Value::Null);
                        }
                    } else {
                        let matches = select(node, selector).unwrap_or_default();
                        if let Some(found) = matches.first() {
                            value = if attribute.is_empty() || attribute == "text" {
                                Value::String(found.text().trim().to_string())
                            } else {
                                found.attr(attribute).map(|v| Value::String(v.to_string())).unwrap_or(Value::Null)
                            };
                        }
                    }
                    if value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()) {
                        if let Some(default) = spec.get("default") {
                            value = default.clone();
                        }
                    }
                    if let Some(list) = spec.get("filters").and_then(Value::as_array) {
                        for filter in list {
                            value = apply_filter(value, filter);
                        }
                    }
                    object.insert(field.clone(), value);
                }
                for filter in &filters {
                    if let Some(field) = filter.get("field").and_then(Value::as_str) {
                        if let Some(existing) = object.get(field).cloned() {
                            let mut updated = existing;
                            for inner in filter.get("filters").and_then(Value::as_array).into_iter().flatten() {
                                updated = apply_filter(updated, inner);
                            }
                            object.insert(field.to_string(), updated);
                        }
                    }
                }
                row_values.push(Value::Object(object));
            }
        } else {
            return Err("The indexer did not return a readable result table.".into());
        }
        let base_for_rows = base.clone();
        for row in row_values {
            let text = |key: &str| -> String {
                row.get(key).map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                }).unwrap_or_default()
            };
            let title = text("title");
            let details = text("details");
            let download_uri = text("download");
            let mut row_vars = vars.clone();
            row_vars.insert("Result.Title".into(), title.clone());
            row_vars.insert("DownloadUri".into(), download_uri.clone());
            row_vars.insert("Result.Details".into(), details.clone());
            let download = if download_uri.is_empty() {
                text("magnet")
            } else {
                go_template(&download_template, &row_vars)
            };
            let magnet = if download.starts_with("magnet:") {
                Some(download.clone())
            } else if text("magnet").starts_with("magnet:") {
                Some(text("magnet"))
            } else {
                text("infohash").chars().next().map(|_| format!("magnet:?xt=urn:btih:{}", text("infohash")))
            };
            let link = if download.is_empty() && !details.is_empty() {
                if details.starts_with("http") { details.clone() } else { format!("{base_for_rows}/{}", details.trim_start_matches('/')) }
            } else {
                download.clone()
            };
            if title.is_empty() && link.is_empty() {
                continue;
            }
            let mut map = Map::new();
            map.insert("protocol".into(), json!(protocol));
            map.insert("title".into(), json!(title));
            map.insert("guid".into(), json!(if details.is_empty() { title.clone() } else { details.clone() }));
            map.insert("downloadUrl".into(), json!(link));
            if let Some(magnet) = magnet {
                map.insert("magnetUrl".into(), json!(magnet));
            }
            let size_text = text("size");
            let size = if size_text.is_empty() {
                text("size_bytes").parse::<i64>().unwrap_or(0)
            } else {
                parse_size(&size_text)
            };
            map.insert("size".into(), json!(size));
            let seeders = text("seeders").parse::<i64>().unwrap_or_else(|_| text("seeds").parse::<i64>().unwrap_or(0));
            map.insert("seeders".into(), json!(seeders));
            map.insert("indexer".into(), indexer.get("name").cloned().unwrap_or(json!(definition.name)));
            map.insert("indexerId".into(), indexer.get("id").cloned().unwrap_or(json!(0)));
            if !text("date").is_empty() {
                map.insert("publishDate".into(), json!(text("date")));
            }
            rows_out.push(Value::Object(map));
        }
    }
    let connector = json!({"url": base, "api_key": "", "protocol": protocol});
    let fetched = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    Ok(crate::services::parse_prowlarr_results(&connector, item, unit, &Value::Array(rows_out), fetched))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEF_YAML: &str = r#"
id: example
name: Example Tracker
description: Fixture tracker for tests
type: public
links:
  - https://tracker.example
search:
  path: search/{{ .Keywords }}
  rows:
    selector: table.results > tbody > tr
  fields:
    title:
      selector: a.title
    details:
      selector: a.title
      attribute: href
    download:
      selector: a.dl
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seeders
    date:
      selector: td.date
      filters:
        - name: re_replace
          args: ["^", ""]
download: "{{ .DownloadUri }}"
"#;

    #[test]
    fn yaml_and_html_selector_subset_parse_definitions() {
        let value = parse_yaml(DEF_YAML).unwrap();
        assert_eq!(value["id"], json!("example"));
        assert_eq!(value["links"][0], json!("https://tracker.example"));
        assert_eq!(value["search"]["rows"]["selector"], json!("table.results > tbody > tr"));
        assert_eq!(value["search"]["fields"]["date"]["filters"][0]["name"], json!("re_replace"));
        let summary = summary(DEF_YAML).unwrap();
        assert_eq!(summary["name"], json!("Example Tracker"));
    }

    #[test]
    fn css_subset_matches_descendant_child_attribute_and_nth_child() {
        let html = r#"<html><body><table class="results"><tbody>
            <tr><td><a class="title" href="/d/1">First S01E01 1080p</a><a class="dl" href="https://tracker.example/dl/1.torrent">DL</a></td><td class="size">1.5 GB</td><td class="seeders">42</td><td class="date">2026-12-01</td></tr>
            <tr><td><a class="title" href="/d/2">Second S01E02 2160p</a><a class="dl" href="https://tracker.example/dl/2.torrent">DL</a></td><td class="size">3 GB</td><td class="seeders">7</td><td class="date">2026-12-02</td></tr>
        </tbody></table></body></html>"#;
        let tree = parse_html(html);
        let rows = select(&tree, "table.results > tbody > tr").unwrap();
        assert_eq!(rows.len(), 2);
        assert!(select(&tree, "tr:first-child a.title[href^=\"/d/1\"]").unwrap().len() == 1);
        assert!(select(&tree, "tr:nth-child(2) td.seeders").unwrap().len() == 1);
        assert_eq!(select(&tree, "tr:nth-child(2) a.title").unwrap()[0].text(), "Second S01E02 2160p");
        assert!(select(&tree, "tr:has(a.dl)").unwrap().len() == 2);
        assert!(select(&tree, "td:not(.size)").unwrap().len() >= 4);
    }

    #[test]
    fn filters_and_templates_work() {
        let mut vars = BTreeMap::new();
        vars.insert("Keywords".into(), "dune part two".into());
        vars.insert("Config.api_key".into(), "k".into());
        assert_eq!(go_template("search/{{ .Keywords }}?k={{ .Config.api_key }}", &vars), "search/dune part two?k=k");
        assert_eq!(apply_filter(json!("  AbC  "), &json!({"name": "trim"})), json!("AbC"));
        assert_eq!(apply_filter(json!("AbC"), &json!({"name": "tolower"})), json!("abc"));
        assert_eq!(apply_filter(json!("S01E01-x"), &json!({"name": "split", "args": ["-", 0]})), json!("S01E01"));
        assert_eq!(parse_size("1.5 GB"), 1_610_612_736);
    }

    #[test]
    fn definition_validation_requires_identity_and_site_links() {
        assert!(validate_definition("name: No id\nlinks:\n  - https://tracker.example\n").is_err());
        assert!(validate_definition("id: no-links\nname: No links\n").is_err());
        let ok = validate_definition(DEF_YAML).unwrap();
        assert_eq!(ok.name, "Example Tracker");
    }

    #[test]
    fn search_fetches_templated_query_and_parses_rows_from_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 4096];
                while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                    }
                }
                log.lock().unwrap().push(String::from_utf8_lossy(&bytes).to_string());
                let body = format!(r#"<html><body><table class="results"><tbody>
                    <tr><td><a class="name" href="/details/1">Dune 2021 1080p BluRay</a><a class="dl" href="http://{address}/dl/1.torrent">DL</a></td><td class="size">2.5 GB</td><td class="seeders">18</td></tr>
                </tbody></table></body></html>"#);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        let definition = format!(
            "id: fixture\nname: Fixture Site\nlinks:\n  - http://{address}\nsearch:\n  path: /search\n  inputs:\n    q: \"{{{{ .Keywords }}}}\"\n  rows:\n    selector: table.results > tbody > tr\n  fields:\n    title:\n      selector: a.name\n    download:\n      selector: a.dl\n      attribute: href\n    size:\n      selector: td.size\n    seeders:\n      selector: td.seeders\n"
        );
        let indexer = json!({"name": "Fixture", "kind": "cardigann", "definition": definition});
        let item = json!({"title": "Dune", "kind": "movie", "year": 2021});
        let results = search(&indexer, &item, &json!({})).unwrap();
        handle.join().unwrap();
        let request = seen.lock().unwrap().join("\n");
        assert!(request.starts_with("GET /search?q=Dune+2021 "), "{request}");
        assert!(!results.is_empty(), "expected parsed rows");
        assert!(results[0]["title"].as_str().unwrap().contains("Dune 2021 1080p"), "{:?}", results[0]);
        assert!(results[0].to_string().contains(&format!("http://{address}/dl/1.torrent")), "{:?}", results[0]);
        assert_eq!(results[0]["seeders"], json!(18));
        assert_eq!(results[0]["size"], json!(2_684_354_560i64));
    }


}
