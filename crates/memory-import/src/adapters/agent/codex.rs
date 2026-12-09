//! Pembaca session store Codex CLI: `~/.codex/sessions/<tahun>/<bulan>/<hari>/rollout-*.jsonl`.
//!
//! Format (dicek terhadap berkas nyata Codex CLI, Februari 2026; contoh di
//! `tests/fixtures/codex/rollout-sample.jsonl`): satu JSON per baris dengan `type` dan
//! `payload`.
//! - `session_meta`: `payload.id`, `payload.cwd`.
//! - `event_msg` `task_started` / `task_complete`: batas giliran.
//! - `response_item` `message`: `role` user/assistant/developer, `content[].text`. Pesan
//!   user yang disuntik harness (`<environment_context>`, `# AGENTS.md instructions`)
//!   bukan prompt pengguna.
//! - `response_item` `function_call` (+ `function_call_output`): `name`, `arguments` (JSON
//!   dalam string), keluaran teks berawalan `Exit code: N`.
//! - `response_item` `custom_tool_call` (+ `custom_tool_call_output`): `apply_patch` dengan
//!   `input` berisi patch; keluaran JSON `{output, metadata: {exit_code, duration_seconds}}`.
//! - `event_msg` `token_count`: `info` sering `null`; bentuk `info.last_token_usage` belum
//!   terlihat terisi di berkas nyata, jadi dibaca secara toleran.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use memory_core::trace::TokenUsage;
use serde_json::{Value, json};

use super::{ParsedSession, SessionStoreReader, StoredSession, StoredTool, StoredTurn};

pub struct CodexReader {
    root: PathBuf,
}

impl CodexReader {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                walk(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|x| x == "jsonl") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
        {
            out.push(p);
        }
    }
}

impl SessionStoreReader for CodexReader {
    fn client(&self) -> &'static str {
        "codex"
    }

    fn discover(&self, since: Option<SystemTime>) -> Vec<StoredSession> {
        let mut files = Vec::new();
        walk(&self.root, 0, &mut files);
        let mut out: Vec<StoredSession> = files
            .into_iter()
            .filter_map(|path| {
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
                since.is_none_or(|s| modified >= s).then_some(StoredSession { path, modified })
            })
            .collect();
        out.sort_by_key(|s| s.modified);
        out
    }

    fn read(&self, s: &StoredSession) -> Result<ParsedSession, String> {
        let text = std::fs::read_to_string(&s.path).map_err(|e| e.to_string())?;
        parse_rollout(&text)
    }
}

/// Pesan `role=user` yang disuntik harness, bukan ketikan pengguna.
fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<') || t.starts_with("# AGENTS.md")
}

fn message_text(payload: &Value) -> String {
    payload["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Berkas yang disentuh sebuah patch `apply_patch`.
pub fn patch_files(patch: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in patch.lines() {
        for prefix in ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "] {
            if let Some(p) = line.strip_prefix(prefix).map(str::trim).filter(|p| !p.is_empty())
                && !out.iter().any(|x| x == p)
            {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// Keluaran tool Codex -> (respons ternormalisasi, gagal?).
fn parse_output(raw: &str) -> (Value, bool) {
    if let Ok(v) = serde_json::from_str::<Value>(raw)
        && v.is_object()
        && v.get("output").is_some()
    {
        let exit = v["metadata"]["exit_code"].as_i64();
        let mut resp = json!({"output": v["output"]});
        if let Some(c) = exit {
            resp["exit_code"] = json!(c);
        }
        if let Some(sec) = v["metadata"]["duration_seconds"].as_f64() {
            resp["duration_ms"] = json!((sec * 1000.0).round() as u64);
        }
        return (resp, exit.is_some_and(|c| c != 0));
    }
    let mut lines = raw.lines();
    let exit = lines.next().and_then(|l| l.trim().strip_prefix("Exit code:")).and_then(|n| n.trim().parse::<i64>().ok());
    let Some(code) = exit else { return (json!({"output": raw}), false) };
    let body = match raw.split_once("\nOutput:\n") {
        Some((_, b)) => b,
        None => raw.split_once('\n').map(|(_, b)| b).unwrap_or(""),
    };
    (json!({"output": body, "exit_code": code}), code != 0)
}

fn add_usage(total: &mut Option<TokenUsage>, info: &Value, model: &str) {
    let last = &info["last_token_usage"];
    if !last.is_object() {
        return;
    }
    let n = |k: &str| last[k].as_u64().unwrap_or(0);
    let cached = n("cached_input_tokens");
    let u = TokenUsage {
        model: model.to_string(),
        input_tokens: n("input_tokens").saturating_sub(cached),
        output_tokens: n("output_tokens"),
        cache_read_tokens: cached,
        cache_write_tokens: 0,
    };
    if u.is_empty() {
        return;
    }
    match total {
        Some(t) => t.add(&u),
        None => *total = Some(u),
    }
}

/// Urai satu berkas rollout. Baris yang bukan JSON dilewati; berkas tanpa `session_meta`
/// ditolak.
pub fn parse_rollout(text: &str) -> Result<ParsedSession, String> {
    let mut out = ParsedSession::default();
    let mut cur: Option<StoredTurn> = None;
    let mut model = String::new();
    let close = |cur: &mut Option<StoredTurn>, turns: &mut Vec<StoredTurn>| {
        if let Some(t) = cur.take()
            && (!t.prompt.trim().is_empty() || !t.tools.is_empty())
        {
            turns.push(t);
        }
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let p = &v["payload"];
        let kind = v["type"].as_str().unwrap_or("");
        let ptype = p["type"].as_str().unwrap_or("");
        match (kind, ptype) {
            ("session_meta", _) => {
                out.id = p["id"].as_str().or_else(|| p["session_id"].as_str()).unwrap_or("").to_string();
                out.cwd = p["cwd"].as_str().map(str::to_string).filter(|c| !c.is_empty());
            }
            ("turn_context", _) => {
                if let Some(m) = p["model"].as_str() {
                    model = m.to_string();
                }
            }
            ("event_msg", "task_started") => {
                close(&mut cur, &mut out.turns);
                cur = Some(StoredTurn::default());
            }
            ("event_msg", "task_complete") => {
                if let Some(t) = cur.as_mut() {
                    t.complete = true;
                    if t.assistant.is_none() {
                        t.assistant = p["last_agent_message"].as_str().map(str::to_string).filter(|a| !a.trim().is_empty());
                    }
                }
                close(&mut cur, &mut out.turns);
            }
            ("event_msg", "token_count") => {
                if let Some(t) = cur.as_mut() {
                    add_usage(&mut t.usage, &p["info"], &model);
                }
            }
            ("response_item", "message") => {
                let text = message_text(p);
                match p["role"].as_str().unwrap_or("") {
                    "user" if !text.is_empty() && !is_injected(&text) => {
                        let t = cur.get_or_insert_with(StoredTurn::default);
                        if !t.prompt.is_empty() {
                            t.prompt.push_str("\n\n");
                        }
                        t.prompt.push_str(&text);
                    }
                    "assistant" if !text.is_empty() => {
                        if let Some(t) = cur.as_mut() {
                            t.assistant = Some(text);
                        }
                    }
                    _ => {}
                }
            }
            ("response_item", "function_call") => {
                let Some(t) = cur.as_mut() else { continue };
                let raw = p["arguments"].as_str().unwrap_or("");
                let input = serde_json::from_str::<Value>(raw).ok().filter(Value::is_object).unwrap_or_else(|| json!({"arguments": raw}));
                t.tools.push(StoredTool {
                    id: p["call_id"].as_str().map(str::to_string),
                    name: p["name"].as_str().unwrap_or("tool").to_string(),
                    input,
                    response: Value::Null,
                    failed: false,
                });
            }
            ("response_item", "custom_tool_call") => {
                let Some(t) = cur.as_mut() else { continue };
                let name = p["name"].as_str().unwrap_or("tool").to_string();
                let raw = p["input"].as_str().unwrap_or("");
                let input = if name == "apply_patch" {
                    let files = patch_files(raw);
                    for f in &files {
                        if !t.files_modified.contains(f) {
                            t.files_modified.push(f.clone());
                        }
                    }
                    json!({"file_path": files.first().cloned().unwrap_or_default(), "files": files, "patch": raw})
                } else {
                    json!({"input": raw})
                };
                t.tools.push(StoredTool {
                    id: p["call_id"].as_str().map(str::to_string),
                    name,
                    input,
                    response: Value::Null,
                    failed: false,
                });
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                let Some(t) = cur.as_mut() else { continue };
                let id = p["call_id"].as_str();
                if let Some(tool) = t.tools.iter_mut().rev().find(|x| x.id.as_deref() == id) {
                    let (resp, failed) = parse_output(p["output"].as_str().unwrap_or(""));
                    tool.response = resp;
                    tool.failed = failed;
                }
            }
            _ => {}
        }
    }
    close(&mut cur, &mut out.turns);
    if out.id.trim().is_empty() {
        return Err("tidak ada session_meta".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../../tests/fixtures/codex/rollout-sample.jsonl");

    #[test]
    fn parses_turns_tools_and_usage() {
        let s = parse_rollout(SAMPLE).unwrap();
        assert_eq!(s.id, "019c1f90-0000-7000-8000-000000000001");
        assert_eq!(s.cwd.as_deref(), Some("/work/sample-app"));
        assert_eq!(s.turns.len(), 2);

        let t = &s.turns[0];
        assert!(t.complete);
        // Pesan suntikan harness tidak menjadi prompt.
        assert_eq!(t.prompt, "Perbaiki tes yang gagal di modul parser");
        assert_eq!(t.tools.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["shell_command", "apply_patch", "shell_command"]);
        assert_eq!(t.tools[0].input["command"], "cargo test -p parser");
        assert!(t.tools[0].failed);
        assert_eq!(t.tools[0].response["exit_code"], 101);
        assert_eq!(t.tools[0].response["output"], "test parse_empty ... FAILED\n");
        assert!(!t.tools[1].failed);
        assert_eq!(t.tools[1].response["duration_ms"], 250);
        assert_eq!(t.tools[1].input["file_path"], "src/parser.rs");
        assert!(!t.tools[2].failed);
        assert_eq!(t.files_modified, ["src/parser.rs", "src/parser_tests.rs"]);
        assert!(t.assistant.as_deref().unwrap().starts_with("Parser sekarang"));
        let u = t.usage.as_ref().unwrap();
        assert_eq!((u.input_tokens, u.cache_read_tokens, u.output_tokens, u.model.as_str()), (500, 1000, 120, "gpt-sample"));

        // Giliran kedua belum ditutup `task_complete`: tidak boleh diimpor.
        let t = &s.turns[1];
        assert!(!t.complete);
        assert_eq!(t.prompt, "Sekarang rapikan dokumentasinya");
        assert_eq!(t.tools.len(), 1);
        assert_eq!(t.tools[0].response, Value::Null);
    }

    #[test]
    fn broken_files_are_rejected_not_panicking() {
        assert!(parse_rollout("").is_err());
        assert!(parse_rollout("bukan json\n{\"type\":\"event_msg\"}\n").is_err());
        assert_eq!(parse_output("tanpa kode keluar"), (json!({"output": "tanpa kode keluar"}), false));
    }

    #[test]
    fn discover_finds_rollout_files_only() {
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp.path().join("2026").join("02").join("03");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-02-03T01-14-45-abc.jsonl"), SAMPLE).unwrap();
        std::fs::write(day.join("catatan.jsonl"), "{}").unwrap();
        let r = CodexReader::new(tmp.path().to_path_buf());
        let found = r.discover(None);
        assert_eq!(found.len(), 1);
        assert_eq!(r.read(&found[0]).unwrap().turns.len(), 2);
        let future = SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(r.discover(Some(future)).is_empty());
    }
}
