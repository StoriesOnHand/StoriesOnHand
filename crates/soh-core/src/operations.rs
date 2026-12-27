//! DB-backed Wanted/queue operations from Python `storiesonhand_web/operations.py`.
//!
//! This module intentionally contains no provider, indexer, download-client, or
//! filesystem calls. A caller wakes the worker after a successful search request.
//! Calendar catalog I/O, manual import, import-list synchronization, and backups
//! remain in the web/orchestration layer. Python has no clear-completed queue
//! operation, so none is invented here.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::User;

pub const MISSING: [&str; 9] = [
    "waiting",
    "failed",
    "blocked",
    "manual",
    "paused",
    "queued",
    "searching",
    "retrying",
    "unreleased",
];
pub const SEARCHABLE: [&str; 4] = ["waiting", "failed", "blocked", "paused"];
pub const KINDS: [&str; 9] = [
    "movie",
    "tv",
    "anime",
    "book",
    "audiobook",
    "manga",
    "manhwa",
    "comic",
    "webtoon",
];

pub struct Operations<'a> {
    conn: &'a Connection,
}

impl<'a> Operations<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    fn page_args(page: i64, size: i64, kind: Option<&str>) -> Result<(), String> {
        if !(1..=10_000).contains(&page) || !(1..=100).contains(&size) {
            return Err("Choose a valid page.".into());
        }
        if kind.is_some_and(|value| !KINDS.contains(&value)) {
            return Err("Choose a media type.".into());
        }
        Ok(())
    }

    fn allows(&self, principal: &User, capability: &str) -> Result<bool, String> {
        crate::auth::capabilities(self.conn, principal)
            .map(|caps| {
                caps.get(capability)
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .map_err(|error| error.to_string())
    }

    fn require(&self, principal: &User, capability: &str) -> Result<(), String> {
        if self.allows(principal, capability)? {
            Ok(())
        } else {
            Err("This permission is required.".into())
        }
    }

    fn visible(&self, principal: &User, metadata: &Value) -> Result<bool, String> {
        let active = self
            .conn
            .query_row(
                "SELECT 1 FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
                [principal.id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .is_some();
        if !active {
            return Ok(false);
        }
        if crate::engine::table_exists(self.conn, "blocked_title")? {
            let blocked = self
                .conn
                .query_row(
                    "SELECT 1 FROM blocked_title WHERE ref=?",
                    [metadata.get("ref").and_then(Value::as_str).unwrap_or("")],
                    |_| Ok(()),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .is_some();
            if blocked {
                return Ok(false);
            }
        }
        let policies = crate::content_policy::ContentPolicies::new(self.conn)?;
        policies.permits(&policies.get(principal.id)?, metadata)
    }

    fn job_visible(&self, principal: &User, job_id: i64) -> Result<bool, String> {
        let metadata: Option<String> = self.conn.query_row(
            "SELECT c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=?",
            [job_id], |r| r.get(0)
        ).optional().map_err(|e| e.to_string())?;
        match metadata {
            Some(text) => self.visible(
                principal,
                &serde_json::from_str(&text).map_err(|e| e.to_string())?,
            ),
            None => Ok(false),
        }
    }

    pub fn missing(
        &self,
        principal: &User,
        page: i64,
        size: i64,
        kind: Option<&str>,
    ) -> Result<Value, String> {
        Self::page_args(page, size, kind)?;
        self.require(principal, "requests.view")?;
        let marks = std::iter::repeat_n("?", MISSING.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut sql = format!(
            "SELECT j.id,j.catalog_id,j.unit_key,j.state,j.message,j.updated,c.title,c.kind,c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.detached=0 AND j.state IN ({marks}) AND j.unit_key NOT LIKE 'season-pack:%'"
        );
        let mut values: Vec<rusqlite::types::Value> =
            MISSING.iter().map(|v| v.to_string().into()).collect();
        if let Some(kind) = kind {
            sql.push_str(" AND c.kind=?");
            values.push(kind.to_string().into());
        }
        sql.push_str(" ORDER BY j.updated DESC,j.id DESC");
        let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let start = (page - 1) * size;
        let mut total = 0i64;
        let mut items = Vec::new();
        for row in rows {
            let (id, catalog_id, unit_key, state, message, updated, title, row_kind, metadata_text) =
                row.map_err(|e| e.to_string())?;
            let metadata: Value =
                serde_json::from_str(&metadata_text).map_err(|e| e.to_string())?;
            if !self.visible(principal, &metadata)? {
                continue;
            }
            if start <= total && total < start + size {
                let mut value = row_value(
                    id, catalog_id, &unit_key, &state, &message, &updated, &title, &row_kind,
                    &metadata,
                );
                if let Some(release) = crate::release_dates::row_release(
                    self.conn,
                    catalog_id,
                    &row_kind,
                    &unit_key,
                    &crate::calendar::today_utc(),
                ) {
                    value["release"] = release;
                }
                items.push(value);
            }
            total += 1;
        }
        Ok(
            json!({"items":items,"total":total,"page":page,"perPage":size,"hasMore":start+size<total}),
        )
    }

    pub fn cutoff(
        &self,
        principal: &User,
        page: i64,
        size: i64,
        kind: Option<&str>,
    ) -> Result<Value, String> {
        Self::page_args(page, size, kind)?;
        self.require(principal, "requests.view")?;
        let mut sql = "SELECT j.id,j.catalog_id,j.unit_key,j.state,j.message,j.updated,c.title,c.kind,c.metadata,j.unit,j.imported,r.payload FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id WHERE j.detached=0 AND j.state='available' AND c.kind IN ('movie','tv','anime')".to_string();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(kind) = kind {
            sql.push_str(" AND c.kind=?");
            values.push(kind.to_string().into());
        }
        sql.push_str(" ORDER BY j.updated DESC LIMIT 2000");
        let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, String>(11)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut result = Vec::new();
        for row in rows {
            let (
                id,
                catalog_id,
                unit_key,
                state,
                message,
                updated,
                title,
                row_kind,
                metadata_text,
                unit_text,
                imported_text,
                payload_text,
            ) = row.map_err(|e| e.to_string())?;
            let evaluated = (|| -> Result<Option<Value>, String> {
                let metadata: Value =
                    serde_json::from_str(&metadata_text).map_err(|e| e.to_string())?;
                if !self.visible(principal, &metadata)? {
                    return Ok(None);
                }
                let imported: Value =
                    serde_json::from_str(imported_text.as_deref().unwrap_or("{}"))
                        .map_err(|e| e.to_string())?;
                if imported
                    .get("existing")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || imported
                        .get("files")
                        .and_then(Value::as_array)
                        .is_none_or(Vec::is_empty)
                {
                    return Ok(None);
                }
                let unit: Value = serde_json::from_str(&unit_text).map_err(|e| e.to_string())?;
                let release: Value =
                    serde_json::from_str(&payload_text).map_err(|e| e.to_string())?;
                let definition = self.effective_profile(&row_kind, &unit, &metadata)?;
                let mut item = metadata.clone();
                item["kind"] = json!(row_kind);
                item["catalogId"] = json!(catalog_id);
                item["_quality"] = definition.clone();
                let tags = crate::user_tags::tags_for_catalog_event(self.conn, catalog_id);
                item["_releaseDelays"] = crate::release_timing::effective_for_tags(
                    self.conn,
                    Some(&definition),
                    &tags,
                );
                item["_releaseProfiles"] =
                    json!(crate::release_profiles::profiles_for_tags(self.conn, &tags));
                item["_releaseGraceHours"] =
                    json!(crate::release_timing::read_grace_hours(self.conn));
                item["_qualityDefinitions"] =
                    json!(crate::quality_policy::definitions(self.conn));
                if let Some(language) = unit.get("_language") {
                    item["_language"] = language.clone();
                }
                if let Some(options) = unit.get("_requestOptions") {
                    item["_requestOptions"] = options.clone();
                }
                let current = crate::quality_policy::baseline(
                    &definition,
                    &crate::acquisition::assess(&release, &item, &unit, None),
                );
                if !crate::quality_policy::can_improve(&definition, &current) {
                    return Ok(None);
                }
                let mut entry = row_value(
                    id, catalog_id, &unit_key, &state, &message, &updated, &title, &row_kind,
                    &metadata,
                );
                entry["currentQuality"] = current
                    .get("quality")
                    .cloned()
                    .filter(|v| !v.as_str().unwrap_or("").is_empty())
                    .or_else(|| {
                        current
                            .get("resolution")
                            .and_then(Value::as_i64)
                            .map(|v| json!(format!("{v}p")))
                    })
                    .unwrap_or(Value::Null);
                entry["customFormatScore"] = current
                    .get("customFormatScore")
                    .cloned()
                    .unwrap_or(json!(0));
                entry["cutoff"] = definition
                    .pointer("/profile/cutoff")
                    .cloned()
                    .unwrap_or(Value::Null);
                entry["cutoffFormatScore"] = definition
                    .pointer("/profile/cutoffFormatScore")
                    .cloned()
                    .unwrap_or(Value::Null);
                Ok(Some(entry))
            })();
            if let Ok(Some(entry)) = evaluated {
                result.push(entry);
            }
        }
        let total = result.len() as i64;
        let start = (page - 1) * size;
        let items = result
            .into_iter()
            .skip(start as usize)
            .take(size as usize)
            .collect::<Vec<_>>();
        Ok(
            json!({"items":items,"total":total,"page":page,"perPage":size,"hasMore":start+size<total}),
        )
    }

    fn effective_profile(
        &self,
        kind: &str,
        unit: &Value,
        metadata: &Value,
    ) -> Result<Value, String> {
        if let Some(value) = metadata.get("_quality") {
            return Ok(value.clone());
        }
        let explicit = unit
            .pointer("/_requestOptions/profileId")
            .and_then(Value::as_i64);
        let definition: Option<String> = if let Some(id) = explicit {
            self.conn.query_row("SELECT definition FROM quality_profile WHERE id=?",[id],|r|r.get(0)).optional()
        } else {
            self.conn.query_row("SELECT q.definition FROM profile_default d JOIN quality_profile q ON q.id=d.profile_id WHERE d.kind=?",[kind],|r|r.get(0)).optional()
        }.map_err(|e| e.to_string())?;
        definition
            .map(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
            .transpose()?
            .ok_or_else(|| "The selected video profile is unavailable.".into())
    }

    pub fn search_missing(
        &self,
        principal: &User,
        job_ids: Option<&[i64]>,
        kind: Option<&str>,
    ) -> Result<usize, String> {
        self.require(principal, "requests.manage")?;
        if kind.is_some_and(|v| !KINDS.contains(&v)) {
            return Err("Choose a media type.".into());
        }
        if job_ids.is_some_and(|v| v.len() > 500) {
            return Err("Choose up to 500 items.".into());
        }
        if job_ids.is_some_and(<[i64]>::is_empty) {
            return Ok(0);
        }
        let marks = std::iter::repeat_n("?", SEARCHABLE.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut sql = format!(
            "SELECT id FROM acquisition_job WHERE detached=0 AND client_id IS NULL AND state IN ({marks})"
        );
        let mut values: Vec<rusqlite::types::Value> =
            SEARCHABLE.iter().map(|v| v.to_string().into()).collect();
        if let Some(ids) = job_ids {
            sql.push_str(&format!(
                " AND id IN ({})",
                std::iter::repeat_n("?", ids.len())
                    .collect::<Vec<_>>()
                    .join(",")
            ));
            values.extend(ids.iter().map(|v| (*v).into()));
        }
        if let Some(kind) = kind {
            sql.push_str(" AND catalog_id IN (SELECT id FROM catalog WHERE kind=?)");
            values.push(kind.to_string().into());
        }
        let ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
            stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?
        };
        let mut selected = Vec::new();
        for id in ids {
            if self.job_visible(principal, id)? {
                selected.push(id);
            }
        }
        let mut changed = 0;
        for id in selected {
            // Never queue a search for a title that is not released yet: park
            // it in `unreleased` with the reason instead.
            let row: Option<(i64, String, String)> = self
                .conn
                .query_row(
                    "SELECT catalog_id,unit_key,unit FROM acquisition_job WHERE id=?",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((catalog_id, unit_key, unit_text)) = row {
                let unit: Value = serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
                if crate::release_dates::job_gated(self.conn, catalog_id, &unit_key, &unit) {
                    let status = crate::release_dates::evaluate_job(
                        self.conn,
                        catalog_id,
                        &unit_key,
                        &unit,
                        &crate::calendar::today_utc(),
                    );
                    if status.blocked() {
                        self.conn
                            .execute(
                                "UPDATE acquisition_job SET state='unreleased',message=?,updated=? WHERE id=? AND client_id IS NULL",
                                params![status.message(), crate::acquisition::now(), id],
                            )
                            .map_err(|e| e.to_string())?;
                        continue;
                    }
                }
            }
            changed += self.conn.execute("UPDATE acquisition_job SET state='queued',message='Search requested from Wanted',updated=? WHERE id=? AND client_id IS NULL",params![crate::acquisition::now(),id]).map_err(|e|e.to_string())?;
        }
        Ok(changed)
    }

    pub fn search_upgrades(&self, principal: &User, job_ids: &[i64]) -> Result<usize, String> {
        self.require(principal, "requests.manage")?;
        if job_ids.len() > 500 {
            return Err("Choose up to 500 items.".into());
        }
        if job_ids.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "SELECT id FROM acquisition_job WHERE id IN ({}) AND detached=0 AND state='available'",
            std::iter::repeat_n("?", job_ids.len())
                .collect::<Vec<_>>()
                .join(",")
        );
        let ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
            stmt.query_map(rusqlite::params_from_iter(job_ids.iter()), |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?
        };
        let mut selected = Vec::new();
        for id in ids {
            if self.job_visible(principal, id)? {
                selected.push(id);
            }
        }
        for id in &selected {
            self.conn.execute("INSERT INTO acquisition_upgrade(job_id,next_check) VALUES(?,0) ON CONFLICT(job_id) DO UPDATE SET next_check=0",[id]).map_err(|e|e.to_string())?;
        }
        Ok(selected.len())
    }

    fn authorize_job(&self, principal: &User, job_id: i64) -> Result<bool, String> {
        self.require(principal, "requests.manage")?;
        self.job_visible(principal, job_id)
    }
    pub fn retry(&self, principal: &User, job_id: i64) -> Result<bool, String> {
        if !self.authorize_job(principal, job_id)? {
            return Ok(false);
        }
        crate::engine::retry(self.conn, job_id)
    }
    pub fn cancel(&self, principal: &User, job_id: i64) -> Result<bool, String> {
        if !self.authorize_job(principal, job_id)? {
            return Ok(false);
        }
        crate::engine::cancel(self.conn, job_id)
    }
    pub fn remove(&self, principal: &User, job_id: i64) -> Result<bool, String> {
        if !self.authorize_job(principal, job_id)? {
            return Ok(false);
        }
        crate::engine::remove(self.conn, job_id)
    }
}

fn unit_label(unit_key: &str) -> Option<String> {
    let captures = regex::Regex::new(r"^s(\d{2,})e(\d{2,})$")
        .unwrap()
        .captures(unit_key);
    if let Some(c) = captures {
        return Some(format!(
            "S{:02}E{:02}",
            c[1].parse::<i64>().unwrap_or(0),
            c[2].parse::<i64>().unwrap_or(0)
        ));
    }
    unit_key
        .strip_prefix("chapter:")
        .map(|v| format!("Chapter {v}"))
}
fn row_value(
    id: i64,
    catalog_id: i64,
    unit_key: &str,
    state: &str,
    message: &str,
    updated: &str,
    title: &str,
    kind: &str,
    metadata: &Value,
) -> Value {
    json!({"jobId":id,"catalogId":catalog_id,"title":title,"kind":kind,"cover":metadata.get("cover").cloned().unwrap_or(Value::Null),"year":metadata.get("year").cloned().unwrap_or(Value::Null),"unit":unit_label(unit_key),"state":state,"message":message,"updated":updated})
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use serde_json::json;

    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: format!("u{id}"),
            display_name: format!("User {id}"),
            is_admin: admin,
            can_request: true,
        }
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);
             CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL,provider TEXT,provider_id TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER);
             INSERT INTO gather_user VALUES(1,'admin','Admin',1,1,0,NULL),(2,'manager','Manager',0,1,0,NULL),(3,'hidden','Hidden',0,1,0,NULL);
             INSERT INTO user_privilege VALUES(2,'requests.view'),(2,'requests.manage'),(3,'requests.view');
             INSERT INTO user_content_policy VALUES
               (1,'{\"age\":null,\"allowedKinds\":[\"movie\",\"tv\",\"anime\",\"book\",\"audiobook\",\"manga\",\"manhwa\",\"comic\",\"webtoon\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}'),
               (2,'{\"age\":null,\"allowedKinds\":[\"movie\",\"tv\",\"anime\",\"book\",\"audiobook\",\"manga\",\"manhwa\",\"comic\",\"webtoon\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}'),
               (3,'{\"age\":null,\"allowedKinds\":[\"book\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}');
             INSERT INTO catalog(id,title,kind,metadata) VALUES
               (10,'Dune','movie','{\"kind\":\"movie\",\"title\":\"Dune\",\"year\":2021,\"ref\":\"tmdb:movie:10\",\"cover\":\"dune.jpg\",\"regionalReleaseDates\":{\"US\":{\"physical\":\"2021-10-22\"}}}'),
               (11,'Novel','book','{\"kind\":\"book\",\"title\":\"Novel\",\"ref\":\"openlibrary:book:11\",\"year\":1965}'),
               (12,'Blocked','movie','{\"kind\":\"movie\",\"title\":\"Blocked\",\"ref\":\"tmdb:movie:12\"}');
             INSERT INTO request VALUES(100,2,10),(101,2,11),(102,2,12);",
        ).unwrap();
        conn.execute(
            "UPDATE catalog SET provider='tmdb',provider_id=CAST(id AS TEXT),
             metadata=json_set(metadata,'$.releaseDatesProviderId',CAST(id AS TEXT),'$.releaseDatesCheckedAt',?) WHERE id=10",
            [crate::auth::now_secs()],
        ).unwrap();
        crate::engine::initialize(&conn).unwrap();
        crate::engine::set_downloads_enabled(&conn, true).unwrap();
        conn.execute("INSERT INTO blocked_title VALUES('tmdb:movie:12',12)", [])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES
             (1,100,10,'s01e02','{}','waiting','No release','2026-01-03'),
             (2,101,11,'title','{}','failed','Failed','2026-01-02'),
             (3,102,12,'title','{}','blocked','Blocked','2026-01-01'),
             (4,100,10,'season-pack:1','{}','waiting','Pack','2026-01-04'),
             (5,100,10,'s01e03','{}','downloading','Active','2026-01-05');",
        ).unwrap();
        conn
    }

    #[test]
    fn missing_filters_visibility_shapes_rows_and_paginates() {
        let conn = db();
        let ops = Operations::new(&conn);
        let page = ops.missing(&user(2, false), 1, 1, None).unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["perPage"], 1);
        assert_eq!(page["hasMore"], true);
        let mut first = page["items"][0].clone();
        assert_eq!(first["release"]["state"], "released");
        assert_eq!(first["release"]["summary"], "Released 2021-10-22");
        first.as_object_mut().unwrap().remove("release");
        assert_eq!(
            first,
            json!({
                "jobId":1,"catalogId":10,"title":"Dune","kind":"movie","cover":"dune.jpg",
                "year":2021,"unit":"S01E02","state":"waiting","message":"No release","updated":"2026-01-03"
            })
        );
        let hidden = ops.missing(&user(3, false), 1, 50, None).unwrap();
        assert_eq!(hidden["total"], 1);
        assert_eq!(hidden["items"][0]["kind"], "book");
        assert_eq!(
            ops.missing(&user(2, false), 0, 50, None).unwrap_err(),
            "Choose a valid page."
        );
        assert_eq!(
            ops.missing(&user(2, false), 1, 50, Some("bad"))
                .unwrap_err(),
            "Choose a media type."
        );
    }

    #[test]
    fn search_missing_rechecks_permission_visibility_and_state() {
        let conn = db();
        let ops = Operations::new(&conn);
        assert_eq!(
            ops.search_missing(&user(2, false), Some(&[1, 2, 3, 5]), None)
                .unwrap(),
            2
        );
        let rows: Vec<(i64, String, String)> = conn
            .prepare(
                "SELECT id,state,message FROM acquisition_job WHERE id IN (1,2,3,5) ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows[0],
            (1, "queued".into(), "Search requested from Wanted".into())
        );
        assert_eq!(rows[1].1, "queued");
        assert_eq!(rows[2].1, "blocked");
        assert_eq!(rows[3].1, "downloading");
        assert_eq!(
            ops.search_missing(&user(3, false), None, None).unwrap_err(),
            "This permission is required."
        );
    }

    #[test]
    fn upgrade_search_marks_only_visible_available_jobs() {
        let conn = db();
        conn.execute(
            "UPDATE acquisition_job SET state='available' WHERE id IN (1,3)",
            [],
        )
        .unwrap();
        let ops = Operations::new(&conn);
        assert_eq!(
            ops.search_upgrades(&user(2, false), &[1, 3, 999]).unwrap(),
            1
        );
        assert_eq!(
            conn.query_row(
                "SELECT next_check FROM acquisition_upgrade WHERE job_id=1",
                [],
                |r| r.get::<_, f64>(0)
            )
            .unwrap(),
            0.0
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM acquisition_upgrade WHERE job_id=3",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn guarded_job_operations_reuse_engine_transitions() {
        let conn = db();
        let ops = Operations::new(&conn);
        assert!(ops.retry(&user(2, false), 1).unwrap());
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "retrying"
        );
        assert!(ops.cancel(&user(2, false), 5).unwrap());
        assert_eq!(
            conn.query_row("SELECT detached FROM acquisition_job WHERE id=5", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(ops.remove(&user(2, false), 2).unwrap());
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=2", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "removed"
        );
        assert_eq!(
            ops.retry(&user(3, false), 2).unwrap_err(),
            "This permission is required."
        );
    }

    #[test]
    fn cutoff_uses_stored_release_and_effective_profile() {
        let conn = db();
        conn.execute_batch(crate::profiles::SCHEMA).unwrap();
        conn.execute("INSERT INTO quality_profile(id,source_key,name,description,media_types,definition) VALUES(7,'test','Test','', '[\"movie\"]', ?)", params![json!({"source":"test","application":"radarr","implementationStatus":"custom-formats-v1","maxSizeGB":100,"videoPolicy":{"upgrades":true},"profile":{"upgradeAllowed":true,"cutoff":"HD-1080p","items":[{"name":"HD-1080p","allowed":true,"items":["WEBDL-1080p"]},{"name":"HD-720p","allowed":true,"items":["WEBDL-720p"]}]},"formats":[],"acquisitionReady":true}).to_string()]).unwrap();
        conn.execute("INSERT INTO profile_default VALUES('movie',7)", [])
            .unwrap();
        let release = json!({"title":"Dune.2021.720p.WEB-DL","size":1_000_000_000i64,"protocol":"torrent","seeders":2,"assessment":{"eligible":true,"quality":"WEBDL-720p","resolution":720,"customFormatScore":0}});
        conn.execute(
            "INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(20,1,'fp',?)",
            [release.to_string()],
        )
        .unwrap();
        conn.execute("UPDATE acquisition_job SET state='available',selected_release=20,imported='{\"files\":[\"Dune.mkv\"]}' WHERE id=1", []).unwrap();
        let page = Operations::new(&conn)
            .cutoff(&user(2, false), 1, 50, None)
            .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["currentQuality"], "WEBDL-720p");
    }
}
