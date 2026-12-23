//! Curated, redacted diagnostics compatible with `diagnostics.py`.

use rand::{RngCore, rngs::OsRng};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

const RETENTION: f64 = 30.0 * 86400.0;
const LIMIT: i64 = 2000;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS diagnostic_problem(id TEXT PRIMARY KEY,fingerprint TEXT UNIQUE NOT NULL,code TEXT NOT NULL,component TEXT NOT NULL,action TEXT NOT NULL,job_id INTEGER,error_type TEXT NOT NULL,frames TEXT NOT NULL,first_at REAL NOT NULL,last_at REAL NOT NULL,occurrences INTEGER NOT NULL,reviewed INTEGER NOT NULL DEFAULT 0);CREATE INDEX IF NOT EXISTS diagnostic_recent ON diagnostic_problem(last_at);";

#[derive(Debug, thiserror::Error)]
pub enum DiagnosticError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
impl DiagnosticError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            _ => 500,
        }
    }
}

type Definition = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
fn problem(code: &str) -> Option<Definition> {
    Some(match code {
        "notification.failed" => (
            "warning",
            "notifications",
            "A notification could not be sent.",
            "The recipient may not have received this notice.",
            "Review notification settings and test the configured destination. Check its mail or chat service before trying again.",
        ),
        "app.failed" => (
            "error",
            "app",
            "An action could not finish.",
            "The app could not confirm that this action completed.",
            "Refresh the page and check its current status before trying again. If this repeats, copy the error reference and report it.",
        ),
        "service.failed" => (
            "warning",
            "engine",
            "A connected service did not complete a check.",
            "The affected action is waiting for a working connection.",
            "Open Connections, check that the service is running, then use Test connection. Check its address and saved API key or sign-in.",
        ),
        "engine.failed" => (
            "error",
            "engine",
            "A request stopped unexpectedly.",
            "This request needs an administrator to review it.",
            "Open Activity, find the job number in Details and review its status. Check Connections before retrying. Report the reference if it repeats.",
        ),
        "engine.waiting" => (
            "warning",
            "engine",
            "A request could not contact a required service.",
            "The request is waiting and will retry automatically.",
            "Check Connections and make sure Prowlarr and the selected download client are running.",
        ),
        "import.failed" => (
            "error",
            "engine",
            "A completed download could not be imported.",
            "The download may be ready, but the library copy is not confirmed.",
            "Check Activity for the job. Review its download path mapping, library write access and free space before retrying.",
        ),
        "storage.full" => (
            "error",
            "engine",
            "There is not enough free space for this work.",
            "The operation is waiting rather than filling the disk.",
            "Check free space on both app storage and the library. Free space or review the configured free-space reserve before retrying.",
        ),
        "storage.permission" => (
            "error",
            "engine",
            "The app could not access a required file or folder.",
            "The file operation could not finish.",
            "Review the mounted folders, their permissions and approved library write roots. Do not change or delete your original download.",
        ),
        "engine.paused" => (
            "info",
            "engine",
            "Automatic downloads were paused.",
            "New downloads will wait; existing files are kept.",
            "Resume acquisition in Connections when you are ready.",
        ),
        "engine.resumed" => (
            "info",
            "engine",
            "Automatic downloads were resumed.",
            "Eligible pending requests can be searched and downloaded.",
            "Follow their progress in Activity.",
        ),
        "catalog.failed" => (
            "warning",
            "catalog",
            "A catalog did not respond.",
            "Some titles or details may be missing temporarily.",
            "Try again later. If it continues, test the catalog connection and check the provider’s availability.",
        ),
        "backup.failed" => (
            "error",
            "backups",
            "A scheduled backup did not finish.",
            "This run did not confirm a usable new backup.",
            "Check app-storage free space and permissions. Keep your previous verified backups and private key configuration.",
        ),
        "list.failed" => (
            "warning",
            "lists",
            "An import list could not be refreshed.",
            "New entries from this list may be delayed.",
            "Check that the list is still public and available, then review its saved provider settings.",
        ),
        _ => return None,
    })
}
fn components() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("app", "Application"),
        ("backups", "Backups"),
        ("catalog", "Catalog search"),
        ("engine", "Requests & downloads"),
        ("lists", "Import lists"),
        ("notifications", "Notifications"),
    ])
}
fn action_label(a: &str) -> &str {
    match a {
        "notification" => "Send a notification",
        "backup" => "Create a scheduled backup",
        "list" => "Sync an import list",
        "search" => "Search for a title",
        _ => "Use the application",
    }
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn iso(ts: f64) -> String {
    unsafe {
        let secs = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&secs, &mut tm);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}+00:00",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec,
            ((ts - ts.floor()) * 1_000_000.0) as u32
        )
    }
}

#[derive(Clone, Debug)]
pub struct Record {
    code: String,
    component: Option<String>,
    action: String,
    job_id: Option<i64>,
    error_type: String,
    locations: Vec<Value>,
}
impl Record {
    pub fn new(code: &str) -> Self {
        Self {
            code: code.into(),
            component: None,
            action: "request".into(),
            job_id: None,
            error_type: String::new(),
            locations: vec![],
        }
    }
    pub fn component(mut self, v: &str) -> Self {
        self.component = Some(v.into());
        self
    }
    pub fn action(mut self, v: &str) -> Self {
        self.action = v.into();
        self
    }
    pub fn job_id(mut self, v: i64) -> Self {
        self.job_id = (v > 0).then_some(v);
        self
    }
    pub fn error_type(mut self, v: &str) -> Self {
        self.error_type = v.into();
        self
    }
    pub fn locations(mut self, v: Vec<Value>) -> Self {
        self.locations = v;
        self
    }
}
#[derive(Clone, Debug)]
pub struct ListingFilter {
    pub page: i64,
    pub status: String,
    pub level: String,
    pub component: String,
    pub query: String,
}
impl Default for ListingFilter {
    fn default() -> Self {
        Self {
            page: 1,
            status: "open".into(),
            level: "all".into(),
            component: "all".into(),
            query: String::new(),
        }
    }
}
#[derive(Default)]
pub struct Diagnostics;
impl Diagnostics {
    /// Hide problems left behind by the retired Python service. Their stack
    /// frames point at paths that no longer exist, so they are history rather
    /// than current open issues.
    pub fn retire_legacy(&self, c: &Connection) -> Result<usize, DiagnosticError> {
        self.initialize(c)?;
        let marked = c.execute(
            "UPDATE diagnostic_problem SET reviewed=1 WHERE reviewed=0 AND (frames LIKE '%storiesonhand_web/%' OR (code='service.saved' AND frames='[]'))",
            [],
        )?;
        Ok(marked)
    }
    pub fn initialize(&self, c: &Connection) -> Result<(), DiagnosticError> {
        c.execute_batch(SCHEMA)?;
        Ok(())
    }
    pub fn record(&self, c: &Connection, r: Record) -> Result<Option<String>, DiagnosticError> {
        let Some(def) = problem(&r.code) else {
            return Ok(None);
        };
        self.initialize(c)?;
        let component = r
            .component
            .filter(|v| components().contains_key(v.as_str()))
            .unwrap_or_else(|| def.1.into());
        let action = if matches!(
            r.action.as_str(),
            "notification" | "backup" | "list" | "search" | "request"
        ) {
            r.action
        } else {
            "request".into()
        };
        let fp_value = json!([
            r.code,
            component,
            action,
            r.job_id,
            r.error_type,
            r.locations
        ]);
        let fingerprint = hex(&Sha256::digest(serde_json::to_vec(&fp_value)?));
        let t = now();
        c.execute(
            "DELETE FROM diagnostic_problem WHERE last_at<?",
            params![t - RETENTION],
        )?;
        let mut raw = [0u8; 8];
        OsRng.fill_bytes(&mut raw);
        let id = hex(&raw);
        let frames = serde_json::to_string(&r.locations)?;
        c.execute("INSERT INTO diagnostic_problem VALUES(?,?,?,?,?,?,?,?,?,?,1,0) ON CONFLICT(fingerprint) DO UPDATE SET last_at=excluded.last_at,occurrences=diagnostic_problem.occurrences+1,reviewed=0",params![id,fingerprint,r.code,component,action,r.job_id,r.error_type,frames,t,t])?;
        c.execute("DELETE FROM diagnostic_problem WHERE id NOT IN (SELECT id FROM diagnostic_problem ORDER BY last_at DESC,id LIMIT ?)",params![LIMIT])?;
        let actual: String = c.query_row(
            "SELECT id FROM diagnostic_problem WHERE fingerprint=?",
            params![fingerprint],
            |x| x.get(0),
        )?;
        Ok(Some(format!("SOH-{actual}")))
    }
    pub fn listing(&self, c: &Connection, f: ListingFilter) -> Result<Value, DiagnosticError> {
        if !(1..=100).contains(&f.page)
            || !matches!(f.status.as_str(), "open" | "reviewed" | "all")
            || !matches!(f.level.as_str(), "error" | "warning" | "info" | "all")
            || f.query.len() > 100
        {
            return Err(DiagnosticError::Invalid(
                "Choose valid problem filters.".into(),
            ));
        }
        self.initialize(c)?;
        let mut stmt=c.prepare("SELECT id,code,component,action,job_id,error_type,frames,first_at,last_at,occurrences,reviewed FROM diagnostic_problem WHERE last_at>=? ORDER BY last_at DESC,id DESC")?;
        let rows = stmt.query_map(params![now() - RETENTION], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, f64>(7)?,
                r.get::<_, f64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
            ))
        })?;
        let mut items = vec![];
        let q = f.query.trim().to_lowercase();
        let mut open = 0;
        let mut reviewed = 0;
        for row in rows {
            let (id, code, comp, action, job, kind, frames, first, last, count, rev) = row?;
            let Some(d) = problem(&code) else { continue };
            if d.0 != "info" {
                if rev == 0 { open += 1 } else { reviewed += 1 }
            };
            if (f.status == "open" && (rev != 0 || d.0 == "info"))
                || (f.status == "reviewed" && rev == 0)
                || (f.level != "all" && f.level != d.0)
                || (f.component != "all" && f.component != comp)
            {
                continue;
            };
            let item = json!({"reference":format!("SOH-{id}"),"severity":d.0,"component":comp,"area":components().get(comp.as_str()).copied().unwrap_or(comp.as_str()),"action":action_label(&action),"title":d.2,"impact":d.3,"nextStep":d.4,"firstAt":iso(first),"lastAt":iso(last),"occurrences":count,"reviewed":rev!=0,"details":{"errorType":kind,"locations":serde_json::from_str::<Value>(&frames)?,"jobId":job}});
            if q.is_empty() || item.to_string().to_lowercase().contains(&q) {
                items.push(item)
            }
        }
        let total = items.len();
        let pages = std::cmp::max(1, total.div_ceil(20));
        let page = std::cmp::min(f.page as usize, pages);
        let sliced = items
            .into_iter()
            .skip((page - 1) * 20)
            .take(20)
            .collect::<Vec<_>>();
        Ok(
            json!({"items":sliced,"total":total,"page":page,"totalPages":pages,"perPage":20,"open":open,"reviewed":reviewed,"components":components(),"retentionDays":30,"limit":LIMIT,"redacted":true}),
        )
    }
    pub fn review(&self, c: &Connection, reference: &str) -> Result<(), DiagnosticError> {
        if reference.len() != 20
            || !reference.starts_with("SOH-")
            || !reference[4..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && (!b.is_ascii_uppercase()))
        {
            return Err(DiagnosticError::Invalid(
                "Choose a recorded problem.".into(),
            ));
        }
        self.initialize(c)?;
        if c.execute(
            "UPDATE diagnostic_problem SET reviewed=1 WHERE id=?",
            params![&reference[4..]],
        )? == 0
        {
            return Err(DiagnosticError::Invalid(
                "This problem is no longer in the recent history.".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostics_shape_and_status() {
        let c = Connection::open_in_memory().unwrap();
        let d = Diagnostics;
        let id = d
            .record(
                &c,
                Record::new("notification.failed")
                    .action("notification")
                    .job_id(1),
            )
            .unwrap()
            .unwrap();
        d.record(
            &c,
            Record::new("notification.failed")
                .action("notification")
                .job_id(1),
        )
        .unwrap();
        let v = d.listing(&c, ListingFilter::default()).unwrap();
        assert_eq!(v["items"][0]["occurrences"], 2);
        d.review(&c, &id).unwrap();
        assert_eq!(DiagnosticError::Invalid("x".into()).status(), 400);
    }
}
