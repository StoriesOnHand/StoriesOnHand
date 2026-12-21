//! Native collection discovery, provider-backed resolution and request expansion.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::catalog::{Catalog, CatalogError, catalog_ref, destination, normalize_video, plain};
use crate::library::{Library, LibraryError, Principal};
use crate::reading_identity::{edition_metadata, identifiers};
use crate::series_identity::{base_title, compatible, evidence, reconcile_series};

const SEARCH_QUERY: &str = "query FindCollectionBook($query:String!,$queryType:String!,$page:Int!,$limit:Int!,$fields:String,$weights:String){search(query_type:$queryType,query:$query,fields:$fields,weights:$weights,page:$page,per_page:$limit){results error}}";
const BOOKS_QUERY: &str = "query CollectionBooks($ids:[Int!]!){books(where:{id:{_in:$ids}},limit:10){id title alternative_titles compilation users_count release_date rating description cached_image cached_tags editions(limit:24){title isbn_10 isbn_13 compilation language{code2 code3}} contributions(where:{contribution:{_eq:\"Author\"}}){author{id name}} featured_book_series{position series{id name primary_books_count}} book_series(where:{compilation:{_eq:false}},limit:30){position series{id name primary_books_count}}}}";
const BOOK_QUERY: &str = "query CollectionBook($id:Int!){books(where:{id:{_eq:$id}},limit:1){id title alternative_titles compilation users_count release_date rating description cached_image cached_tags editions(limit:24){title isbn_10 isbn_13 compilation language{code2 code3}} contributions(where:{contribution:{_eq:\"Author\"}}){author{id name}} featured_book_series{position series{id name primary_books_count}} book_series(where:{compilation:{_eq:false}},limit:30){position series{id name primary_books_count}}}}";
const SERIES_QUERY: &str = "query CollectionSeries($seriesId:Int!,$offset:Int!,$limit:Int!){series(where:{id:{_eq:$seriesId}}){id primary_books_count book_series(offset:$offset,limit:$limit,order_by:[{position:asc_nulls_last},{book_id:asc}]){compilation position book{id title alternative_titles canonical_id compilation users_count release_date rating description cached_image cached_tags contributions(where:{contribution:{_eq:\"Author\"}}){author{name}} editions(limit:24){isbn_13 isbn_10 title original_book_id compilation language{code2 code3}}}}}}";
const AUTHOR_QUERY: &str = "query CollectionAuthor($authorId:Int!,$offset:Int!,$limit:Int!){authors(where:{id:{_eq:$authorId}}){id contributions_aggregate{aggregate{count}} contributions(limit:$limit,offset:$offset,order_by:[{book:{id:asc}},{id:asc}]){contribution book{id title alternative_titles canonical_id compilation users_count release_date rating description cached_image cached_tags contributions(where:{contribution:{_eq:\"Author\"}}){author{name}} editions(limit:24){isbn_13 isbn_10 title original_book_id compilation language{code2 code3}}}}}}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionTransportError {
    Unreachable,
    InvalidResponse,
}

pub trait CollectionTransport: Send + Sync {
    fn query(
        &self,
        key: &str,
        query: &str,
        variables: &Value,
    ) -> Result<Value, CollectionTransportError>;
}

#[derive(Default)]
pub struct HardcoverTransport;

impl CollectionTransport for HardcoverTransport {
    fn query(
        &self,
        key: &str,
        query: &str,
        variables: &Value,
    ) -> Result<Value, CollectionTransportError> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(std::time::Duration::from_secs(3))
            .timeout(std::time::Duration::from_secs(8))
            .build();
        let response = agent
            .post("https://api.hardcover.app/v1/graphql")
            .set("Authorization", &format!("Bearer {key}"))
            .set("Content-Type", "application/json")
            .send_string(&json!({"query":query,"variables":variables}).to_string());
        let response = match response {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(_)) => return Err(CollectionTransportError::Unreachable),
        };
        if response.status() != 200 {
            return Err(CollectionTransportError::Unreachable);
        }
        let body = response
            .into_string()
            .map_err(|_| CollectionTransportError::InvalidResponse)?;
        if body.len() > 8_000_000 {
            return Err(CollectionTransportError::InvalidResponse);
        }
        let body: Value =
            serde_json::from_str(&body).map_err(|_| CollectionTransportError::InvalidResponse)?;
        if body.get("errors").is_some() {
            return Err(CollectionTransportError::InvalidResponse);
        }
        body.get("data")
            .cloned()
            .filter(Value::is_object)
            .ok_or(CollectionTransportError::InvalidResponse)
    }
}

#[derive(Debug, Error)]
pub enum CollectionsError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Internal(String),
}

impl CollectionsError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Unavailable(v) | Self::Internal(v) => v,
        }
    }
}

impl From<CatalogError> for CollectionsError {
    fn from(error: CatalogError) -> Self {
        Self::Unavailable(error.to_string())
    }
}
impl From<LibraryError> for CollectionsError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::Invalid(message) | LibraryError::Forbidden(message) => {
                Self::Invalid(message)
            }
            LibraryError::Internal(message) => Self::Internal(message),
        }
    }
}

pub struct Collections {
    catalog: Catalog,
    hardcover_key: String,
    transport: Arc<dyn CollectionTransport>,
}

impl Collections {
    pub fn new(catalog: Catalog, hardcover_key: String) -> Self {
        Self::with_transport(catalog, hardcover_key, Arc::new(HardcoverTransport))
    }

    pub fn with_transport(
        catalog: Catalog,
        hardcover_key: String,
        transport: Arc<dyn CollectionTransport>,
    ) -> Self {
        Self {
            catalog,
            hardcover_key,
            transport,
        }
    }

    fn hardcover(&self, query: &str, variables: Value) -> Result<Value, CollectionsError> {
        let key = self
            .hardcover_key
            .trim()
            .strip_prefix("Bearer ")
            .unwrap_or(self.hardcover_key.trim())
            .trim();
        if key.is_empty() {
            return Err(CollectionsError::Unavailable("Connect Hardcover in Settings to find complete book series and author collections.".into()));
        }
        self.transport.query(key, query, &variables).map_err(|_| {
            CollectionsError::Unavailable("Book metadata is unavailable. Try again shortly.".into())
        })
    }

    pub fn options(&self, item: &Value) -> Result<Vec<Value>, CollectionsError> {
        match item.get("kind").and_then(Value::as_str) {
            Some("movie") => {
                let id = positive_id(item.get("providerId"))?;
                let details = self.catalog.tmdb(&format!("movie/{id}"), &[])?;
                let Some(group) = details
                    .get("belongs_to_collection")
                    .and_then(Value::as_object)
                else {
                    return Ok(Vec::new());
                };
                let Some(identity) = group.get("id").and_then(Value::as_i64).filter(|id| *id > 0)
                else {
                    return Err(unavailable(
                        "The source returned an invalid collection identity.",
                    ));
                };
                let title = group
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| {
                        unavailable("The source returned an invalid collection identity.")
                    })?;
                Ok(vec![
                    json!({"ref":format!("tmdb:collection:{identity}"),"title":title,"type":"movie_collection"}),
                ])
            }
            Some("book" | "audiobook") => self.reading_options(item),
            _ => Ok(Vec::new()),
        }
    }

    fn lookup_book(&self, item: &Value) -> Result<Option<Value>, CollectionsError> {
        let source = item
            .get("metadataSource")
            .filter(|value| value.get("provider").and_then(Value::as_str) == Some("hardcover"));
        let direct =
            item.get("provider").and_then(Value::as_str) == Some("hardcover") || source.is_some();
        if direct {
            let identity = positive_id(source.unwrap_or(item).get("providerId"))?;
            let data = self.hardcover(BOOK_QUERY, json!({"id":identity}))?;
            let rows = data
                .get("books")
                .and_then(Value::as_array)
                .ok_or_else(|| unavailable("The source returned invalid book metadata."))?;
            return Ok(rows
                .iter()
                .find(|row| row.get("id").and_then(Value::as_i64) == Some(identity))
                .cloned());
        }
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid("The title has no name."))?;
        let expected_authors = item
            .get("authors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let query = format!(
            "{} {}",
            title,
            expected_authors
                .first()
                .and_then(Value::as_str)
                .unwrap_or("")
        )
        .trim()
        .to_string();
        let data = self.hardcover(SEARCH_QUERY, json!({"query":query,"queryType":"Book","limit":10,"page":1,"fields":"title,alternative_titles,author_names,series_names,isbns","weights":"3,1,2,1,1"}))?;
        let documents = hardcover_search_hits(&data, 10)?;
        let mut candidates = Vec::new();
        for document in documents {
            let authors = document
                .get("author_names")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !expected_authors.is_empty() && !compatible(&expected_authors, &authors) {
                continue;
            }
            let identity = positive_id(document.get("id"))?;
            if !candidates.contains(&identity) {
                candidates.push(identity);
            }
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        candidates.truncate(8);
        let data = self.hardcover(BOOKS_QUERY, json!({"ids":candidates}))?;
        let rows = data
            .get("books")
            .and_then(Value::as_array)
            .ok_or_else(|| unavailable("The source returned invalid book metadata."))?;
        let wanted_titles: BTreeSet<String> = std::iter::once(title)
            .chain(
                item.get("aliases")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .map(base_title)
            .collect();
        let expected_isbn = identifiers(item.get("isbn").unwrap_or(&Value::Null));
        let mut matches = Vec::new();
        for row in rows {
            if !candidates.contains(&row.get("id").and_then(Value::as_i64).unwrap_or(0)) {
                continue;
            }
            let confirmed = evidence(row);
            if !expected_authors.is_empty() && !compatible(&expected_authors, &confirmed.authors) {
                continue;
            }
            let title_match = !wanted_titles.is_disjoint(&confirmed.titles);
            let isbn_match =
                !expected_isbn.is_empty() && !expected_isbn.is_disjoint(&confirmed.isbn);
            if row
                .get("compilation")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && !(title_match || isbn_match)
            {
                continue;
            }
            if title_match || isbn_match {
                matches.push(row.clone());
            }
        }
        Ok((matches.len() == 1).then(|| matches.remove(0)))
    }

    fn reading_options(&self, item: &Value) -> Result<Vec<Value>, CollectionsError> {
        let Some(row) = self.lookup_book(item)? else {
            return Ok(Vec::new());
        };
        let identity = positive_id(row.get("id"))?;
        let mut options = Vec::new();
        if let Some(series) = row
            .get("featured_book_series")
            .and_then(|v| v.get("series"))
            .and_then(Value::as_object)
        {
            push_series_option(&mut options, series, identity);
        }
        if let Some(memberships) = row.get("book_series").and_then(Value::as_array) {
            for membership in memberships {
                if let Some(series) = membership.get("series").and_then(Value::as_object) {
                    push_series_option(&mut options, series, identity);
                }
            }
        }
        if let Some(parts) = row.get("contributions").and_then(Value::as_array) {
            for part in parts {
                let author = part.get("author").unwrap_or(&Value::Null);
                if let (Some(id), Some(name)) = (
                    author.get("id").and_then(Value::as_i64).filter(|v| *v > 0),
                    author
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty()),
                ) {
                    options.push(json!({"ref":format!("hardcover:author:{id}"),"title":format!("Books by {name}"),"type":"author"}));
                }
            }
        }
        Ok(options)
    }

    pub fn resolve(
        &self,
        item: &Value,
        key: &str,
        preferred_language: &str,
    ) -> Result<Value, CollectionsError> {
        let option = self
            .options(item)?
            .into_iter()
            .find(|option| option.get("ref").and_then(Value::as_str) == Some(key))
            .ok_or_else(|| {
                CollectionsError::Invalid("Choose a collection belonging to this title.".into())
            })?;
        self.resolve_option(item, &option, preferred_language)
    }

    pub fn resolve_option(
        &self,
        item: &Value,
        option: &Value,
        preferred_language: &str,
    ) -> Result<Value, CollectionsError> {
        let reference = option
            .get("ref")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Choose a collection."))?;
        let parts: Vec<&str> = reference.split(':').collect();
        if parts.len() != 3 {
            return Err(invalid("Choose a collection."));
        }
        let identity = parts[2]
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| invalid("Choose a collection."))?;
        match (parts[0], parts[1]) {
            ("tmdb", "collection") => self.resolve_movie(option, identity),
            ("hardcover", "series" | "author") => {
                self.resolve_reading(item, option, parts[1], identity, preferred_language)
            }
            _ => Err(invalid("Choose a collection.")),
        }
    }

    fn resolve_movie(&self, option: &Value, identity: i64) -> Result<Value, CollectionsError> {
        let data = self.catalog.tmdb(&format!("collection/{identity}"), &[])?;
        if data
            .get("id")
            .and_then(Value::as_i64)
            .is_some_and(|v| v != identity)
        {
            return Err(unavailable(
                "The source returned a different collection identity.",
            ));
        }
        let parts = data
            .get("parts")
            .and_then(Value::as_array)
            .ok_or_else(|| unavailable("The source returned an invalid collection."))?;
        if parts.len() > 1000 {
            return Err(unavailable(
                "This collection exceeds the 1,000-title request limit.",
            ));
        }
        let mut rows: Vec<&Value> = parts
            .iter()
            .filter(|row| row.get("id").and_then(Value::as_i64).is_some())
            .collect();
        rows.sort_by_key(|row| {
            (
                row.get("release_date")
                    .and_then(Value::as_str)
                    .unwrap_or("9999")
                    .to_string(),
                row.get("id").and_then(Value::as_i64).unwrap_or(i64::MAX),
            )
        });
        let mut seen = HashSet::new();
        let members: Vec<Value> = rows
            .into_iter()
            .filter_map(|row| normalize_video(row, Some("movie")))
            .filter(|member| seen.insert(catalog_ref(member)))
            .collect();
        let mut result = option.as_object().cloned().unwrap_or_default();
        result.insert("members".into(), json!(members));
        result.insert("expectedCount".into(), json!(members.len()));
        result.insert("complete".into(), json!(!members.is_empty()));
        result.insert(
            "description".into(),
            json!(plain(
                data.get("overview").and_then(Value::as_str).unwrap_or("")
            )),
        );
        result.insert(
            "reason".into(),
            json!("All titles currently listed in the movie collection."),
        );
        Ok(Value::Object(result))
    }

    fn resolve_reading(
        &self,
        item: &Value,
        option: &Value,
        scope: &str,
        identity: i64,
        preferred_language: &str,
    ) -> Result<Value, CollectionsError> {
        let mut entries = Vec::new();
        let mut author_members = Vec::new();
        let mut seen_author = HashSet::new();
        let mut declared = BTreeSet::new();
        let mut expected = None;
        let mut raw_count = 0usize;
        let mut exhausted = false;
        let mut repeated = false;
        let mut signatures = HashSet::new();
        let mut pages_read = 0usize;
        let mut missing_total = false;
        let mut metadata_bytes = 0usize;
        for offset in (0..=1000).step_by(25) {
            let (query, variable, root_key, rows_key) = if scope == "series" {
                (SERIES_QUERY, "seriesId", "series", "book_series")
            } else {
                (AUTHOR_QUERY, "authorId", "authors", "contributions")
            };
            let data =
                self.hardcover(query, json!({variable:identity,"limit":25,"offset":offset}))?;
            let roots = data
                .get(root_key)
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    unavailable("The source returned an ambiguous collection identity.")
                })?;
            if roots.is_empty() {
                break;
            }
            if roots.len() != 1 || !roots[0].is_object() {
                return Err(unavailable(
                    "The source returned an ambiguous collection identity.",
                ));
            }
            let root = &roots[0];
            if root
                .get("id")
                .and_then(Value::as_i64)
                .is_some_and(|v| v != identity)
            {
                return Err(unavailable(
                    "The source returned a different collection identity.",
                ));
            }
            let count_value = if scope == "series" {
                root.get("primary_books_count")
            } else {
                root.pointer("/contributions_aggregate/aggregate/count")
            };
            let page_expected = parse_total(count_value)?;
            if page_expected.is_none() {
                missing_total = true;
            } else {
                expected = page_expected;
                declared.insert(page_expected.unwrap());
            }
            if page_expected.is_some_and(|v| v > 1000) {
                return Err(unavailable(
                    "This collection exceeds the 1,000-title request limit. Choose a smaller collection instead.",
                ));
            }
            let rows = root
                .get(rows_key)
                .and_then(Value::as_array)
                .ok_or_else(|| unavailable("The source returned an invalid collection page."))?;
            if rows.len() > 25 {
                return Err(unavailable(
                    "The source returned an invalid collection page.",
                ));
            }
            pages_read += 1;
            let encoded =
                serde_json::to_vec(rows).map_err(|e| CollectionsError::Internal(e.to_string()))?;
            metadata_bytes += encoded.len();
            if metadata_bytes > 16 * 1024 * 1024 {
                return Err(unavailable(
                    "This collection exceeds the bounded metadata budget.",
                ));
            }
            if !rows.is_empty() && !signatures.insert(encoded) {
                repeated = true;
                break;
            }
            raw_count += rows.len();
            if scope == "series" {
                entries.extend(rows.iter().cloned());
            } else {
                for entry in rows {
                    let row = entry.get("book").filter(|v| v.is_object()).ok_or_else(|| {
                        unavailable("The source returned an invalid author work.")
                    })?;
                    let Some(id) = row.get("id").and_then(Value::as_i64).filter(|v| *v > 0) else {
                        continue;
                    };
                    if row
                        .get("compilation")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || entry
                            .get("contribution")
                            .and_then(Value::as_str)
                            .is_some_and(|v| v != "Author")
                        || !seen_author.insert(id)
                    {
                        continue;
                    }
                    author_members.push(book_item(
                        row,
                        item.get("kind").and_then(Value::as_str).unwrap_or("book"),
                        None,
                        None,
                    )?);
                }
            }
            if rows.len() < 25 {
                exhausted = true;
                break;
            }
        }
        let mut diagnostics = Vec::new();
        if !exhausted {
            diagnostics.push(json!({"code":if repeated {"pagination-repeated"} else {"pagination-incomplete"},"message":if repeated {"The source repeated a catalog page; later titles could not be verified."} else {"Not every catalog page was verified."},"level":"warning"}));
        }
        if missing_total || declared.is_empty() {
            diagnostics.push(json!({"code":"unknown-total","message":"The source does not report a consistent known total.","level":"warning"}));
        }
        if declared.len() > 1 {
            diagnostics.push(json!({"code":"conflicting-totals","message":"The source reported different totals across its pages.","level":"warning"}));
        }
        let (members, reconciliation, complete, expected_out, missing, conflicts) =
            if scope == "series" {
                let rec = reconcile_series(
                    &entries,
                    item,
                    &expected.map(Value::from).unwrap_or(Value::Null),
                    preferred_language,
                    None,
                );
                let mut members = Vec::new();
                for pair in rec
                    .get("selected")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(position) = pair.get(0).and_then(Value::as_i64) else {
                        continue;
                    };
                    members.push(book_item(
                        &pair[1],
                        item.get("kind").and_then(Value::as_str).unwrap_or("book"),
                        Some(position),
                        Some(reference(option)?),
                    )?);
                }
                let missing = rec.get("missing").cloned().unwrap_or_else(|| json!([]));
                let conflicts = rec.get("conflicts").cloned().unwrap_or_else(|| json!([]));
                let complete = exhausted
                    && !missing_total
                    && declared.len() == 1
                    && conflicts.as_array().is_some_and(Vec::is_empty)
                    && rec.get("countMatches") == Some(&Value::Bool(true));
                (members, Some(rec), complete, expected, missing, conflicts)
            } else {
                author_members.sort_by_key(|member| {
                    (
                        member
                            .get("year")
                            .and_then(Value::as_str)
                            .unwrap_or("9999")
                            .to_string(),
                        member
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                });
                let complete = exhausted
                    && !missing_total
                    && declared.len() == 1
                    && expected == Some(raw_count as i64);
                let count = complete.then_some(author_members.len() as i64);
                (author_members, None, complete, count, json!([]), json!([]))
            };
        if let Some(rec) = &reconciliation {
            add_reconciliation_diagnostics(&mut diagnostics, rec);
        }
        let rec_public = reconciliation
            .as_ref()
            .and_then(Value::as_object)
            .map(|obj| {
                Value::Object(
                    obj.iter()
                        .filter(|(key, _)| {
                            !matches!(key.as_str(), "selected" | "missing" | "conflicts")
                        })
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                )
            })
            .unwrap_or_else(|| json!({}));
        let mut result = option.as_object().cloned().unwrap_or_default();
        result.extend(Map::from_iter([
            ("members".into(), json!(members)), ("expectedCount".into(), expected_out.map(Value::from).unwrap_or(Value::Null)),
            ("complete".into(), json!(complete && !members.is_empty())), ("missingPositions".into(), missing), ("conflictingPositions".into(), conflicts),
            ("catalogSource".into(), json!(reference(option)?)), ("reconciliation".into(), rec_public), ("diagnostics".into(), json!(diagnostics)),
            ("sourceEvidence".into(), json!({"provider":"hardcover","declaredCounts":declared,"pagesRead":pages_read,"paginationComplete":exhausted,"reportedEntries":raw_count,"totalVerified":complete && !members.is_empty()})),
            ("reason".into(), json!(if complete {"The source’s main numbered volumes are resolved; companion stories are separate."} else {"The source does not verify a complete collection. Known titles are shown; no full-series completion is claimed."})),
        ]));
        Ok(Value::Object(result))
    }
}

pub fn hardcover_search_hits(data: &Value, limit: usize) -> Result<Vec<Value>, CollectionsError> {
    let result = data
        .get("search")
        .and_then(Value::as_object)
        .ok_or_else(|| unavailable("The source returned invalid search metadata."))?;
    if result
        .get("error")
        .is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
    {
        return Err(unavailable("The source returned invalid search metadata."));
    }
    let parsed;
    let raw = if let Some(text) = result.get("results").and_then(Value::as_str) {
        parsed = serde_json::from_str::<Value>(text)
            .map_err(|_| unavailable("The source returned invalid search metadata."))?;
        &parsed
    } else {
        result.get("results").unwrap_or(&Value::Null)
    };
    let hits = raw
        .get("hits")
        .unwrap_or(raw)
        .as_array()
        .ok_or_else(|| unavailable("The source returned invalid search metadata."))?;
    if hits.len() > limit {
        return Err(unavailable("The source returned invalid search metadata."));
    }
    let mut documents = Vec::new();
    for hit in hits {
        let document = hit.get("document").unwrap_or(hit);
        if !document.is_object() {
            return Err(unavailable("The source returned invalid search metadata."));
        }
        let identity = positive_id(document.get("id"))?;
        if identity > i32::MAX as i64 {
            return Err(unavailable("The source returned invalid search metadata."));
        }
        documents.push(document.clone());
    }
    Ok(documents)
}

fn positive_id(value: Option<&Value>) -> Result<i64, CollectionsError> {
    value
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid("The title has no stable provider identity."))
}
fn invalid(message: &str) -> CollectionsError {
    CollectionsError::Invalid(message.into())
}
fn unavailable(message: &str) -> CollectionsError {
    CollectionsError::Unavailable(message.into())
}
fn reference(option: &Value) -> Result<&str, CollectionsError> {
    option
        .get("ref")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Choose a collection."))
}
fn parse_total(value: Option<&Value>) -> Result<Option<i64>, CollectionsError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|v| *v >= 0)
            .map(Some)
            .ok_or_else(|| unavailable("The source returned an invalid collection total.")),
        _ => Err(unavailable(
            "The source returned an invalid collection total.",
        )),
    }
}
fn push_series_option(options: &mut Vec<Value>, series: &Map<String, Value>, root: i64) {
    let (Some(id), Some(name)) = (
        series.get("id").and_then(Value::as_i64).filter(|v| *v > 0),
        series
            .get("name")
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty()),
    ) else {
        return;
    };
    let reference = format!("hardcover:series:{id}");
    if options
        .iter()
        .any(|option| option.get("ref").and_then(Value::as_str) == Some(&reference))
    {
        return;
    }
    options.push(json!({"ref":reference,"title":name,"type":"book_series","expectedCount":series.get("primary_books_count").cloned().unwrap_or(Value::Null),"rootProviderId":root.to_string()}));
}
pub(crate) fn book_item(
    row: &Value,
    kind: &str,
    position: Option<i64>,
    series_ref: Option<&str>,
) -> Result<Value, CollectionsError> {
    let id = positive_id(row.get("id"))?;
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| unavailable("The source returned a book without a title."))?;
    let authors: Vec<&str> = row
        .get("contributions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.get("author")?.get("name")?.as_str())
        .collect();
    let editions = edition_metadata(
        row.get("editions")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    );
    let isbn: BTreeSet<String> = editions
        .iter()
        .flat_map(|edition| identifiers(edition.get("isbn").unwrap_or(&Value::Null)))
        .collect();
    let image = row
        .get("cached_image")
        .and_then(|v| {
            if let Some(s) = v.as_str() {
                serde_json::from_str(s).ok()
            } else {
                Some(v.clone())
            }
        })
        .unwrap_or(Value::Null);
    let aliases: Vec<&str> = row
        .get("alternative_titles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|v| !v.trim().is_empty() && *v != title)
        .take(24)
        .collect();
    let mut item = json!({"kind":kind,"provider":"hardcover","providerId":id.to_string(),"title":title,"authors":authors,"year":row.get("release_date").and_then(Value::as_str).unwrap_or("").chars().take(4).collect::<String>(),"cover":image.get("url").cloned().unwrap_or(Value::Null),"description":plain(row.get("description").and_then(Value::as_str).unwrap_or("")),"language":"en","rating":row.get("rating").and_then(Value::as_f64).unwrap_or(0.0)*2.0,"subjects":[],"editions":editions,"isbn":isbn,"aliases":aliases});
    if let Some(position) = position {
        item["seriesPosition"] = json!(position);
    }
    if let Some(series_ref) = series_ref {
        item["seriesRef"] = json!(series_ref);
    }
    item["ref"] = json!(catalog_ref(&item));
    item["destination"] = json!(destination(&item));
    Ok(item)
}
fn add_reconciliation_diagnostics(diagnostics: &mut Vec<Value>, rec: &Value) {
    for (field, code, message) in [
        (
            "missing",
            "missing-volumes",
            "No unique published work was verified for the listed volume positions.",
        ),
        (
            "conflicts",
            "conflicting-volumes",
            "Different works compete for the listed positions.",
        ),
        (
            "unexpectedPositions",
            "positions-outside-total",
            "Numbered source records extend beyond its declared total.",
        ),
        (
            "limitedPositions",
            "ambiguous-candidate-limit",
            "Too many competing editions occupy one source volume position.",
        ),
    ] {
        if let Some(values) = rec
            .get(field)
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
        {
            diagnostics
                .push(json!({"code":code,"message":message,"level":"warning","positions":values}));
        }
    }
    for (field, code, message) in [
        (
            "unpositionedCount",
            "unpositioned-works",
            "Some works have no verified main-sequence position.",
        ),
        (
            "invalidEntries",
            "invalid-source-records",
            "Some source records lack a usable work identity or title.",
        ),
    ] {
        if let Some(count) = rec.get(field).and_then(Value::as_i64).filter(|v| *v > 0) {
            diagnostics
                .push(json!({"code":code,"message":message,"level":"warning","count":count}));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedRequest {
    pub group_id: i64,
    pub request_ids: Vec<i64>,
    pub catalog_ids: Vec<i64>,
}

pub fn expand_request(
    conn: &Connection,
    principal: &Principal,
    root_catalog_id: i64,
    plan: &Value,
    known_only: bool,
    selection: Option<&[i64]>,
) -> Result<ExpandedRequest, CollectionsError> {
    let members = plan
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("The collection has no catalog members."))?;
    if members.is_empty() || members.len() > 1000 {
        return Err(invalid("The collection needs 1 to 1,000 titles."));
    }
    let library = Library::new(conn);
    let mut ids = Vec::new();
    for member in members {
        let kind = member
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("A collection title has no media kind."))?;
        let provider = member
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("A collection title has no provider."))?;
        let provider_id = member
            .get("providerId")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("A collection title has no provider identity."))?;
        let title = member
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("A collection title has no name."))?;
        let id = library.catalog(kind, provider, provider_id, title, Some(member), true)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let selected = if let Some(selection) = selection {
        if selection.is_empty()
            || selection.len() > 1000
            || selection.iter().copied().collect::<HashSet<_>>().len() != selection.len()
            || !selection.iter().all(|id| *id > 0 && ids.contains(id))
        {
            return Err(invalid("Choose the individual titles to request."));
        }
        ids.iter()
            .copied()
            .filter(|id| selection.contains(id))
            .collect::<Vec<_>>()
    } else {
        ids.clone()
    };
    let reference = plan
        .get("ref")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Choose a collection."))?;
    let source_ref = if selection.is_some() {
        format!("selection:{reference}:selected")
    } else {
        reference.to_string()
    };
    let title = plan
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| invalid("The collection needs a title."))?;
    let title = if selection.is_some() {
        format!("{title} · Selected titles")
    } else {
        title.to_string()
    };
    let complete = plan
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let expected = plan.get("expectedCount").and_then(Value::as_i64);
    let (group_id, request_ids) = library.request_group(
        principal,
        root_catalog_id,
        &source_ref,
        &title,
        &selected,
        if selection.is_some() {
            Some(selected.len() as i64)
        } else {
            expected
        },
        selection.is_some() || complete,
        known_only,
    )?;
    Ok(ExpandedRequest {
        group_id,
        request_ids,
        catalog_ids: selected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{CatalogTransport, HttpRequest, HttpResponse, TransportError};
    use crate::library::{Library, Principal};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FixtureCatalog {
        replies: Mutex<VecDeque<HttpResponse>>,
    }

    impl FixtureCatalog {
        fn new(values: Vec<Value>) -> Self {
            Self {
                replies: Mutex::new(
                    values
                        .into_iter()
                        .map(|value| HttpResponse {
                            status: 200,
                            body: value.to_string(),
                        })
                        .collect(),
                ),
            }
        }
    }

    impl CatalogTransport for FixtureCatalog {
        fn execute(&self, _request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(TransportError::InvalidResponse)
        }
    }

    struct FixtureHardcover {
        replies: Mutex<VecDeque<Value>>,
    }

    impl FixtureHardcover {
        fn new(values: Vec<Value>) -> Self {
            Self {
                replies: Mutex::new(values.into()),
            }
        }
    }

    impl CollectionTransport for FixtureHardcover {
        fn query(
            &self,
            _key: &str,
            _query: &str,
            _variables: &Value,
        ) -> Result<Value, CollectionTransportError> {
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(CollectionTransportError::InvalidResponse)
        }
    }

    fn movie(id: i64) -> Value {
        json!({"kind":"movie","provider":"tmdb","providerId":id.to_string(),"ref":format!("tmdb:movie:{id}"),"title":"Root"})
    }

    #[test]
    fn movie_collection_options_and_resolution_are_stable() {
        let catalog_transport = Arc::new(FixtureCatalog::new(vec![
            json!({"id":7,"belongs_to_collection":{"id":99,"name":"Saga"}}),
            json!({"id":7,"belongs_to_collection":{"id":99,"name":"Saga"}}),
            json!({"id":99,"overview":"<p>All films</p>","parts":[
                {"id":3,"title":"Third","release_date":"2020-01-01","adult":false},
                {"id":2,"title":"First","release_date":"2010-01-01","adult":false},
                {"id":2,"title":"Duplicate","release_date":"2011-01-01","adult":false}
            ]}),
        ]));
        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport("key".into(), catalog_transport),
            String::new(),
            Arc::new(FixtureHardcover::new(vec![])),
        );
        let options = service.options(&movie(7)).unwrap();
        assert_eq!(
            options,
            vec![json!({"ref":"tmdb:collection:99","title":"Saga","type":"movie_collection"})]
        );
        let plan = service
            .resolve(&movie(7), "tmdb:collection:99", "en")
            .unwrap();
        assert_eq!(plan["members"].as_array().unwrap().len(), 2);
        assert_eq!(plan["members"][0]["providerId"], "2");
        assert_eq!(plan["description"], "All films");
        assert_eq!(plan["complete"], true);
    }

    #[test]
    fn openlibrary_book_resolves_hardcover_series_options() {
        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport(
                "key".into(),
                Arc::new(FixtureCatalog::new(vec![])),
            ),
            "secret".into(),
            Arc::new(FixtureHardcover::new(vec![
                json!({"search":{"results":{"hits":[{"document":{"id":42,"author_names":["Writer"]}}]}}}),
                json!({"books":[{"id":42,"title":"One","alternative_titles":[],"contributions":[{"author":{"id":9,"name":"Writer"}}],"editions":[{"isbn_13":"9781234567897"}],"featured_book_series":{"series":{"id":5,"name":"Series","primary_books_count":2}},"book_series":[]}]}),
            ])),
        );
        let item = json!({"kind":"book","provider":"openlibrary","providerId":"OL1W","ref":"openlibrary:book:OL1W","title":"One","authors":["Writer"],"isbn":["9781234567897"],"aliases":[]});
        let options = service.options(&item).unwrap();
        assert_eq!(options[0]["ref"], "hardcover:series:5");
        assert_eq!(options[1]["ref"], "hardcover:author:9");
    }

    #[test]
    fn collection_key_must_belong_to_root_title() {
        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport(
                "key".into(),
                Arc::new(FixtureCatalog::new(vec![json!({"id":7})])),
            ),
            String::new(),
            Arc::new(FixtureHardcover::new(vec![])),
        );
        let error = service
            .resolve(&movie(7), "tmdb:collection:99", "en")
            .unwrap_err();
        assert_eq!(error.status(), 400);
    }

    fn work(id: i64, title: &str) -> Value {
        json!({"id":id,"title":title,"release_date":"2020-01-01","contributions":[{"author":{"name":"Writer"}}],"editions":[]})
    }

    #[test]
    fn hardcover_series_paginates_and_reconciles_main_positions() {
        let entries: Vec<Value> = (1..=25)
            .map(|position| json!({"position":position,"book":work(position, &format!("Book {position}"))}))
            .collect();
        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport(
                "key".into(),
                Arc::new(FixtureCatalog::new(vec![])),
            ),
            "secret".into(),
            Arc::new(FixtureHardcover::new(vec![
                json!({"series":[{"id":5,"primary_books_count":26,"book_series":entries}]}),
                json!({"series":[{"id":5,"primary_books_count":26,"book_series":[{"position":26,"book":work(26,"Book 26")}]}]}),
            ])),
        );
        let root = json!({"kind":"book","provider":"hardcover","providerId":"1","ref":"hardcover:book:1","title":"Book 1","authors":["Writer"]});
        let option = json!({"ref":"hardcover:series:5","title":"Series","type":"book_series","expectedCount":26,"rootProviderId":"1"});
        let plan = service.resolve_option(&root, &option, "en").unwrap();
        assert_eq!(plan["members"].as_array().unwrap().len(), 26);
        assert_eq!(plan["expectedCount"], 26);
        assert_eq!(plan["complete"], true);
        assert_eq!(plan["sourceEvidence"]["pagesRead"], 2);
    }

    #[test]
    fn repeated_hardcover_page_never_claims_completeness() {
        let entries: Vec<Value> = (1..=25)
            .map(|position| json!({"position":position,"book":work(position, &format!("Book {position}"))}))
            .collect();
        let page = json!({"series":[{"id":5,"primary_books_count":30,"book_series":entries}]});
        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport(
                "key".into(),
                Arc::new(FixtureCatalog::new(vec![])),
            ),
            "secret".into(),
            Arc::new(FixtureHardcover::new(vec![page.clone(), page])),
        );
        let root = json!({"kind":"book","provider":"hardcover","providerId":"1","ref":"hardcover:book:1","title":"Book 1","authors":["Writer"]});
        let option = json!({"ref":"hardcover:series:5","title":"Series","type":"book_series","rootProviderId":"1"});
        let plan = service.resolve_option(&root, &option, "en").unwrap();
        assert_eq!(plan["complete"], false);
        assert_eq!(plan["diagnostics"][0]["code"], "pagination-repeated");
    }

    #[test]
    fn request_expansion_materializes_each_title_and_supports_selection() {
        let conn = Connection::open_in_memory().unwrap();
        Library::initialize(&conn).unwrap();
        let lib = Library::new(&conn);
        let root = lib
            .catalog("movie", "tmdb", "7", "Root", Some(&movie(7)), true)
            .unwrap();
        let plan = json!({
            "ref":"tmdb:collection:99","title":"Saga","complete":true,"expectedCount":2,
            "members":[movie(7), {"kind":"movie","provider":"tmdb","providerId":"8","title":"Next","ref":"tmdb:movie:8"}]
        });
        let expanded = expand_request(
            &conn,
            &Principal::new(4, true, false).unwrap(),
            root,
            &plan,
            false,
            None,
        )
        .unwrap();
        assert_eq!(expanded.request_ids.len(), 2);
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM catalog ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let selected = expand_request(
            &conn,
            &Principal::new(5, true, false).unwrap(),
            root,
            &plan,
            false,
            Some(&[ids[1]]),
        )
        .unwrap();
        assert_eq!(selected.request_ids.len(), 1);
        assert!(conn.query_row("SELECT source_complete FROM collection c JOIN collection_request g ON g.collection_id=c.id WHERE g.id=?", [selected.group_id], |row| row.get::<_, i64>(0)).unwrap() != 0);
    }

    #[test]
    fn invalid_selection_and_missing_hardcover_key_are_typed_errors() {
        let conn = Connection::open_in_memory().unwrap();
        Library::initialize(&conn).unwrap();
        let lib = Library::new(&conn);
        let root = lib
            .catalog("movie", "tmdb", "7", "Root", Some(&movie(7)), true)
            .unwrap();
        let plan = json!({"ref":"tmdb:collection:99","title":"Saga","complete":true,"expectedCount":1,"members":[movie(7)]});
        assert_eq!(
            expand_request(
                &conn,
                &Principal::new(4, true, false).unwrap(),
                root,
                &plan,
                false,
                Some(&[999])
            )
            .unwrap_err()
            .status(),
            400
        );

        let service = Collections::with_transport(
            crate::catalog::Catalog::with_transport(
                "key".into(),
                Arc::new(FixtureCatalog::new(vec![])),
            ),
            String::new(),
            Arc::new(FixtureHardcover::new(vec![])),
        );
        let error = service
            .resolve_option(
                &json!({"kind":"book","title":"One"}),
                &json!({"ref":"hardcover:series:5","title":"Series","type":"book_series"}),
                "en",
            )
            .unwrap_err();
        assert_eq!(error.status(), 503);
    }
}
