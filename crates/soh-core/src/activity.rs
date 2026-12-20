//! Bounded, title-level administrator activity; never changes acquisition jobs.
//! Mirrors Python `activity.py`.

use rusqlite::Connection;
use serde_json::{Value, json};

pub const ACTIVE: [&str; 6] = [
    "searching",
    "expanding",
    "submitting",
    "downloading",
    "downloaded",
    "importing",
];
pub const WAITING: [&str; 7] = [
    "requested",
    "queued",
    "waiting",
    "paused",
    "manual",
    "retrying",
    "monitoring",
];
pub const READY: [&str; 2] = ["available", "ready"];
pub const ATTENTION: [&str; 4] = ["failed", "error", "blocked", "uncertain"];
pub const PAGE_SIZE: i64 = 10;
pub const DETAIL_PAGE_SIZE: i64 = 12;

fn page(value: i64) -> i64 {
    value.max(1)
}

const CTE: &str = r#"WITH title_status AS (
 SELECT catalog_id,max(state='monitoring') AS monitoring,max(unit_key<>'title') AS has_children
 FROM acquisition_job WHERE detached=0 AND state<>'removed' GROUP BY catalog_id
), units AS (
 SELECT j.*,c.title,c.kind,t.monitoring,
 CASE WHEN j.state IN ('searching','expanding','submitting','downloading','downloaded','importing') THEN 'active'
      WHEN j.state IN ('available','ready') THEN 'ready'
      WHEN j.state IN ('requested','queued','waiting','paused','manual','retrying','monitoring') THEN 'waiting'
      ELSE 'attention' END AS bucket
 FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id JOIN title_status t ON t.catalog_id=j.catalog_id
 WHERE j.detached=0 AND j.state NOT IN ('expanded','removed')
 AND NOT(j.state='monitoring' AND j.unit_key='title' AND t.has_children=1)
), grouped AS (
 SELECT catalog_id,title,kind,count(*) AS total,sum(bucket='active') AS active,
 sum(bucket='waiting') AS waiting,sum(bucket='ready') AS ready,sum(bucket='attention') AS attention,
 max(updated) AS updated,max(monitoring) AS monitoring FROM units GROUP BY catalog_id
) "#;

fn sql_value(value: rusqlite::types::ValueRef<'_>) -> Value {
    match value {
        rusqlite::types::ValueRef::Null => Value::Null,
        rusqlite::types::ValueRef::Integer(v) => json!(v),
        rusqlite::types::ValueRef::Real(v) => json!(v),
        rusqlite::types::ValueRef::Text(v) => json!(String::from_utf8_lossy(v)),
        rusqlite::types::ValueRef::Blob(v) => json!(String::from_utf8_lossy(v)),
    }
}

pub fn activity_jobs(
    conn: &Connection,
    status: &str,
    kind: &str,
    query: &str,
    requested_page: i64,
) -> Result<Value, String> {
    if !matches!(
        status,
        "current" | "active" | "waiting" | "attention" | "completed" | "all"
    ) {
        return Err("Choose a valid job status.".into());
    }
    let query: String = query.trim().chars().take(150).collect();
    let mut where_sql = match status {
        "current" => "(ready<total OR monitoring=1)",
        "active" => "active>0",
        "waiting" => "(waiting>0 OR monitoring=1)",
        "attention" => "attention>0",
        "completed" => "ready=total AND monitoring=0",
        _ => "1=1",
    }
    .to_string();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    if !kind.is_empty() {
        where_sql.push_str(" AND kind=?");
        values.push(kind.to_string().into());
    }
    if !query.is_empty() {
        let job_re = regex::Regex::new(r"(?i)^(?:job\s*)?#([1-9][0-9]{0,17})$").unwrap();
        if let Some(captures) = job_re.captures(&query) {
            where_sql.push_str(" AND catalog_id IN (SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0 AND state<>'removed')");
            values.push(captures[1].parse::<i64>().unwrap().into());
        } else {
            where_sql.push_str(" AND instr(lower(title),lower(?))>0");
            values.push(query.clone().into());
        }
    }
    let total: i64 = conn
        .query_row(
            &(CTE.to_string() + "SELECT count(*) FROM grouped WHERE " + &where_sql),
            rusqlite::params_from_iter(values.iter()),
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let pages = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = page(requested_page).min(pages);
    let mut list_values = values.clone();
    list_values.push(PAGE_SIZE.into());
    list_values.push(((page - 1) * PAGE_SIZE).into());
    let list_sql = CTE.to_string()
        + "SELECT * FROM grouped WHERE "
        + &where_sql
        + " ORDER BY (active>0) DESC,(attention>0) DESC,updated DESC,catalog_id DESC LIMIT ? OFFSET ?";
    let mut stmt = conn.prepare(&list_sql).map_err(|e| e.to_string())?;
    let items: Vec<Value> = stmt.query_map(rusqlite::params_from_iter(list_values.iter()), |r| {
        let attention: i64 = r.get(7)?; let active: i64 = r.get(4)?; let waiting: i64 = r.get(5)?; let monitoring: i64 = r.get(9)?;
        Ok(json!({"catalog_id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"total":r.get::<_,i64>(3)?,"active":active,"waiting":waiting,"ready":r.get::<_,i64>(6)?,"attention":attention,"updated":sql_value(r.get_ref(8)?),"monitoring":monitoring!=0,"state":if attention>0{"attention"}else if active>0{"active"}else if waiting>0{"waiting"}else if monitoring!=0{"monitoring"}else{"ready"}}))
    }).and_then(|rows| rows.collect()).map_err(|e| e.to_string())?;
    let mut count_stmt = conn
        .prepare(&(CTE.to_string() + "SELECT state,count(*) AS count FROM units GROUP BY state"))
        .map_err(|e| e.to_string())?;
    let state_counts: Vec<Value> = count_stmt
        .query_map([], |r| {
            Ok(json!({"state":r.get::<_,String>(0)?,"count":r.get::<_,i64>(1)?}))
        })
        .and_then(|rows| rows.collect())
        .map_err(|e| e.to_string())?;
    Ok(
        json!({"items":items,"page":page,"pages":pages,"total":total,"stateCounts":state_counts,"pageSize":PAGE_SIZE,"status":status,"kind":kind,"query":query}),
    )
}

pub fn unit_label(key: &str, chapter: Option<&str>) -> String {
    let episode = regex::Regex::new(r"(?i)^s([0-9]{1,4})e([0-9]{1,5})$").unwrap();
    if let Some(c) = episode.captures(key) {
        return format!(
            "S{:02}E{:02}",
            c[1].parse::<i64>().unwrap(),
            c[2].parse::<i64>().unwrap()
        );
    }
    if key.starts_with("chapter:") {
        let valid = chapter.is_some_and(|v| {
            regex::Regex::new(r"^[0-9]{1,8}(?:\.[0-9]{1,4})?$")
                .unwrap()
                .is_match(v)
        });
        return if valid {
            format!("Chapter {}", chapter.unwrap())
        } else {
            "Chapter".into()
        };
    }
    if let Some(span) = key.strip_prefix("season-pack:") {
        return if regex::Regex::new(r"^[0-9]{1,4}(?:-[0-9]{1,4})*$")
            .unwrap()
            .is_match(span)
        {
            format!("Season {span} pack")
        } else {
            "Season pack".into()
        };
    }
    if key == "title" {
        "Full title".into()
    } else {
        "Requested item".into()
    }
}

pub fn activity_details(
    conn: &Connection,
    catalog_id: i64,
    requested_page: i64,
) -> Result<Value, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    activity_details_at(conn, catalog_id, requested_page, stamp)
}

pub fn activity_details_at(
    conn: &Connection,
    catalog_id: i64,
    requested_page: i64,
    stamp: i64,
) -> Result<Value, String> {
    let scope = "j.catalog_id=? AND j.detached=0 AND j.state NOT IN ('expanded','removed')";
    let total: i64 = conn
        .query_row(
            &("SELECT count(*) FROM acquisition_job j WHERE ".to_string() + scope),
            [catalog_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let pages = ((total + DETAIL_PAGE_SIZE - 1) / DETAIL_PAGE_SIZE).max(1);
    let page = page(requested_page).min(pages);
    let sql = format!(
        r#"SELECT j.id,j.unit_key,j.state,j.progress,j.message,j.updated,
 json_extract(CASE WHEN json_valid(j.unit) THEN j.unit ELSE '{{}}' END,'$.number') AS chapter,
 substr(j.client_id,1,instr(j.client_id,':')-1) AS client,e.sampled_at,e.seconds,o.kind AS observation
 FROM acquisition_job j LEFT JOIN acquisition_transfer_estimate e ON e.job_id=j.id AND e.client_id=j.client_id
 LEFT JOIN acquisition_client_observation o ON o.job_id=j.id AND o.client_id=j.client_id WHERE {scope}
 ORDER BY CASE WHEN j.state IN ('failed','error','blocked','uncertain') THEN 0 WHEN j.state IN ('downloading','importing','submitting') THEN 1 WHEN j.state IN ('available','ready') THEN 3 ELSE 2 END,j.updated DESC,j.id DESC LIMIT ? OFFSET ?"#
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let items: Vec<Value> = stmt.query_map(rusqlite::params![catalog_id,DETAIL_PAGE_SIZE,(page-1)*DETAIL_PAGE_SIZE], |r| {
        let state: String = r.get(2)?; let sampled: Option<i64> = r.get(8)?; let seconds: Option<i64> = r.get(9)?;
        let age = sampled.map(|v| stamp-v); let remaining = if state=="downloading" && age.is_some_and(|a|(0..=120).contains(&a)) && seconds.zip(age).is_some_and(|(s,a)|s>a) { Some(seconds.unwrap()-age.unwrap()) } else { None };
        let chapter_value = sql_value(r.get_ref(6)?); let chapter = match &chapter_value { Value::String(s)=>Some(s.clone()), Value::Number(n)=>Some(n.to_string()), _=>None };
        let client: Option<String> = r.get(7)?; let client_name = match client.as_deref() {Some("sabnzbd")=>Some("SABnzbd"),Some("qbittorrent"|"qbittorrent-shared")=>Some("qBittorrent"),Some("suwayomi")=>Some("Suwayomi"),Some("native-chapter")=>Some("Reading source"),Some("public")=>Some("Open catalog"),_=>None};
        let progress: Option<f64> = r.get(3)?; let message: Option<String> = r.get(4)?;
        Ok(json!({"id":r.get::<_,i64>(0)?,"label":unit_label(&r.get::<_,String>(1)?,chapter.as_deref()),"state":state,"percent":progress.unwrap_or(0.0).round_ties_even().clamp(0.0,100.0) as i64,"message":message.unwrap_or_default().chars().take(420).collect::<String>(),"updated":sql_value(r.get_ref(5)?),"client":client_name,"secondsLeft":remaining,"observation":r.get::<_,Option<String>>(10)?}))
    }).and_then(|rows| rows.collect()).map_err(|e| e.to_string())?;
    Ok(json!({"items":items,"page":page,"pages":pages,"total":total}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT);CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,state TEXT,progress REAL,message TEXT,updated TEXT,detached INTEGER,unit TEXT,client_id TEXT);CREATE TABLE acquisition_transfer_estimate(job_id INTEGER,client_id TEXT,sampled_at INTEGER,seconds INTEGER);CREATE TABLE acquisition_client_observation(job_id INTEGER,client_id TEXT,kind TEXT,first_seen REAL);INSERT INTO catalog VALUES(1,'Dune','movie'),(2,'Show','tv');INSERT INTO acquisition_job VALUES(1,1,'title','downloading',52.6,'Working','2024-01-02',0,'{}','sabnzbd:abc'),(2,2,'s1e2','failed',NULL,NULL,'2024-01-01',0,'{}','qbittorrent:x'),(3,2,'title','monitoring',0,'','2024-01-03',0,'{}',NULL);").unwrap();
        db
    }

    #[test]
    fn jobs_validate_filter_and_group() {
        let db = db();
        let all = activity_jobs(&db, "all", "", "", 1).unwrap();
        assert_eq!(all["total"], 2);
        assert_eq!(all["items"][0]["state"], "active");
        let attention = activity_jobs(&db, "attention", "tv", "Show", 1).unwrap();
        assert_eq!(attention["total"], 1);
        assert_eq!(attention["items"][0]["state"], "attention");
        assert_eq!(
            activity_jobs(&db, "bad", "", "", 1).unwrap_err(),
            "Choose a valid job status."
        );
        assert_eq!(activity_jobs(&db, "all", "", "", 0).unwrap()["page"], 1);
    }

    #[test]
    fn details_are_bounded_and_sanitized() {
        let db = db();
        let details = activity_details_at(&db, 1, 1, 100).unwrap();
        assert_eq!(details["items"][0]["label"], "Full title");
        assert_eq!(details["items"][0]["percent"], 53);
        assert_eq!(details["items"][0]["client"], "SABnzbd");
        assert!(details["items"][0].get("client_id").is_none());
        assert_eq!(unit_label("s1e2", None), "S01E02");
        assert_eq!(unit_label("season-pack:1-2", None), "Season 1-2 pack");
        assert_eq!(unit_label("chapter:x", Some("x")), "Chapter");
    }
}
