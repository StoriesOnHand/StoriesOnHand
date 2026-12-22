//! Discovery adapters and pure recommendation ranking.

use std::cmp::Ordering;
use std::collections::HashSet;

use serde_json::Value;

use crate::catalog::{Catalog, CatalogError, normalize_video};
use crate::taste::{identity, matched_genres, profile};

/// Fetch a popular catalog page using the same adapters and normalization as search.
///
/// TMDB never receives `include_adult=true`: mature rows are also rejected by the
/// shared video normalizer. `allow_mature` is retained for API parity with the
/// Python catalog and for reading providers that can support it in the future.
pub fn discover(
    catalog: &Catalog,
    kind: &str,
    allow_mature: bool,
) -> Result<Vec<Value>, CatalogError> {
    let _ = allow_mature;
    if matches!(kind, "book" | "audiobook" | "comic") {
        let query = if kind == "comic" {
            "subject:comics"
        } else {
            "subject:fiction"
        };
        return catalog.book_search(query, kind);
    }
    if !matches!(kind, "movie" | "tv" | "anime") {
        return Err(CatalogError::InvalidKind);
    }

    let source = if kind == "movie" { "movie" } else { "tv" };
    let mut params = vec![
        ("include_adult", "false".to_string()),
        ("sort_by", "popularity.desc".to_string()),
    ];
    if kind == "anime" {
        params.push(("with_original_language", "ja".to_string()));
        params.push(("with_genres", "16".to_string()));
    }
    let result = catalog.tmdb(&format!("discover/{source}"), &params)?;
    Ok(result
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| normalize_video(row, Some(source)))
        .filter(|item| kind != "anime" || item.get("kind").and_then(Value::as_str) == Some("anime"))
        .collect())
}

pub fn discover_with_plan(
    catalog: &Catalog,
    kind: &str,
    endpoint: &str,
    params: &serde_json::Map<String, Value>,
) -> Result<Vec<Value>, CatalogError> {
    if !matches!(kind, "movie" | "tv" | "anime") {
        return Err(CatalogError::InvalidKind);
    }
    let pairs: Vec<(&str, String)> = params
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (key.as_str(), text)
        })
        .collect();
    let result = catalog.tmdb(endpoint, &pairs)?;
    Ok(result
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| normalize_video(row, Some(if kind == "movie" { "movie" } else { "tv" })))
        .filter(|item| kind != "anime" || item.get("kind").and_then(Value::as_str) == Some("anime"))
        .collect())
}

/// Rank already-fetched candidates against history without I/O or shared state.
///
/// Rejected history entries are always removed. When supplied, `hide_requested`
/// contains candidate identities (normally their `ref` values) to remove as well.
/// Duplicate candidates keep their first occurrence, matching Python's ranker.
pub fn recommend(
    candidates: &[Value],
    history: &[Value],
    hide_requested: Option<&HashSet<String>>,
) -> Vec<Value> {
    let weights = profile(history);
    let rejected: HashSet<String> = history
        .iter()
        .filter(|item| item.get("feedback").and_then(Value::as_i64) == Some(-1))
        .map(identity)
        .collect();
    let mut seen = HashSet::new();
    let mut ranked = Vec::new();

    for item in candidates {
        let key = identity(item);
        if !seen.insert(key.clone())
            || rejected.contains(&key)
            || hide_requested.is_some_and(|hidden| hidden.contains(&key))
        {
            continue;
        }
        let score: i64 = matched_genres(item)
            .iter()
            .map(|genre| weights.get(genre).copied().unwrap_or(0))
            .sum();
        let rating = item.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
        ranked.push((score, rating, item.clone()));
    }

    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.partial_cmp(&left.1).unwrap_or(Ordering::Equal))
    });
    ranked.into_iter().map(|(_, _, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::{discover, recommend};
    use crate::catalog::{Catalog, CatalogTransport, HttpRequest, HttpResponse, TransportError};
    use serde_json::{Value, json};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FixtureTransport {
        responses: Mutex<Vec<Result<HttpResponse, TransportError>>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl FixtureTransport {
        fn from_json(value: Value) -> Self {
            Self {
                responses: Mutex::new(vec![Ok(HttpResponse {
                    status: 200,
                    body: value.to_string(),
                })]),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl CatalogTransport for FixtureTransport {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            self.requests.lock().unwrap().push(request.clone());
            self.responses.lock().unwrap().remove(0)
        }
    }

    #[test]
    fn discover_uses_tmdb_discover_and_catalog_video_shape() {
        let transport = Arc::new(FixtureTransport::from_json(json!({"results": [
            {"id": 11, "title": "Arrival", "release_date": "2016-11-11",
             "poster_path": "/p.jpg", "overview": "First contact", "vote_average": 7.6,
             "original_language": "en", "genre_ids": [18, 878], "adult": false},
            {"id": 12, "title": "Adult", "adult": true}
        ]})));
        let catalog = Catalog::with_transport("key".into(), transport.clone());

        let items = discover(&catalog, "movie", false).unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["provider"], "tmdb");
        assert_eq!(items[0]["providerId"], "11");
        assert_eq!(items[0]["kind"], "movie");
        assert_eq!(items[0]["cover"], "https://image.tmdb.org/t/p/w342/p.jpg");
        assert_eq!(items[0]["description"], "First contact");
        assert_eq!(items[0]["genreIds"], json!([18, 878]));
        assert_eq!(items[0]["ref"], "tmdb:movie:11");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert!(request.url.contains("/discover/movie"));
        assert!(request.url.contains("include_adult=false"));
        assert!(request.url.contains("sort_by=popularity.desc"));
    }

    #[test]
    fn discover_anime_adds_tmdb_filters() {
        let transport = Arc::new(FixtureTransport::from_json(json!({"results": [
            {"id": 7, "name": "Anime", "original_language": "ja", "genre_ids": [16], "adult": false}
        ]})));
        let catalog = Catalog::with_transport("key".into(), transport.clone());

        let items = discover(&catalog, "anime", false).unwrap();

        assert_eq!(items[0]["kind"], "anime");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert!(request.url.contains("/discover/tv"));
        assert!(request.url.contains("with_original_language=ja"));
        assert!(request.url.contains("with_genres=16"));
    }

    #[test]
    fn discover_books_reuses_catalog_book_search() {
        let transport = Arc::new(FixtureTransport::from_json(json!({"docs": [
            {"key": "/works/OL1W", "title": "A Book"}
        ]})));
        let catalog = Catalog::with_transport(String::new(), transport.clone());

        let items = discover(&catalog, "book", false).unwrap();

        assert_eq!(items[0]["provider"], "openlibrary");
        assert_eq!(items[0]["providerId"], "OL1W");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert!(request.url.contains("q=subject%3Afiction"));
    }

    #[test]
    fn recommend_scores_history_deduplicates_and_hides_explicit_refs() {
        let history = vec![
            json!({"ref": "seen", "genreIds": [878], "feedback": 1}),
            json!({"ref": "disliked", "genreIds": [27], "feedback": -1}),
        ];
        let candidates = vec![
            json!({"ref": "low", "genreIds": [], "rating": 9.0}),
            json!({"ref": "match", "genreIds": [10765], "rating": 7.0}),
            json!({"ref": "hidden", "genreIds": [878], "rating": 10.0}),
            json!({"ref": "disliked", "genreIds": [878], "rating": 10.0}),
            json!({"ref": "match", "genreIds": [10765], "rating": 10.0}),
        ];
        let hidden = HashSet::from(["hidden".to_string()]);

        let ranked = recommend(&candidates, &history, Some(&hidden));

        assert_eq!(
            ranked
                .iter()
                .map(|item| item["ref"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["match", "low"]
        );
    }
}
