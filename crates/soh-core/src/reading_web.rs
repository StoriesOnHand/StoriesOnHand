//! Web-facing reading core assembled from the legacy reading modules.
//!
//! HTTP and inventory discovery stay in adapters. This module owns validation,
//! response data, SQLite scheduling, annotations, and position transfer state.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::acquisition::normalize;
use crate::book_annotations::{AnnotationError, BookAnnotations};

pub const TRANSFER_FORMAT: &str = "storiesonhand-epub-position-v1";
pub const MAX_TRANSFER_FILE: u64 = 128 * 1024 * 1024;
pub const MONITOR_RETRY_SECONDS: f64 = 21_600.0;
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS reading_collection_monitor(
 group_id INTEGER PRIMARY KEY REFERENCES collection_request(id) ON DELETE CASCADE,
 enabled INTEGER NOT NULL DEFAULT 1,checked_at TEXT,next_check REAL NOT NULL DEFAULT 0,
 message TEXT NOT NULL DEFAULT 'Waiting for the next catalog refresh');
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingWebError {
    Invalid(String),
    Forbidden(String),
    NotFound(String),
    Unprocessable(String),
    Service(String),
    Internal(String),
}
impl ReadingWebError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Unprocessable(_) => 422,
            Self::Service(_) => 502,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Forbidden(v) | Self::NotFound(v)
            | Self::Unprocessable(v) | Self::Service(v) | Self::Internal(v) => v,
        }
    }
}
fn internal(e: impl std::fmt::Display) -> ReadingWebError { ReadingWebError::Internal(e.to_string()) }
fn invalid(v: &str) -> ReadingWebError { ReadingWebError::Invalid(v.into()) }

impl From<AnnotationError> for ReadingWebError {
    fn from(value: AnnotationError) -> Self {
        match value {
            AnnotationError::Invalid(v) => Self::Invalid(v),
            AnnotationError::Internal(v) => Self::Internal(v),
        }
    }
}

pub fn install_schema(db: &Connection) -> Result<(), ReadingWebError> {
    db.execute_batch(SCHEMA).map_err(internal)?;
    db.execute_batch(crate::book_reader::SCHEMA).map_err(internal)?;
    db.execute_batch(crate::book_annotations::SCHEMA).map_err(internal)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicReader { pub provider: String, pub name: String, pub url: String }

pub fn public_readers(config: &Value) -> Result<Vec<PublicReader>, ReadingWebError> {
    let mut result=Vec::new();
    for (provider,name) in [("kavita","Kavita"),("grimmory","Grimmory"),("audiobookshelf","Audiobooks")] {
        let service=&config["services"][provider];
        if service.get("url").and_then(Value::as_str).is_none_or(str::is_empty) { continue; }
        let Some(raw)=service.get("public_url").and_then(Value::as_str) else { continue };
        if raw.len()>500 || raw.chars().any(|c| (c as u32)<33) { continue; }
        let Ok(parsed)=Url::parse(raw) else { continue };
        if !matches!(parsed.scheme(),"http"|"https") || parsed.host_str().is_none()
            || !parsed.username().is_empty() || parsed.password().is_some()
            || parsed.query().is_some() || parsed.fragment().is_some() { continue; }
        result.push(PublicReader{provider:provider.into(),name:name.into(),url:raw.trim_end_matches('/').into()});
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSource {
    pub id:String, pub name:String, pub kind:String, pub family_only:bool, pub native:bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogHit { pub id:Option<i64>, pub title:String }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogStatus { pub name:String, pub available:bool, pub filter:Option<String> }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogSearch { pub items:Vec<Value>, pub statuses:Vec<CatalogStatus> }

/// External source boundary. Production adapters may perform HTTP; core tests use fixtures.
pub trait CatalogTransport: Send + Sync {
    fn search(&self, source:&CatalogSource, query:&str, page:u32, mature:bool) -> Result<Vec<CatalogHit>,ReadingWebError>;
}
fn title_matches(title:&str, query:&str)->bool {
    let terms:Vec<_>=normalize(query).split_whitespace().map(str::to_string).collect();
    if terms.is_empty(){return true}
    let words:Vec<_>=normalize(title).split_whitespace().map(str::to_string).collect();
    terms[..terms.len()-1].iter().all(|term|words.contains(term))
        && words.iter().any(|word|word.starts_with(&terms[terms.len()-1]))
}
pub fn search_catalog<T:CatalogTransport+?Sized>(transport:&T,sources:&[CatalogSource],query:&str,kind:&str,allow_mature:bool)->Result<CatalogSearch,ReadingWebError>{
    let mut items=Vec::new(); let mut statuses=Vec::new();
    for source in sources.iter().filter(|s| matches!(s.kind.as_str(),"manhwa"|"webtoon") && (kind=="illustrated"||kind==s.kind)) {
        match transport.search(source,query,1,allow_mature) {
            Err(_) => statuses.push(CatalogStatus{name:source.name.clone(),available:false,filter:(source.family_only&&!allow_mature).then(||"family".into())}),
            Ok(rows) => {
                statuses.push(CatalogStatus{name:source.name.clone(),available:true,filter:(source.family_only&&!allow_mature).then(||"family".into())});
                for row in rows.into_iter().filter(|r|title_matches(&r.title,query)).take(24) {
                    let Some(id)=row.id.filter(|id|*id>=0) else {continue}; if row.title.is_empty(){continue}
                    let provider=if source.native{"native-reading"}else{"suwayomi"};
                    let binding=json!({"sourceId":source.id,"mangaId":id,"name":source.name,"familyOnly":source.family_only,"requiresMature":source.family_only&&allow_mature});
                    items.push(json!({"kind":source.kind,"provider":provider,"providerId":id.to_string(),"title":row.title,"authors":[],"description":"","cover":null,"year":"","rating":0,"language":"en","subjects":[],"sourceBindings":[binding],"categories":[source.kind],"readingFormat":if source.kind=="webtoon"{Value::String("Vertical scroll".into())}else{Value::Null},"catalogComplete":false,"publicationStatus":"UNKNOWN","requiresMature":source.family_only&&allow_mature,"ref":format!("{provider}:{}:{id}",source.kind),"destination":if source.kind=="webtoon"{"Webtoons"}else{"Manhwa"}}));
                }
            }
        }
    }
    Ok(CatalogSearch{items,statuses})
}

/// Attach one unambiguous same-title source, preserving mature entries separately.
pub fn merge_sources(mut items:Vec<Value>, supplement:Vec<Value>)->Vec<Value>{
    for mut incoming in supplement {
        if incoming["requiresMature"]==true {items.push(incoming);continue}
        let incoming_title=normalize(incoming["title"].as_str().unwrap_or(""));
        let candidates:Vec<usize>=items.iter().enumerate().filter_map(|(i,item)|{
            let mut names=vec![item["title"].as_str().unwrap_or("")];
            names.extend(item["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str));
            (matches!(item["kind"].as_str(),Some("manga"|"manhwa"|"webtoon")) && names.iter().any(|v|normalize(v)==incoming_title)).then_some(i)
        }).collect();
        if candidates.len()!=1 {items.push(incoming);continue}
        let target=&mut items[candidates[0]];
        if let Some(bindings)=incoming.get_mut("sourceBindings").and_then(Value::as_array_mut) {
            let current=target.as_object_mut().unwrap().entry("sourceBindings").or_insert_with(||json!([])).as_array_mut().unwrap();
            for binding in bindings.drain(..){if !current.contains(&binding){current.push(binding)}}
        }
        if target["nativeSource"].is_null() && !incoming["nativeSource"].is_null(){target["nativeSource"]=incoming["nativeSource"].clone()}
        if incoming["kind"]=="webtoon" {
            let categories=target.as_object_mut().unwrap().entry("categories").or_insert_with(||json!([])).as_array_mut().unwrap();
            if !categories.contains(&json!("webtoon")){categories.push(json!("webtoon"))}
            target["readingFormat"]=json!("Vertical scroll");
        }
    }
    items
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReaderEntry { pub reader:Value, pub paths:Vec<PathBuf> }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadingTarget { pub label:String, pub url:String, pub position:Option<f64>, #[serde(skip_serializing_if="Option::is_none")] pub progress_id:Option<String> }
pub fn reading_targets(readers:&[PublicReader],kind:&str,title:&str,entries:&[ReaderEntry])->Vec<ReadingTarget>{
    if kind=="audiobook" {
        if let Some(server)=readers.iter().find(|r|r.provider=="audiobookshelf") {
            let mut found:std::collections::BTreeMap<String,ReadingTarget>=std::collections::BTreeMap::new();
            for entry in entries {
                let reader=&entry.reader;
                if reader["provider"]!="audiobookshelf" || !entry.paths.iter().any(|p|p.is_file()) {continue}
                let Some(raw)=reader.get("itemId") else {continue};
                let Ok(identity)=crate::audiobookshelf::identifier(raw.as_str().unwrap_or("")) else {continue};
                let label: String = reader.get("title").and_then(Value::as_str).unwrap_or(title).chars().take(500).collect();
                found.insert(identity.clone(), ReadingTarget{label, url:format!("{}/item/{}",server.url,identity), position:None, progress_id:Some(identity.clone())});
            }
            if !found.is_empty() { return found.into_values().collect(); }
        }
    }
    let Some(server)=readers.iter().find(|r|r.provider=="grimmory") else{return vec![]};
    if matches!(kind,"movie"|"tv"|"anime"){return vec![]}
    let mut found:HashMap<i64,ReadingTarget>=HashMap::new();
    for entry in entries {
        let reader=&entry.reader; let Some(id)=reader.get("bookId").and_then(Value::as_i64).filter(|v|*v>0) else{continue};
        if reader["provider"]!="grimmory" || !entry.paths.iter().any(|p|p.is_file()){continue}
        let extension=entry.paths.iter().find(|p|p.is_file()).and_then(|p|p.extension()).and_then(|v|v.to_str()).unwrap_or("").to_ascii_lowercase();
        let route=match extension.as_str(){"cbz"|"cbr"|"cb7"=>"cbx-reader/book","epub"=>"ebook-reader/book","pdf"=>"pdf-reader/book",_=>"book"};
        let position=reader.get("position").and_then(Value::as_f64).filter(|v|v.is_finite());
        let label=if position.is_some()&&matches!(kind,"manga"|"manhwa"|"webtoon"){format!("{} {}",if matches!(kind,"manhwa"|"webtoon"){"Chapter"}else{"Volume"},position.unwrap())}else{reader.get("title").and_then(Value::as_str).unwrap_or(title).chars().take(500).collect()};
        found.insert(id,ReadingTarget{label,url:format!("{}/{route}/{id}",server.url),position,progress_id:None});
    }
    let mut rows:Vec<_>=found.into_values().collect();
    rows.sort_by(|a,b|a.position.is_none().cmp(&b.position.is_none()).then_with(||a.position.unwrap_or(0.0).total_cmp(&b.position.unwrap_or(0.0))).then_with(||a.label.cmp(&b.label))); rows
}

pub struct AnnotationData<'a>{inner:BookAnnotations<'a>}
impl std::fmt::Debug for AnnotationData<'_> {
    fn fmt(&self, f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { f.write_str("AnnotationData") }
}
impl<'a> AnnotationData<'a>{
    pub fn new(db:&'a Connection,owner:i64,catalog:i64,edition:&str)->Result<Self,ReadingWebError>{
        if !Regex::new(r"^[0-9a-f]{64}$").unwrap().is_match(edition){return Err(ReadingWebError::NotFound("Book not found.".into()))}
        Ok(Self{inner:BookAnnotations::new(db,owner,catalog,edition)})
    }
    pub fn list(&self)->Result<Vec<Value>,ReadingWebError>{self.inner.list().map_err(Into::into)}
    pub fn create(&self,body:&Value,chapters:i64)->Result<Vec<Value>,ReadingWebError>{self.inner.create(body,chapters).map_err(Into::into)}
    pub fn change(&self,id:i64,body:Option<&Value>,delete:bool)->Result<Option<Vec<Value>>,ReadingWebError>{self.inner.change(id,body,delete).map_err(Into::into)}
}

#[derive(Debug,Clone,PartialEq)]
pub struct MonitorClaim {pub group_id:i64,pub owner_id:i64,pub root_catalog_id:i64,pub source_ref:String,pub metadata:Value,pub next_check:f64}
pub fn claim_due_monitor(db:&Connection,now:f64,stamp:&str)->Result<Option<MonitorClaim>,ReadingWebError>{
    let row:Option<(i64,i64,i64,String,String)>=db.query_row("SELECT m.group_id,g.owner_id,g.root_catalog_id,g.source_ref,c.metadata FROM reading_collection_monitor m JOIN collection_request g ON g.id=m.group_id JOIN catalog c ON c.id=g.root_catalog_id WHERE m.enabled=1 AND m.next_check<=? ORDER BY m.next_check,m.group_id LIMIT 1",[now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(internal)?;
    let Some((group_id,owner_id,root_catalog_id,source_ref,metadata))=row else{return Ok(None)}; let next_check=now+MONITOR_RETRY_SECONDS;
    db.execute("UPDATE reading_collection_monitor SET checked_at=?,next_check=?,message='Checking the source catalog' WHERE group_id=?",params![stamp,next_check,group_id]).map_err(internal)?;
    Ok(Some(MonitorClaim{group_id,owner_id,root_catalog_id,source_ref,metadata:serde_json::from_str(&metadata).map_err(internal)?,next_check}))
}
pub fn finish_monitor(db:&Connection,group_id:i64,message:&str)->Result<(),ReadingWebError>{db.execute("UPDATE reading_collection_monitor SET message=? WHERE group_id=?",params![message,group_id]).map_err(internal)?;Ok(())}

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct TransferDocument {pub format:String,pub sha256:String,pub chapter:i64,pub offset:i64}
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct ImportPreview {pub owner_id:i64,pub catalog_id:i64,pub edition:String,pub chapter:i64,pub offset:i64,pub ctime_ns:i64,pub sha256:String}
fn edition_digest(path:&Path)->Result<(String,i64),ReadingWebError>{
    let mut file=File::open(path).map_err(internal)?; let before=file.metadata().map_err(internal)?;
    if !before.is_file()||before.len()>MAX_TRANSFER_FILE{return Err(invalid("Reading-position transfer currently supports EPUBs up to 128 MiB."))}
    let mut sha=Sha256::new(); let mut read=0u64; let mut block=[0u8;1024*1024];
    loop {let n=file.read(&mut block).map_err(internal)?;if n==0{break}read+=n as u64;if read>before.len(){return Err(invalid("This EPUB changed during review."))}sha.update(&block[..n]);}
    let after=file.metadata().map_err(internal)?;
    if read!=before.len() || (before.len(),before.mtime(),before.mtime_nsec(),before.ctime(),before.ctime_nsec())!=(after.len(),after.mtime(),after.mtime_nsec(),after.ctime(),after.ctime_nsec()){return Err(invalid("This EPUB changed during review."))}
    Ok((format!("{:x}",sha.finalize()),before.ctime().saturating_mul(1_000_000_000).saturating_add(before.ctime_nsec())))
}
pub fn validate_transfer_document(value:&Value)->Result<TransferDocument,ReadingWebError>{
    let Some(obj)=value.as_object() else{return Err(invalid("Choose a Stories on Hand EPUB position file."))};
    let expected:HashSet<&str>=["format","sha256","chapter","offset"].into_iter().collect(); if obj.keys().map(String::as_str).collect::<HashSet<_>>()!=expected || value["format"]!=TRANSFER_FORMAT{return Err(invalid("Choose a Stories on Hand EPUB position file."))}
    let sha=value["sha256"].as_str().unwrap_or("");let chapter=value["chapter"].as_i64();let offset=value["offset"].as_i64();
    if !Regex::new(r"^[0-9a-f]{64}$").unwrap().is_match(sha)||!chapter.is_some_and(|v|(0..crate::book_reader::MAX_SPINE as i64).contains(&v))||!offset.is_some_and(|v|(0..=10000).contains(&v)){return Err(invalid("The saved reading position is invalid."))}
    Ok(TransferDocument{format:TRANSFER_FORMAT.into(),sha256:sha.into(),chapter:chapter.unwrap(),offset:offset.unwrap()})
}
pub fn export_position(db:&Connection,owner:i64,catalog:i64,edition:&str,path:&Path)->Result<TransferDocument,ReadingWebError>{
    let position:Option<(i64,i64)>=db.query_row("SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?",params![owner,catalog,edition],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
    let Some((chapter,offset))=position else{return Err(invalid("Read and save a position in this edition first."))};let (sha256,_)=edition_digest(path)?;Ok(TransferDocument{format:TRANSFER_FORMAT.into(),sha256,chapter,offset})
}
pub fn preview_import(db:&Connection,owner:i64,catalog:i64,edition:&str,path:&Path,document:&TransferDocument,chapters:usize)->Result<ImportPreview,ReadingWebError>{
    if db.query_row("SELECT 1 FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?",params![owner,catalog,edition],|r|r.get::<_,i64>(0)).optional().map_err(internal)?.is_some(){return Err(invalid("This edition already has saved progress. It will be kept."))}
    if document.chapter<0||document.chapter as usize>=chapters{return Err(invalid("This section is not in the selected EPUB."))}
    let (sha256,ctime_ns)=edition_digest(path)?;if sha256!=document.sha256{return Err(invalid("This position belongs to a different EPUB edition."))}
    Ok(ImportPreview{owner_id:owner,catalog_id:catalog,edition:edition.into(),chapter:document.chapter,offset:document.offset,ctime_ns,sha256})
}
pub fn import_position(db:&Connection,preview:&ImportPreview,path:&Path)->Result<(),ReadingWebError>{
    let (sha,stamp)=edition_digest(path)?;if sha!=preview.sha256||stamp!=preview.ctime_ns{return Err(invalid("The EPUB changed. Preview the position again."))}
    let changed=db.execute("INSERT OR IGNORE INTO book_position(owner_id,catalog_id,edition,chapter,offset) VALUES(?,?,?,?,?)",params![preview.owner_id,preview.catalog_id,preview.edition,preview.chapter,preview.offset]).map_err(internal)?;
    if changed!=1{return Err(invalid("New reading progress was saved after the preview. It was kept."))}Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY); CREATE TABLE catalog(id INTEGER PRIMARY KEY,metadata TEXT NOT NULL DEFAULT '{}'); INSERT INTO gather_user VALUES(7); INSERT INTO catalog(id) VALUES(42);").unwrap();
        install_schema(&db).unwrap();
        db
    }

    #[test]
    fn public_readers_reject_private_url_components() {
        let config = json!({"services":{
            "kavita":{"url":"http://internal","public_url":"https://read.example/base/"},
            "grimmory":{"url":"http://internal","public_url":"https://u:p@read.example"},
            "audiobookshelf":{"url":"http://internal","public_url":"https://audio.example?q=x"}
        }});
        assert_eq!(public_readers(&config).unwrap(), vec![PublicReader { provider:"kavita".into(), name:"Kavita".into(), url:"https://read.example/base".into() }]);
    }

    struct Fixture;
    impl CatalogTransport for Fixture {
        fn search(&self, source: &CatalogSource, _query: &str, _page: u32, mature: bool) -> Result<Vec<CatalogHit>, ReadingWebError> {
            assert_eq!(source.id, "9");
            assert!(!mature);
            Ok(vec![CatalogHit{id:Some(2),title:"Alpha Story".into()}, CatalogHit{id:Some(3),title:"Recommendation".into()}, CatalogHit{id:None,title:"Alpha Bad".into()}])
        }
    }

    #[test]
    fn catalog_search_uses_fixture_and_filters_prefix_matches() {
        let sources=vec![CatalogSource{id:"9".into(),name:"Fixture".into(),kind:"webtoon".into(),family_only:false,native:false}];
        let result=search_catalog(&Fixture,&sources,"alpha st","illustrated",false).unwrap();
        assert_eq!(result.items.len(),1);
        assert_eq!(result.items[0]["ref"],"suwayomi:webtoon:2");
        assert_eq!(result.statuses[0].available,true);
    }

    #[test]
    fn annotations_validate_edition_and_delegate_to_existing_core() {
        let db=db();
        let edition="a".repeat(64);
        let service=AnnotationData::new(&db,7,42,&edition).unwrap();
        let rows=service.create(&json!({"kind":"note","chapter":0,"offset":12,"text":"hello"}),2).unwrap();
        assert_eq!(rows[0]["text"],"hello");
        assert_eq!(AnnotationData::new(&db,7,42,"bad").unwrap_err().status(),404);
    }

    #[test]
    fn monitor_claims_one_due_row_and_persists_result() {
        let db=db();
        db.execute_batch("CREATE TABLE collection_request(id INTEGER PRIMARY KEY,owner_id INTEGER,root_catalog_id INTEGER,source_ref TEXT); INSERT INTO collection_request VALUES(3,7,42,'fixture:x'); INSERT INTO reading_collection_monitor(group_id,enabled,next_check,message) VALUES(3,1,0,'waiting');").unwrap();
        let claim=claim_due_monitor(&db,100.0,"2026-01-01T00:00:00Z").unwrap().unwrap();
        assert_eq!(claim.group_id,3);
        assert_eq!(claim.next_check,21700.0);
        finish_monitor(&db,3,"Catalog checked").unwrap();
        let message:String=db.query_row("SELECT message FROM reading_collection_monitor WHERE group_id=3",[],|r|r.get(0)).unwrap();
        assert_eq!(message,"Catalog checked");
        assert!(claim_due_monitor(&db,101.0,"later").unwrap().is_none());
    }

    #[test]
    fn transfer_export_preview_and_import_are_exact_and_non_overwriting() {
        let db=db();
        let dir=tempdir().unwrap();
        let path=dir.path().join("book.epub");
        fs::write(&path,b"fixture epub bytes").unwrap();
        db.execute("INSERT INTO book_position VALUES(7,42,?,1,2500)",["b".repeat(64)]).unwrap();
        let edition="b".repeat(64);
        let exported=export_position(&db,7,42,&edition,&path).unwrap();
        assert_eq!(exported.format,TRANSFER_FORMAT);
        db.execute("DELETE FROM book_position",[]).unwrap();
        let preview=preview_import(&db,7,42,&edition,&path,&exported,3).unwrap();
        import_position(&db,&preview,&path).unwrap();
        assert_eq!(db.query_row("SELECT chapter FROM book_position",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert_eq!(import_position(&db,&preview,&path).unwrap_err().status(),400);
    }

    #[test]
    fn reader_targets_support_audiobooks_and_grimmory_files() {
        let dir=tempdir().unwrap();
        let audio=dir.path().join("audio.m4b"); fs::write(&audio,b"x").unwrap();
        let readers=vec![
            PublicReader{provider:"audiobookshelf".into(),name:"Audiobooks".into(),url:"https://audio.example".into()},
            PublicReader{provider:"grimmory".into(),name:"Grimmory".into(),url:"https://books.example".into()},
        ];
        let entries=vec![ReaderEntry{reader:json!({"provider":"audiobookshelf","itemId":"item_7","title":"Spoken"}),paths:vec![audio]}];
        let rows=reading_targets(&readers,"audiobook","Book",&entries);
        assert_eq!(rows[0].url,"https://audio.example/item/item_7");
        assert_eq!(rows[0].progress_id.as_deref(),Some("item_7"));
    }

    #[test]
    fn transfer_document_and_size_are_bounded() {
        assert_eq!(validate_transfer_document(&json!({"format":TRANSFER_FORMAT,"sha256":"0".repeat(64),"chapter":0,"offset":10000})).unwrap().chapter,0);
        assert_eq!(validate_transfer_document(&json!({"format":TRANSFER_FORMAT,"sha256":"x","chapter":0,"offset":0})).unwrap_err().status(),400);
    }
}
