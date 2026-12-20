//! DB-backed bulk catalog selection, planning, and mutation.
//!
//! Network, download, and filesystem work deliberately remains with callers.
//! This module provides the transactional boundary used by bulk-library routes.

use std::collections::BTreeSet;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::auth::User;
use crate::content_policy::KINDS;
use crate::profiles::Profiles;

pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BulkLibraryError {
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
}

impl BulkLibraryError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(message)
            | Self::Invalid(message)
            | Self::Conflict(message)
            | Self::Internal(message) => message,
        }
    }
}

fn internal(error: impl std::fmt::Display) -> BulkLibraryError {
    BulkLibraryError::Internal(error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSelection {
    pub ids: Vec<i64>,
    pub kind: Option<String>,
    pub provider: Option<String>,
    pub query: String,
    pub limit: i64,
    pub offset: i64,
}

impl CatalogSelection {
    pub fn parse(value: &Value) -> Result<Self, BulkLibraryError> {
        let object = value
            .as_object()
            .ok_or_else(|| BulkLibraryError::Invalid("Choose catalog titles to manage.".into()))?;
        let ids = match object.get("ids") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(values)) if values.len() <= 10_000 => {
                let mut result = Vec::new();
                for value in values {
                    let identity = value.as_i64().filter(|id| *id > 0).ok_or_else(|| {
                        BulkLibraryError::Invalid("Choose valid catalog titles.".into())
                    })?;
                    if !result.contains(&identity) {
                        result.push(identity);
                    }
                }
                result
            }
            _ => {
                return Err(BulkLibraryError::Invalid(
                    "Choose valid catalog titles.".into(),
                ));
            }
        };
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty() && *kind != "all")
            .map(str::to_string);
        if kind.as_deref().is_some_and(|kind| !KINDS.contains(&kind)) {
            return Err(BulkLibraryError::Invalid(
                "Choose a supported media type.".into(),
            ));
        }
        let provider = object
            .get("provider")
            .and_then(Value::as_str)
            .filter(|provider| !provider.is_empty() && *provider != "all")
            .map(str::to_string);
        if provider
            .as_deref()
            .is_some_and(|provider| provider.len() > 100 || provider.contains(['\0', '\n', '\r']))
        {
            return Err(BulkLibraryError::Invalid(
                "Choose a catalog provider.".into(),
            ));
        }
        let query = object
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .take(200)
            .collect();
        let limit = integer(object.get("limit"), DEFAULT_LIMIT)?;
        let offset = integer(object.get("offset"), 0)?;
        if !(1..=MAX_LIMIT).contains(&limit) || !(0..=1_000_000).contains(&offset) {
            return Err(BulkLibraryError::Invalid(
                "Choose a page of 1 to 500 catalog titles.".into(),
            ));
        }
        Ok(Self {
            ids,
            kind,
            provider,
            query,
            limit,
            offset,
        })
    }

    fn predicate(&self) -> (String, Vec<SqlValue>) {
        let mut clauses = Vec::new();
        let mut values = Vec::new();
        if !self.ids.is_empty() {
            clauses.push(format!("c.id IN ({})", vec!["?"; self.ids.len()].join(",")));
            values.extend(self.ids.iter().copied().map(SqlValue::Integer));
        }
        if let Some(kind) = &self.kind {
            clauses.push("c.kind=?".to_string());
            values.push(SqlValue::Text(kind.clone()));
        }
        if let Some(provider) = &self.provider {
            clauses.push("c.provider=?".to_string());
            values.push(SqlValue::Text(provider.clone()));
        }
        if !self.query.is_empty() {
            clauses.push(
                "(lower(c.title) LIKE ? ESCAPE '\\' OR lower(c.provider_id) LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            let pattern = format!("%{}%", escape_like(&self.query.to_lowercase()));
            values.push(SqlValue::Text(pattern.clone()));
            values.push(SqlValue::Text(pattern));
        }
        (
            if clauses.is_empty() {
                "1=1".into()
            } else {
                clauses.join(" AND ")
            },
            values,
        )
    }
}

fn integer(value: Option<&Value>, default: i64) -> Result<i64, BulkLibraryError> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(value)) => value
            .as_i64()
            .ok_or_else(|| BulkLibraryError::Invalid("Choose whole-number page bounds.".into())),
        _ => Err(BulkLibraryError::Invalid(
            "Choose whole-number page bounds.".into(),
        )),
    }
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn table_exists(db: &Connection, table: &str) -> Result<bool, BulkLibraryError> {
    db.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
        [table],
        |_| Ok(()),
    )
    .optional()
    .map(|value| value.is_some())
    .map_err(internal)
}

pub struct BulkLibrary<'a> {
    pub db: &'a Connection,
}

impl<'a> BulkLibrary<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, BulkLibraryError> {
        if !table_exists(db, "catalog")? {
            return Err(BulkLibraryError::Internal(
                "The catalog database is unavailable.".into(),
            ));
        }
        Ok(Self { db })
    }

    fn admin(&self, actor: &User) -> Result<(), BulkLibraryError> {
        if !actor.is_admin {
            return Err(BulkLibraryError::Forbidden(
                "Only administrators can manage the library in bulk.".into(),
            ));
        }
        if table_exists(self.db, "gather_user")? {
            let live: Option<(i64, i64, Option<i64>)> = self
                .db
                .query_row(
                    "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                    [actor.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            if !matches!(live, Some((admin, 0, None)) if admin != 0) {
                return Err(BulkLibraryError::Forbidden(
                    "Administrator access is required.".into(),
                ));
            }
        }
        Ok(())
    }

    /// Filter catalog rows and return stable counts plus one bounded page.
    pub fn select(&self, value: &Value) -> Result<Value, BulkLibraryError> {
        let selection = CatalogSelection::parse(value)?;
        let (predicate, values) = selection.predicate();
        let total: i64 = self
            .db
            .query_row(
                &format!("SELECT count(*) FROM catalog c WHERE {predicate}"),
                params_from_iter(values.iter()),
                |row| row.get(0),
            )
            .map_err(internal)?;
        let mut count_statement = self
            .db
            .prepare(&format!(
                "SELECT c.kind,count(*) FROM catalog c WHERE {predicate} GROUP BY c.kind ORDER BY c.kind"
            ))
            .map_err(internal)?;
        let count_rows = count_statement
            .query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let mut counts = Map::new();
        for kind in KINDS {
            counts.insert(kind.into(), json!(0));
        }
        for (kind, count) in count_rows {
            counts.insert(kind, json!(count));
        }
        let has_requests = table_exists(self.db, "request")?;
        let has_members = table_exists(self.db, "collection_member")?;
        let request_count = if has_requests {
            "(SELECT count(*) FROM request r WHERE r.catalog_id=c.id)"
        } else {
            "0"
        };
        let collection_count = if has_members {
            "(SELECT count(*) FROM collection_member m WHERE m.catalog_id=c.id)"
        } else {
            "0"
        };
        let sql = format!(
            "SELECT c.id,c.kind,c.provider,c.provider_id,c.title,c.metadata,{request_count},{collection_count} \
             FROM catalog c WHERE {predicate} ORDER BY lower(c.title),c.id LIMIT ? OFFSET ?"
        );
        let mut page_values = values;
        page_values.push(SqlValue::Integer(selection.limit));
        page_values.push(SqlValue::Integer(selection.offset));
        let mut statement = self.db.prepare(&sql).map_err(internal)?;
        let items = statement
            .query_map(params_from_iter(page_values.iter()), |row| {
                let raw: String = row.get(5)?;
                let metadata = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "id": row.get::<_, i64>(0)?, "kind": row.get::<_, String>(1)?,
                    "provider": row.get::<_, String>(2)?, "providerId": row.get::<_, String>(3)?,
                    "title": row.get::<_, String>(4)?, "metadata": metadata,
                    "requestCount": row.get::<_, i64>(6)?, "collectionCount": row.get::<_, i64>(7)?
                }))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        Ok(json!({
            "items": items, "counts": counts, "total": total,
            "limit": selection.limit, "offset": selection.offset,
            "hasMore": selection.offset + selection.limit < total
        }))
    }

    /// Validate a proposed operation and report exact impact without writing.
    pub fn preview(&self, actor: &User, body: &Value) -> Result<Value, BulkLibraryError> {
        self.admin(actor)?;
        let operation = BulkOperation::parse(self.db, body)?;
        let ids = self.resolve_ids(&operation.selection)?;
        self.validate_operation(&operation, &ids)?;
        Ok(summary(&operation, &ids, true, 0, 0))
    }

    /// Revalidate and apply a proposed operation in one immediate transaction.
    pub fn apply(&self, actor: &User, body: &Value) -> Result<Value, BulkLibraryError> {
        self.admin(actor)?;
        let operation = BulkOperation::parse(self.db, body)?;
        let ids = self.resolve_ids(&operation.selection)?;
        if ids.is_empty() {
            return Err(BulkLibraryError::Invalid(
                "Choose at least one catalog title.".into(),
            ));
        }
        self.validate_operation(&operation, &ids)?;
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            self.admin(actor)?;
            let current = self.resolve_ids(&operation.selection)?;
            if current != ids {
                return Err(BulkLibraryError::Conflict(
                    "The selected catalog titles changed. Preview the bulk update again.".into(),
                ));
            }
            self.mutate(&operation, &ids)
        })();
        match result {
            Ok((changed, related)) => {
                self.db.execute_batch("COMMIT").map_err(internal)?;
                Ok(summary(&operation, &ids, false, changed, related))
            }
            Err(error) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    pub fn add_collection(
        &self,
        actor: &User,
        title: &str,
        catalog_ids: &[i64],
        expected_count: Option<i64>,
        source_complete: bool,
    ) -> Result<Value, BulkLibraryError> {
        self.admin(actor)?;
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 500 {
            return Err(BulkLibraryError::Invalid(
                "Enter a collection title.".into(),
            ));
        }
        let ids = checked_ids(catalog_ids)?;
        if ids.is_empty() || ids.len() > 1000 {
            return Err(BulkLibraryError::Invalid(
                "A collection needs 1 to 1,000 catalog titles.".into(),
            ));
        }
        let expected = expected_count.unwrap_or(ids.len() as i64);
        if expected < ids.len() as i64 || expected > 1000 {
            return Err(BulkLibraryError::Invalid(
                "The expected collection size cannot be smaller than its catalog titles.".into(),
            ));
        }
        if source_complete && expected != ids.len() as i64 {
            return Err(BulkLibraryError::Invalid(
                "A complete catalog requires every expected member".into(),
            ));
        }
        self.ensure_catalog_ids(&ids)?;
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            self.admin(actor)?;
            self.db
                .execute(
                    "INSERT INTO collection(title,expected_count,source_complete) VALUES(?,?,?)",
                    params![title, expected, source_complete as i64],
                )
                .map_err(internal)?;
            let collection_id = self.db.last_insert_rowid();
            for (position, catalog_id) in ids.iter().enumerate() {
                self.db.execute(
                    "INSERT INTO collection_member(collection_id,catalog_id,position) VALUES(?,?,?)",
                    params![collection_id, catalog_id, position as i64],
                ).map_err(internal)?;
            }
            Ok(collection_id)
        })();
        match result {
            Ok(collection_id) => {
                self.db.execute_batch("COMMIT").map_err(internal)?;
                Ok(
                    json!({"ok":true,"collectionId":collection_id,"titles":ids.len(),"message":"Collection added."}),
                )
            }
            Err(error) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    pub fn delete_collections(
        &self,
        actor: &User,
        collection_ids: &[i64],
    ) -> Result<Value, BulkLibraryError> {
        self.admin(actor)?;
        let ids = checked_ids(collection_ids)?;
        if ids.is_empty() {
            return Err(BulkLibraryError::Invalid(
                "Choose collections to delete.".into(),
            ));
        }
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            self.admin(actor)?;
            let mut deleted = 0;
            for identity in ids {
                let requested: Option<i64> = if table_exists(self.db, "collection_request")? {
                    self.db
                        .query_row(
                            "SELECT 1 FROM collection_request WHERE collection_id=?",
                            [identity],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(internal)?
                } else {
                    None
                };
                if requested.is_some() {
                    return Err(BulkLibraryError::Conflict(
                        "Delete collection requests before deleting their collections.".into(),
                    ));
                }
                self.db
                    .execute(
                        "DELETE FROM collection_member WHERE collection_id=?",
                        [identity],
                    )
                    .map_err(internal)?;
                deleted += self
                    .db
                    .execute("DELETE FROM collection WHERE id=?", [identity])
                    .map_err(internal)?;
            }
            Ok(deleted)
        })();
        match result {
            Ok(deleted) => {
                self.db.execute_batch("COMMIT").map_err(internal)?;
                Ok(
                    json!({"ok":true,"deleted":deleted,"message":format!("Deleted {deleted} collections.")}),
                )
            }
            Err(error) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    fn resolve_ids(&self, selection: &CatalogSelection) -> Result<Vec<i64>, BulkLibraryError> {
        let (predicate, values) = selection.predicate();
        let mut statement = self
            .db
            .prepare(&format!(
                "SELECT c.id FROM catalog c WHERE {predicate} ORDER BY c.id LIMIT 10001"
            ))
            .map_err(internal)?;
        let ids = statement
            .query_map(params_from_iter(values.iter()), |row| row.get(0))
            .map_err(internal)?
            .collect::<Result<Vec<i64>, _>>()
            .map_err(internal)?;
        if ids.len() > 10_000 {
            return Err(BulkLibraryError::Invalid(
                "Bulk updates are limited to 10,000 catalog titles.".into(),
            ));
        }
        Ok(ids)
    }

    fn ensure_catalog_ids(&self, ids: &[i64]) -> Result<(), BulkLibraryError> {
        for identity in ids {
            let found = self
                .db
                .query_row("SELECT 1 FROM catalog WHERE id=?", [identity], |_| Ok(()))
                .optional()
                .map_err(internal)?;
            if found.is_none() {
                return Err(BulkLibraryError::Invalid(
                    "Choose valid catalog titles.".into(),
                ));
            }
        }
        Ok(())
    }

    fn validate_operation(
        &self,
        operation: &BulkOperation,
        ids: &[i64],
    ) -> Result<(), BulkLibraryError> {
        if ids.is_empty() {
            return Err(BulkLibraryError::Invalid(
                "Choose at least one catalog title.".into(),
            ));
        }
        match &operation.change {
            BulkChange::Monitor(_) => {
                if !table_exists(self.db, "acquisition_job")? {
                    return Err(BulkLibraryError::Invalid(
                        "Monitoring is not available for these titles.".into(),
                    ));
                }
            }
            BulkChange::Profile(profile_id) => {
                Profiles::new(self.db).map_err(|error| internal(error.message()))?;
                let kinds = self.kinds(ids)?;
                for kind in kinds {
                    if !matches!(kind.as_str(), "movie" | "tv" | "anime") {
                        return Err(BulkLibraryError::Invalid(
                            "Quality profiles apply to video titles.".into(),
                        ));
                    }
                    Profiles::new(self.db)
                        .map_err(|error| internal(error.message()))?
                        .validate(&kind, *profile_id)
                        .map_err(|error| BulkLibraryError::Invalid(error.message().into()))?;
                }
            }
            BulkChange::Folder(folder_id) => {
                if let Some(folder_id) = folder_id {
                    for kind in self.kinds(ids)? {
                        let found: Option<String> = self
                            .db
                            .query_row(
                                "SELECT kind FROM library_folder WHERE id=?",
                                [folder_id],
                                |row| row.get(0),
                            )
                            .optional()
                            .map_err(internal)?;
                        if found.as_deref() != Some(kind.as_str()) {
                            return Err(BulkLibraryError::Invalid(
                                "Choose a library folder for every selected media type.".into(),
                            ));
                        }
                    }
                }
            }
            BulkChange::SeasonPolicy(policy) => {
                validate_season_policy(policy)?;
                if self
                    .kinds(ids)?
                    .iter()
                    .any(|kind| !matches!(kind.as_str(), "tv" | "anime"))
                {
                    return Err(BulkLibraryError::Invalid(
                        "Season monitoring applies to shows and anime.".into(),
                    ));
                }
            }
            BulkChange::AddToCollection(collection_id) => {
                let found = self
                    .db
                    .query_row(
                        "SELECT 1 FROM collection WHERE id=?",
                        [collection_id],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(internal)?;
                if found.is_none() {
                    return Err(BulkLibraryError::Invalid(
                        "Choose an existing collection.".into(),
                    ));
                }
            }
            BulkChange::RemoveFromCollections => {}
        }
        Ok(())
    }

    fn kinds(&self, ids: &[i64]) -> Result<BTreeSet<String>, BulkLibraryError> {
        let mut kinds = BTreeSet::new();
        for identity in ids {
            let kind: String = self
                .db
                .query_row("SELECT kind FROM catalog WHERE id=?", [identity], |row| {
                    row.get(0)
                })
                .map_err(internal)?;
            kinds.insert(kind);
        }
        Ok(kinds)
    }

    fn mutate(
        &self,
        operation: &BulkOperation,
        ids: &[i64],
    ) -> Result<(usize, usize), BulkLibraryError> {
        match &operation.change {
            BulkChange::Monitor(monitored) => {
                let mut changed = 0;
                for id in ids {
                    changed += self.db.execute(
                        "UPDATE acquisition_job SET state=? WHERE catalog_id=? AND detached=0 AND state NOT IN ('downloading','importing','submitting','available','ready','removed')",
                        params![if *monitored { "monitoring" } else { "paused" }, id],
                    ).map_err(internal)?;
                }
                Ok((changed, 0))
            }
            BulkChange::Profile(profile_id) => self.update_request_options(
                ids,
                "profileId",
                profile_id.map(Value::from).unwrap_or(Value::Null),
            ),
            BulkChange::Folder(folder_id) => self.update_request_options(
                ids,
                "folderId",
                folder_id.map(Value::from).unwrap_or(Value::Null),
            ),
            BulkChange::SeasonPolicy(policy) => {
                self.db
                    .execute_batch(crate::seasons::SCHEMA)
                    .map_err(internal)?;
                let mut changed = 0;
                for catalog_id in ids {
                    let mut statement = self
                        .db
                        .prepare("SELECT id FROM request WHERE catalog_id=?")
                        .map_err(internal)?;
                    let requests = statement
                        .query_map([catalog_id], |row| row.get::<_, i64>(0))
                        .map_err(internal)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(internal)?;
                    for request_id in requests {
                        self.db.execute(
                            "INSERT INTO request_tv_scope(request_id,policy) VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy",
                            params![request_id, policy.to_string()],
                        ).map_err(internal)?;
                        changed += 1;
                    }
                }
                Ok((changed, 0))
            }
            BulkChange::AddToCollection(collection_id) => {
                let next: i64 = self.db.query_row("SELECT coalesce(max(position)+1,0) FROM collection_member WHERE collection_id=?", [collection_id], |row| row.get(0)).map_err(internal)?;
                let mut changed = 0;
                for (offset, catalog_id) in ids.iter().enumerate() {
                    changed += self.db.execute(
                        "INSERT OR IGNORE INTO collection_member(collection_id,catalog_id,position) VALUES(?,?,?)",
                        params![collection_id, catalog_id, next + offset as i64],
                    ).map_err(internal)?;
                }
                let total: i64 = self
                    .db
                    .query_row(
                        "SELECT count(*) FROM collection_member WHERE collection_id=?",
                        [collection_id],
                        |row| row.get(0),
                    )
                    .map_err(internal)?;
                self.db.execute("UPDATE collection SET expected_count=max(coalesce(expected_count,0),?),source_complete=0 WHERE id=?", params![total, collection_id]).map_err(internal)?;
                Ok((changed, 1))
            }
            BulkChange::RemoveFromCollections => {
                let mut affected = BTreeSet::new();
                let mut changed = 0;
                for catalog_id in ids {
                    let mut statement = self
                        .db
                        .prepare("SELECT collection_id FROM collection_member WHERE catalog_id=?")
                        .map_err(internal)?;
                    affected.extend(
                        statement
                            .query_map([catalog_id], |row| row.get::<_, i64>(0))
                            .map_err(internal)?
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(internal)?,
                    );
                    changed += self
                        .db
                        .execute(
                            "DELETE FROM collection_member WHERE catalog_id=?",
                            [catalog_id],
                        )
                        .map_err(internal)?;
                }
                for collection_id in &affected {
                    let members = self.db.prepare("SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position").and_then(|mut statement| statement.query_map([collection_id], |row| row.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()).map_err(internal)?;
                    for (position, catalog_id) in members.iter().enumerate() {
                        self.db.execute("UPDATE collection_member SET position=? WHERE collection_id=? AND catalog_id=?", params![position as i64, collection_id, catalog_id]).map_err(internal)?;
                    }
                    self.db.execute("UPDATE collection SET source_complete=0,expected_count=max(coalesce(expected_count,0),?) WHERE id=?", params![members.len() as i64, collection_id]).map_err(internal)?;
                }
                Ok((changed, affected.len()))
            }
        }
    }

    fn update_request_options(
        &self,
        ids: &[i64],
        key: &str,
        value: Value,
    ) -> Result<(usize, usize), BulkLibraryError> {
        self.db
            .execute_batch(crate::request_options::SCHEMA)
            .map_err(internal)?;
        let mut changed = 0;
        for catalog_id in ids {
            let mut statement = self
                .db
                .prepare("SELECT id,variant,edition FROM request WHERE catalog_id=?")
                .map_err(internal)?;
            let requests = statement
                .query_map([catalog_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(internal)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(internal)?;
            for (request_id, variant, edition) in requests {
                let raw: Option<String> = self
                    .db
                    .query_row(
                        "SELECT settings FROM request_options WHERE request_id=?",
                        [request_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(internal)?;
                let mut settings = raw
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({"variant":variant,"profileId":null,"folderId":null}));
                settings[key] = value.clone();
                if edition != "any" {
                    settings["edition"] = json!(edition);
                }
                self.db.execute("INSERT INTO request_options(request_id,settings) VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET settings=excluded.settings", params![request_id, settings.to_string()]).map_err(internal)?;
                changed += 1;
            }
        }
        Ok((changed, 0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BulkChange {
    Monitor(bool),
    Profile(Option<i64>),
    Folder(Option<i64>),
    SeasonPolicy(Value),
    AddToCollection(i64),
    RemoveFromCollections,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BulkOperation {
    pub selection: CatalogSelection,
    pub change: BulkChange,
}

impl BulkOperation {
    pub fn parse(_db: &Connection, body: &Value) -> Result<Self, BulkLibraryError> {
        let object = body
            .as_object()
            .ok_or_else(|| BulkLibraryError::Invalid("Choose a bulk library update.".into()))?;
        let selection = CatalogSelection::parse(object.get("selection").unwrap_or(body))?;
        let changes = object
            .get("changes")
            .and_then(Value::as_object)
            .unwrap_or(object);
        let mut parsed = Vec::new();
        if let Some(value) = changes.get("monitor") {
            parsed.push(BulkChange::Monitor(value.as_bool().ok_or_else(|| {
                BulkLibraryError::Invalid("Choose whether to monitor the selected titles.".into())
            })?));
        }
        for (key, profile) in [("profileId", true), ("folderId", false)] {
            if let Some(value) = changes.get(key) {
                let id = if value.is_null() {
                    None
                } else {
                    Some(value.as_i64().filter(|id| *id > 0).ok_or_else(|| {
                        BulkLibraryError::Invalid(
                            if profile {
                                "Choose a quality profile."
                            } else {
                                "Choose a library folder."
                            }
                            .into(),
                        )
                    })?)
                };
                parsed.push(if profile {
                    BulkChange::Profile(id)
                } else {
                    BulkChange::Folder(id)
                });
            }
        }
        if let Some(value) = changes.get("seasonPolicy") {
            parsed.push(BulkChange::SeasonPolicy(value.clone()));
        }
        if let Some(value) = changes.get("addToCollection") {
            parsed.push(BulkChange::AddToCollection(
                value.as_i64().filter(|id| *id > 0).ok_or_else(|| {
                    BulkLibraryError::Invalid("Choose an existing collection.".into())
                })?,
            ));
        }
        if changes
            .get("removeFromCollections")
            .and_then(Value::as_bool)
            == Some(true)
        {
            parsed.push(BulkChange::RemoveFromCollections);
        }
        if parsed.len() != 1 {
            return Err(BulkLibraryError::Invalid(
                "Choose exactly one bulk library update.".into(),
            ));
        }
        Ok(Self {
            selection,
            change: parsed.remove(0),
        })
    }
}

fn validate_season_policy(policy: &Value) -> Result<(), BulkLibraryError> {
    let object = policy.as_object().ok_or_else(|| {
        BulkLibraryError::Invalid("Choose seasons or episodes to monitor.".into())
    })?;
    let mode = object.get("mode").and_then(Value::as_str).unwrap_or("");
    if !matches!(mode, "all" | "future" | "selected") {
        return Err(BulkLibraryError::Invalid(
            "Choose seasons or episodes to monitor.".into(),
        ));
    }
    if mode == "selected" {
        let valid = object
            .get("seasons")
            .and_then(Value::as_array)
            .is_some_and(|values| {
                values.len() <= 500
                    && values.iter().all(|value| {
                        value
                            .as_i64()
                            .is_some_and(|number| (0..=10_000).contains(&number))
                    })
            });
        if !valid {
            return Err(BulkLibraryError::Invalid(
                "Choose seasons or episodes to monitor.".into(),
            ));
        }
    }
    Ok(())
}

fn checked_ids(ids: &[i64]) -> Result<Vec<i64>, BulkLibraryError> {
    if ids.len() > 10_000 || ids.iter().any(|identity| *identity < 1) {
        return Err(BulkLibraryError::Invalid(
            "Choose valid catalog titles.".into(),
        ));
    }
    let mut result = Vec::new();
    for identity in ids {
        if !result.contains(identity) {
            result.push(*identity);
        }
    }
    Ok(result)
}

fn summary(
    operation: &BulkOperation,
    ids: &[i64],
    dry_run: bool,
    changed: usize,
    related: usize,
) -> Value {
    let action = match operation.change {
        BulkChange::Monitor(_) => "monitor",
        BulkChange::Profile(_) => "profile",
        BulkChange::Folder(_) => "folder",
        BulkChange::SeasonPolicy(_) => "seasonPolicy",
        BulkChange::AddToCollection(_) => "addToCollection",
        BulkChange::RemoveFromCollections => "removeFromCollections",
    };
    json!({
        "ok": true, "dryRun": dry_run, "action": action, "selected": ids.len(),
        "changed": if dry_run { ids.len() } else { changed }, "related": related,
        "catalogIds": ids,
        "message": if dry_run { format!("Preview: {} catalog titles selected. No changes were made.", ids.len()) } else { format!("Updated {changed} library records for {} catalog titles.", ids.len()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(admin: bool) -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: admin,
            can_request: true,
        }
    }

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT); INSERT INTO catalog VALUES(1,'movie','tmdb','1','Arrival','{}'),(2,'movie','tmdb','2','Harry Potter','{}'),(3,'tv','tmdb','3','Arcane','{}'); CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT); INSERT INTO request VALUES(10,1,1,'standard','any'),(11,1,2,'standard','any'),(12,1,3,'standard','any'); CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,state TEXT,detached INTEGER); INSERT INTO acquisition_job VALUES(1,1,'waiting',0),(2,2,'waiting',0),(3,3,'downloading',0); CREATE TABLE collection(id INTEGER PRIMARY KEY,title TEXT,expected_count INTEGER,source_complete INTEGER); CREATE TABLE collection_member(collection_id INTEGER,catalog_id INTEGER,position INTEGER,PRIMARY KEY(collection_id,catalog_id),UNIQUE(collection_id,position));").unwrap();
        db
    }

    #[test]
    fn selection_filters_counts_and_pages_catalog() {
        let db = fixture();
        let service = BulkLibrary::new(&db).unwrap();
        let page = service
            .select(&json!({"kind":"movie","query":"arr","limit":1,"offset":0}))
            .unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["counts"]["movie"], 2);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["hasMore"], true);
    }

    #[test]
    fn preview_is_read_only_and_monitor_update_skips_active_jobs() {
        let db = fixture();
        let service = BulkLibrary::new(&db).unwrap();
        let body = json!({"selection":{"ids":[1,3]},"changes":{"monitor":true}});
        let preview = service.preview(&actor(true), &body).unwrap();
        assert_eq!(preview["dryRun"], true);
        assert_eq!(preview["selected"], 2);
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            "waiting"
        );
        let result = service.apply(&actor(true), &body).unwrap();
        assert_eq!(result["changed"], 1);
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            "monitoring"
        );
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=3", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            "downloading"
        );
    }

    #[test]
    fn profile_folder_and_season_updates_preserve_request_shape() {
        let db = fixture();
        Profiles::new(&db).unwrap();
        let profile: i64 = db
            .query_row(
                "SELECT profile_id FROM profile_default WHERE kind='movie'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let service = BulkLibrary::new(&db).unwrap();
        service
            .apply(
                &actor(true),
                &json!({"selection":{"ids":[1,2]},"changes":{"profileId":profile}}),
            )
            .unwrap();
        let settings: String = db
            .query_row(
                "SELECT settings FROM request_options WHERE request_id=10",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&settings).unwrap()["profileId"],
            profile
        );
        let season = json!({"mode":"selected","seasons":[1,2],"futureSeasons":false});
        service
            .apply(
                &actor(true),
                &json!({"selection":{"ids":[3]},"changes":{"seasonPolicy":season}}),
            )
            .unwrap();
        let stored: String = db
            .query_row(
                "SELECT policy FROM request_tv_scope WHERE request_id=12",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap()["seasons"],
            json!([1, 2])
        );
    }

    #[test]
    fn collections_are_added_extended_unlinked_and_deleted() {
        let db = fixture();
        let service = BulkLibrary::new(&db).unwrap();
        let made = service
            .add_collection(&actor(true), "Films", &[1], Some(1), true)
            .unwrap();
        let collection_id = made["collectionId"].as_i64().unwrap();
        service
            .apply(
                &actor(true),
                &json!({"selection":{"ids":[2]},"changes":{"addToCollection":collection_id}}),
            )
            .unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM collection_member", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        service
            .apply(
                &actor(true),
                &json!({"selection":{"ids":[1]},"changes":{"removeFromCollections":true}}),
            )
            .unwrap();
        assert_eq!(
            db.query_row("SELECT position FROM collection_member", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let deleted = service
            .delete_collections(&actor(true), &[collection_id])
            .unwrap();
        assert_eq!(deleted["deleted"], 1);
    }

    #[test]
    fn validation_is_typed_and_does_not_partially_mutate() {
        let db = fixture();
        let service = BulkLibrary::new(&db).unwrap();
        let error = service
            .preview(&actor(false), &json!({"ids":[1],"monitor":true}))
            .unwrap_err();
        assert_eq!(error.status(), 403);
        let error = service
            .preview(
                &actor(true),
                &json!({"selection":{"ids":[1]},"changes":{"monitor":true,"folderId":2}}),
            )
            .unwrap_err();
        assert_eq!(error.message(), "Choose exactly one bulk library update.");
        let error = service
            .add_collection(&actor(true), "Incomplete", &[1], Some(2), true)
            .unwrap_err();
        assert_eq!(
            error.message(),
            "A complete catalog requires every expected member"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM collection", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
