//! One immutable pair of log snapshots per open history dialog. Only owner
//! labels and counts cross IPC. The saved selection uses the same rows and time.
use crate::core::audit::{Audit, LogRecord};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
pub const CSV_HEADER: &str = "\u{feff}ts,kind,category,token_id,token_name,actor,result,method,endpoint,root,path,error,message,bytes,persisted\r\n";
pub fn expired() -> String {
    crate::profile::msg(
        "日志已变化，请重新读取。",
        "Logs changed. Reload them to continue.",
        "ログが変更されました。再読み込みしてください。",
        "로그가 변경되었습니다. 다시 불러오세요.",
    )
}

#[derive(Default)]
pub struct History {
    current: Mutex<Option<Session>>,
    worker: Mutex<()>,
}
struct Session {
    id: String,
    cancel: Arc<AtomicBool>,
    data: Option<Arc<Rows>>,
}
impl History {
    pub fn close(&self, id: Option<&str>) {
        let mut current = self.current.lock().unwrap();
        if current
            .as_ref()
            .is_some_and(|s| id.is_none_or(|i| s.id == i))
        {
            current
                .take()
                .unwrap()
                .cancel
                .store(true, Ordering::Release);
        }
    }
    pub fn begin(&self, id: String) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(old) = self.current.lock().unwrap().replace(Session {
            id,
            cancel: cancel.clone(),
            data: None,
        }) {
            old.cancel.store(true, Ordering::Release);
        }
        cancel
    }
    pub fn load(&self, cancel: Arc<AtomicBool>, logs: [&Audit; 2]) -> Result<Summary, String> {
        let _worker = self.worker.lock().unwrap();
        let mut summary = Summary::default();
        let mut rows = Vec::new();
        let mut owners = BTreeMap::new();
        for (kind, log) in ["audit", "runtime"].into_iter().zip(logs) {
            if cancel.load(Ordering::Acquire) {
                return Err(expired());
            }
            let batch = log.export_cancellable(true, &cancel);
            if batch.truncated {
                summary.truncated.push(kind);
            }
            if let Some(error) = batch.error {
                summary.errors.insert(kind, error);
            }
            rows.reserve_exact(batch.entries.len());
            for (n, record) in batch.entries.into_iter().enumerate() {
                if n % 256 == 0 && cancel.load(Ordering::Acquire) {
                    return Err(expired());
                }
                let fields = serde_json::from_str::<Fields>(&record.text).unwrap_or_default();
                if kind == "audit" {
                    let id = fields.token_id.as_deref().unwrap_or("").trim();
                    let name = fields.token_name.as_deref().unwrap_or("").trim();
                    let key = if !id.is_empty() {
                        Some(format!("id:{id}"))
                    } else if !name.is_empty() {
                        Some(format!("name:{name}"))
                    } else {
                        None
                    };
                    if let Some(key) = key
                        && owners.len() < 4096
                        && key.len() <= 512
                        && name.len() <= 512
                    {
                        owners.entry(key).or_insert_with(|| name.to_owned());
                    }
                }
                let time = fields
                    .ts
                    .as_deref()
                    .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                    .map(|d| d.timestamp_millis());
                rows.push(Row { record, time });
            }
        }
        summary.owners = owners;
        let mut current = self.current.lock().unwrap();
        let active = current
            .as_mut()
            .filter(|s| Arc::ptr_eq(&s.cancel, &cancel))
            .ok_or_else(expired)?;
        active.data = Some(Arc::new(Rows { rows, cancel }));
        Ok(summary)
    }
    pub fn get(&self, id: &str) -> Result<Arc<Rows>, String> {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.id == id)
            .and_then(|s| s.data.clone())
            .ok_or_else(expired)
    }
    pub fn preview(&self, filter: &Filter) -> Result<Preview, String> {
        let _worker = self.worker.lock().unwrap();
        let rows = self.get(&filter.id)?;
        let selected = rows.select(filter)?;
        Ok(Preview {
            count: selected.len(),
            unsaved: selected.iter().any(|r| !r.record.persisted),
        })
    }
}

#[derive(Default, Serialize)]
pub struct Summary {
    errors: BTreeMap<&'static str, String>,
    truncated: Vec<&'static str>,
    owners: BTreeMap<String, String>,
}
#[derive(Default, Deserialize)]
struct Fields {
    ts: Option<String>,
    token_id: Option<String>,
    token_name: Option<String>,
}
#[derive(Deserialize, Default)]
pub struct Filter {
    pub id: String,
    scope: String,
    token: String,
    query: String,
    start: Option<i64>,
    result: String,
}
#[derive(Serialize)]
pub struct Preview {
    pub count: usize,
    unsaved: bool,
}
pub struct Rows {
    rows: Vec<Row>,
    cancel: Arc<AtomicBool>,
}
struct Row {
    record: LogRecord,
    time: Option<i64>,
}
fn field<'a>(obj: &'a Value, k: &str) -> &'a str {
    obj[k].as_str().unwrap_or("")
}
impl Filter {
    #[cfg(test)]
    pub fn all_for_test() -> Self {
        Self {
            id: "test".into(),
            scope: "all".into(),
            token: "all".into(),
            result: "all".into(),
            ..Default::default()
        }
    }
    fn matches(&self, row: &Row) -> bool {
        let e = &row.record;
        if self
            .start
            .is_some_and(|start| row.time.is_none_or(|t| t < start))
            || (self.scope != "all" && (self.scope == "runtime") != (e.kind == "runtime"))
            || (e.kind == "runtime" && self.token != "all")
            || (!self.query.is_empty() && !e.text.to_lowercase().contains(&self.query))
        {
            return false;
        }
        if self.token == "all"
            && self.result == "all"
            && matches!(self.scope.as_str(), "all" | "audit" | "runtime")
        {
            return true;
        }
        let obj = serde_json::from_str::<Value>(&e.text).unwrap_or_default();
        let id = field(&obj, "token_id");
        if self.token != "all"
            && !(self.token.strip_prefix("id:") == Some(id)
                || (id.trim().is_empty()
                    && self.token.strip_prefix("name:") == Some(field(&obj, "token_name").trim())))
        {
            return false;
        }
        let code = obj["code"]
            .as_u64()
            .or_else(|| field(&obj, "code").parse().ok())
            .unwrap_or(0);
        let failed = code >= 400 || matches!(field(&obj, "level"), "error" | "warning" | "warn");
        if self.result != "all" && (self.result == "errors") != failed {
            return false;
        }
        let endpoint = field(&obj, "endpoint");
        let path = field(&obj, "path");
        let exec = endpoint.starts_with("/agent/v1/exec");
        let approval = matches!(
            endpoint,
            "/internal/approval-expired"
                | "/internal/timed-grant"
                | "/internal/timed-grant-expired"
        ) || endpoint.starts_with("/approval/")
            || (exec
                && (code == 202
                    || (code == 403 && path.contains("denied:"))
                    || [
                        "[approved_once]",
                        "[approved_session]",
                        "[timed_sandbox]",
                        "[timed_full]",
                    ]
                    .iter()
                    .any(|s| path.contains(s))));
        match self.scope.as_str() {
            "all" | "audit" | "runtime" => true,
            "approvals" => approval,
            "exec" => exec || approval || endpoint == "/internal/exec-abort",
            "files" => matches!(
                endpoint,
                "/api/list"
                    | "/api/read"
                    | "/api/write"
                    | "/api/mkdir"
                    | "/agent/v1/list"
                    | "/agent/v1/read"
                    | "/agent/v1/write"
                    | "/agent/v1/mkdir"
                    | "/agent/v1/search"
                    | "/agent/v1/locations/desktop"
            ),
            _ => false,
        }
    }
}
impl Rows {
    fn select(&self, filter: &Filter) -> Result<Vec<&Row>, String> {
        let mut selected = Vec::with_capacity(self.rows.len());
        for (i, row) in self.rows.iter().enumerate() {
            if i % 256 == 0 && self.cancel.load(Ordering::Acquire) {
                return Err(expired());
            }
            if filter.matches(row) {
                selected.push(row);
            }
        }
        if filter.scope == "all" && filter.token == "all" {
            selected.sort_unstable_by_key(|r| {
                (
                    r.time.unwrap_or(0),
                    r.record.kind == "runtime",
                    r.record.seq,
                )
            });
        }
        Ok(selected)
    }
    pub fn write(
        &self,
        filter: &Filter,
        format: &str,
        mut out: impl Write,
        redact: impl Fn(&str) -> String,
    ) -> io::Result<()> {
        let rows = self.select(filter).map_err(io::Error::other)?;
        let mut chunk = String::new();
        let mut total = 0;
        let mut flush = |chunk: &mut String| -> io::Result<()> {
            if self.cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let text = redact(chunk);
            total += text.len();
            if total > MAX_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            out.write_all(text.as_bytes())?;
            chunk.clear();
            Ok(())
        };
        for row in rows {
            format_row(&row.record, format, filter.scope == "all", &mut chunk);
            if chunk.len() >= 128 * 1024 {
                flush(&mut chunk)?;
            }
        }
        flush(&mut chunk)
    }
}
fn format_row(e: &LogRecord, format: &str, combined: bool, out: &mut String) {
    let obj = serde_json::from_str::<Value>(&e.text).unwrap_or_default();
    if format == "jsonl" {
        if obj.is_object() {
            if combined {
                out.push_str("{\"kind\":\"");
                out.push_str(&e.kind);
                out.push('"');
                if obj.as_object().unwrap().is_empty() {
                    out.push('}');
                } else {
                    out.push(',');
                    out.push_str(&e.text.trim()[1..]);
                }
            } else {
                out.push_str(&e.text);
            }
        } else {
            let mut value = serde_json::json!({"message":e.text});
            if combined {
                value["kind"] = Value::String(e.kind.clone());
            }
            out.push_str(&value.to_string());
        }
        out.push('\n');
        return;
    }
    for (i, k) in [
        "ts",
        "kind",
        "category",
        "token_id",
        "token_name",
        "actor",
        "result",
        "method",
        "endpoint",
        "root",
        "path",
        "error",
        "message",
        "bytes",
        "persisted",
    ]
    .iter()
    .enumerate()
    {
        if i != 0 {
            out.push(',');
        }
        let cell = match *k {
            "kind" => e.kind.clone(),
            "persisted" => e.persisted.to_string(),
            "message" if !obj.is_object() => e.text.clone(),
            _ => {
                let value = if *k == "result" {
                    obj.get("code").or_else(|| obj.get("level"))
                } else {
                    obj.get(*k)
                };
                match value {
                    Some(Value::String(v)) => v.clone(),
                    Some(Value::Number(v)) => v.to_string(),
                    _ if *k == "result" => "—".into(),
                    _ => String::new(),
                }
            }
        };
        out.push_str(&crate::csv_escape_cell(&cell));
    }
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_and_both_formats_share_one_redacted_read_boundary() {
        let dir = std::env::temp_dir().join(crate::core::token::generate());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.log");
        std::fs::write(&path,concat!(
            "{\"ts\":\"2026-12-12T00:00:00Z\",\"token_id\":\"A\",\"token_name\":\"old\",\"endpoint\":\"/agent/v1/read\",\"path\":\"needle,HIDE\",\"code\":403}\n",
            "{\"ts\":\"2026-12-12T00:00:01Z\",\"token_name\":\"old\",\"endpoint\":\"/agent/v1/exec\",\"code\":202}\n"
        )).unwrap();
        let (audit, _) = Audit::new(path.clone(), 10000, 3);
        audit.protect_secret("HIDE");
        let runtime = Audit::runtime(dir.join("runtime.log"));
        runtime.runtime_entry("warning", "test");
        let history = History::default();
        let cancel = history.begin("test".into());
        let summary = history.load(cancel, [&audit, &runtime]).unwrap();
        assert_eq!(summary.owners.len(), 2);
        let mut filter = Filter::all_for_test();
        assert_eq!(history.preview(&filter).unwrap().count, 3);
        runtime.runtime_entry("info", "late");
        std::fs::write(path, "late").unwrap();
        let rows = history.get("test").unwrap();
        let mut out = vec![];
        rows.write(&filter, "jsonl", &mut out, str::to_owned)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(!text.contains("late") && !text.contains("HIDE"));
        for line in text.lines() {
            assert!(serde_json::from_str::<Value>(line).unwrap()["kind"].is_string());
        }
        filter.scope = "files".into();
        filter.token = "id:A".into();
        filter.result = "errors".into();
        filter.query = "needle".into();
        assert_eq!(history.preview(&filter).unwrap().count, 1);
        let mut csv = vec![];
        rows.write(&filter, "csv", &mut csv, str::to_owned).unwrap();
        assert!(String::from_utf8(csv).unwrap().contains("\"needle,"));
        filter.start = Some(i64::MAX);
        assert_eq!(history.preview(&filter).unwrap().count, 0);
        filter = Filter::all_for_test();
        filter.scope = "approvals".into();
        filter.token = "name:old".into();
        assert_eq!(history.preview(&filter).unwrap().count, 1);
        history.close(Some("old-session"));
        assert!(history.preview(&filter).is_ok());
        history.close(None);
        assert!(history.preview(&filter).is_err());
        assert!(
            rows.write(&filter, "csv", io::sink(), str::to_owned)
                .is_err()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn history_limit_cannot_replace_an_existing_export() {
        let dir = std::env::temp_dir().join(crate::core::token::generate());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.jsonl");
        std::fs::write(&path, "keep").unwrap();
        let target = crate::core::path_guard::Resolved {
            path: dir.canonicalize().unwrap().join("test.jsonl"),
            root: dir.canonicalize().unwrap(),
            requested_root: dir.clone(),
            requested_relative: "test.jsonl".into(),
            #[cfg(target_os = "macos")]
            binding: None,
            reject_reparse: true,
        };
        let rows = Rows {
            rows: vec![Row {
                record: LogRecord {
                    kind: "runtime".into(),
                    seq: 1,
                    text: "data".into(),
                    persisted: true,
                },
                time: None,
            }],
            cancel: Default::default(),
        };
        let result = crate::core::handle::write_with(&target, |file| {
            rows.write(&Filter::all_for_test(), "jsonl", file, |_| {
                "x".repeat(MAX_BYTES + 1)
            })
        });
        assert!(
            matches!(result,Err(crate::core::handle::Error::Io(e)) if e.kind()==io::ErrorKind::FileTooLarge)
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "keep");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
