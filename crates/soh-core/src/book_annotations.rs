//! Private, edition-specific annotations stored as plain text.
//! Mirrors Python `book_annotations.py`.
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS book_annotation(
 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,edition TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('bookmark','note')),chapter INTEGER NOT NULL,offset INTEGER NOT NULL,
 text TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS book_annotation_scope ON book_annotation(owner_id,catalog_id,edition,id);
CREATE UNIQUE INDEX IF NOT EXISTS book_bookmark_position ON book_annotation(owner_id,catalog_id,edition,chapter,offset) WHERE kind='bookmark';";

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationError {
    Invalid(String),
    Internal(String),
}
impl AnnotationError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(m) | Self::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}
fn internal<E: std::fmt::Display>(e: E) -> AnnotationError {
    AnnotationError::Internal(e.to_string())
}
fn invalid(message: &str) -> AnnotationError {
    AnnotationError::Invalid(message.into())
}

pub fn text(value: &Value) -> Result<String, AnnotationError> {
    let Some(value) = value.as_str() else {
        return Err(invalid("Enter a note of up to 1,000 characters."));
    };
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 1000 || value.contains('\0') {
        return Err(invalid("Enter a note of up to 1,000 characters."));
    }
    Ok(trimmed.to_string())
}

pub struct BookAnnotations<'a> {
    db: &'a Connection,
    owner: i64,
    identity: i64,
    edition: String,
}
impl<'a> BookAnnotations<'a> {
    pub fn new(db: &'a Connection, owner: i64, identity: i64, edition: &str) -> Self {
        Self {
            db,
            owner,
            identity,
            edition: edition.to_string(),
        }
    }

    pub fn list(&self) -> Result<Vec<Value>, AnnotationError> {
        let mut stmt = self.db.prepare(
            "SELECT id,kind,chapter,offset,text,updated_at FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY chapter,offset,id"
        ).map_err(internal)?;
        stmt.query_map(params![self.owner, self.identity, self.edition], |r| Ok(json!({
            "id":r.get::<_,i64>(0)?,"kind":r.get::<_,String>(1)?,"chapter":r.get::<_,i64>(2)?,
            "offset":r.get::<_,i64>(3)?,"text":r.get::<_,String>(4)?,"updatedAt":r.get::<_,String>(5)?
        }))).map_err(internal)?.collect::<Result<Vec<_>, _>>().map_err(internal)
    }

    pub fn create(&self, body: &Value, chapters: i64) -> Result<Vec<Value>, AnnotationError> {
        let Some(obj) = body.as_object() else {
            return Err(invalid("Choose a bookmark or note."));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "kind" | "chapter" | "offset" | "text"))
        {
            return Err(invalid("Choose a bookmark or note."));
        }
        let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
        let chapter = body.get("chapter").and_then(|v| match v {
            Value::Number(n) => n.as_i64(),
            _ => None,
        });
        let offset = body.get("offset").and_then(|v| match v {
            Value::Number(n) => n.as_i64(),
            _ => None,
        });
        if !matches!(kind, "bookmark" | "note")
            || !chapter.is_some_and(|v| 0 <= v && v < chapters)
            || !offset.is_some_and(|v| (0..=10000).contains(&v))
        {
            return Err(invalid("Choose a valid reading location."));
        }
        let body_text = body.get("text").unwrap_or(&Value::Null);
        let bookmark_text_ok = matches!(body_text, Value::Null) || body_text.as_str() == Some("");
        if kind == "bookmark" && !bookmark_text_ok {
            return Err(invalid("Bookmarks do not contain notes."));
        }
        let note = if kind == "note" {
            text(body_text)?
        } else {
            String::new()
        };
        let stamp = crate::community::stamp();
        let own_tx = self.db.is_autocommit();
        if own_tx {
            self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        }
        let outcome = (|| -> Result<(), AnnotationError> {
            let count: i64 = self.db.query_row("SELECT count(*) FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=?", params![self.owner,self.identity,self.edition], |r| r.get(0)).map_err(internal)?;
            if count >= 300 {
                return Err(invalid(
                    "This edition has 300 annotations. Remove one first.",
                ));
            }
            self.db.execute("INSERT INTO book_annotation(owner_id,catalog_id,edition,kind,chapter,offset,text,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
                params![self.owner,self.identity,self.edition,kind,chapter.unwrap(),offset.unwrap(),note,stamp,stamp]).map_err(internal)?;
            Ok(())
        })();
        if own_tx {
            match outcome {
                Ok(()) => self.db.execute_batch("COMMIT").map_err(internal)?,
                Err(ref e) => {
                    let _ = self.db.execute_batch("ROLLBACK");
                    return Err(e.clone());
                }
            }
        } else {
            outcome?;
        }
        self.list()
    }

    pub fn change(
        &self,
        annotation: i64,
        body: Option<&Value>,
        delete: bool,
    ) -> Result<Option<Vec<Value>>, AnnotationError> {
        let changed = if delete {
            self.db.execute("DELETE FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=? AND id=?", params![self.owner,self.identity,self.edition,annotation]).map_err(internal)?
        } else {
            let Some(Value::Object(obj)) = body else {
                return Err(invalid("Enter an updated note."));
            };
            if obj.len() != 1 || !obj.contains_key("text") {
                return Err(invalid("Enter an updated note."));
            }
            let note = text(&obj["text"])?;
            self.db.execute("UPDATE book_annotation SET text=?,updated_at=? WHERE owner_id=? AND catalog_id=? AND edition=? AND id=? AND kind='note'",
                params![note,crate::community::stamp(),self.owner,self.identity,self.edition,annotation]).map_err(internal)?
        };
        if changed == 1 {
            Ok(Some(self.list()?))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c
    }

    #[test]
    fn text_and_locations_are_validated() {
        assert_eq!(text(&json!(" note ")).unwrap(), "note");
        assert_eq!(text(&json!(" ")).unwrap_err().status(), 400);
        let c = db();
        let a = BookAnnotations::new(&c, 1, 2, "e");
        assert!(
            a.create(
                &json!({"kind":"note","chapter":0,"offset":4,"text":" hi "}),
                1
            )
            .is_ok()
        );
        assert!(
            a.create(&json!({"kind":"bookmark","chapter":1,"offset":0}), 1)
                .is_err()
        );
    }

    #[test]
    fn create_change_delete_are_scoped() {
        let c = db();
        let a = BookAnnotations::new(&c, 1, 2, "e");
        let rows = a
            .create(
                &json!({"kind":"note","chapter":0,"offset":4,"text":"hi"}),
                2,
            )
            .unwrap();
        let id = rows[0]["id"].as_i64().unwrap();
        assert_eq!(
            a.change(id, Some(&json!({"text":"updated"})), false)
                .unwrap()
                .unwrap()[0]["text"],
            "updated"
        );
        assert!(a.change(id, None, true).unwrap().unwrap().is_empty());
        assert_eq!(a.change(id, None, true).unwrap(), None);
    }
}
