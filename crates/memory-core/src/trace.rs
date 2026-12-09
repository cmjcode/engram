//! Bentuk baca seragam untuk event sesi agent (prompt, perintah, suntingan berkas,
//! panggilan MCP, pemakaian token, galat). Penyimpanannya tetap berkas spool JSONL per
//! giliran di `vault/sessions/<sesi>/`; tipe di sini adalah proyeksi yang dipakai MCP,
//! API, lensa UI, brief handoff, evaluator pelajaran, dan ekspor JSONL.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Nama skema ekspor JSONL (`engram sessions export`).
pub const SESSION_EVENT_SCHEMA: &str = "engram.session_event.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Prompt,
    Assistant,
    /// Tool selain yang punya jenis sendiri di bawah.
    ToolCall,
    /// Perintah shell.
    Command,
    FileEdit,
    FileRead,
    /// Panggilan tool server MCP (`mcp__<server>__<tool>`).
    Mcp,
    Usage,
    Error,
    Handoff,
}

impl EventKind {
    pub const ALL: [EventKind; 10] = [
        EventKind::Prompt,
        EventKind::Assistant,
        EventKind::ToolCall,
        EventKind::Command,
        EventKind::FileEdit,
        EventKind::FileRead,
        EventKind::Mcp,
        EventKind::Usage,
        EventKind::Error,
        EventKind::Handoff,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Prompt => "prompt",
            EventKind::Assistant => "assistant",
            EventKind::ToolCall => "tool_call",
            EventKind::Command => "command",
            EventKind::FileEdit => "file_edit",
            EventKind::FileRead => "file_read",
            EventKind::Mcp => "mcp",
            EventKind::Usage => "usage",
            EventKind::Error => "error",
            EventKind::Handoff => "handoff",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|k| k.as_str() == s).or(match s.as_str() {
            "user_message" | "user" => Some(EventKind::Prompt),
            "tool" => Some(EventKind::ToolCall),
            "edit" | "file" => Some(EventKind::FileEdit),
            "read" => Some(EventKind::FileRead),
            "token_usage" | "tokens" => Some(EventKind::Usage),
            _ => None,
        })
    }

    /// Daftar jenis dari teks dipisah koma; nama yang tidak dikenal diabaikan.
    pub fn parse_list(s: &str) -> Vec<Self> {
        let mut out = Vec::new();
        for k in s.split(',').filter_map(Self::parse) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }

    /// Jenis event sebuah pemanggilan tool, dari nama tool-nya. Mengenali konvensi nama
    /// Claude Code, Antigravity, Cursor, Windsurf, dan Codex.
    pub fn of_tool(tool_name: &str) -> Self {
        if mcp_server_of(tool_name).is_some() {
            return EventKind::Mcp;
        }
        match tool_name {
            n if is_command_tool(n) => EventKind::Command,
            "Edit"
            | "MultiEdit"
            | "Write"
            | "NotebookEdit"
            | "edit_file"
            | "write_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "create_file"
            | "apply_patch" => EventKind::FileEdit,
            "Read" | "NotebookRead" | "Grep" | "Glob" | "LS" | "read_file" | "view_file" | "view_file_outline" | "view_code_item"
            | "grep_search" | "find_by_name" | "list_dir" => EventKind::FileRead,
            _ => EventKind::ToolCall,
        }
    }

    /// Jenis yang berasal dari satu pemanggilan tool.
    pub fn is_tool(self) -> bool {
        matches!(self, EventKind::ToolCall | EventKind::Command | EventKind::FileEdit | EventKind::FileRead | EventKind::Mcp)
    }
}

pub fn is_command_tool(tool_name: &str) -> bool {
    matches!(tool_name, "Bash" | "run_command" | "exec_command" | "shell" | "shell_command" | "local_shell" | "run_terminal_cmd")
}

/// Nama server dari tool MCP `mcp__<server>__<tool>`.
pub fn mcp_server_of(tool_name: &str) -> Option<&str> {
    let rest = tool_name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some(server)
}

/// Exit code dari teks keluaran perintah yang gagal (`Exit code 1` di awal baris).
pub fn exit_code_from_text(text: &str) -> Option<i32> {
    for line in text.lines().take(6) {
        let l = line.trim().trim_start_matches("Error:").trim();
        for prefix in ["Exit code ", "exit code ", "Process exited with code ", "exit status "] {
            if let Some(rest) = l.strip_prefix(prefix) {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
                if let Ok(n) = digits.parse::<i32>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// Pemakaian token satu giliran (dijumlah dari laporan client).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TokenUsage {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
}

impl TokenUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0 && self.output_tokens == 0 && self.cache_read_tokens == 0 && self.cache_write_tokens == 0
    }

    pub fn add(&mut self, o: &TokenUsage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_tokens += o.cache_read_tokens;
        self.cache_write_tokens += o.cache_write_tokens;
        if self.model.is_empty() {
            self.model = o.model.clone();
        }
    }
}

/// Sesi asal sebuah sesi lanjutan (lihat [`handoff_marker`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HandoffRef {
    pub client: String,
    pub session_id: String,
}

/// Penanda di akhir prompt pertama sesi lanjutan. Hanya teks: siapa pun bisa mengetiknya,
/// jadi maknanya "teramati", bukan identitas terverifikasi.
pub fn handoff_marker(client: &str, session_id: &str) -> String {
    format!("[engram-handoff from={client} session={session_id}]")
}

pub fn parse_handoff_marker(text: &str) -> Option<HandoffRef> {
    let start = text.rfind("[engram-handoff ")?;
    let body = &text[start + "[engram-handoff ".len()..];
    let body = &body[..body.find(']')?];
    let (mut client, mut session) = (None, None);
    for part in body.split_whitespace() {
        match part.split_once('=') {
            Some(("from", v)) => client = Some(v),
            Some(("session", v)) => session = Some(v),
            _ => {}
        }
    }
    let ok = |v: &str| !v.is_empty() && v.len() <= 80 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    match (client, session) {
        (Some(c), Some(s)) if ok(c) && ok(s) => Some(HandoffRef { client: c.to_string(), session_id: s.to_string() }),
        _ => None,
    }
}

/// Satu event sesi dalam bentuk seragam.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionEvent {
    /// `ev:<sesi>:<nomor_prompt>:<indeks_baris>`; stabil selama spool tidak dihapus.
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub project: Option<String>,
    pub prompt_number: u32,
    pub kind: EventKind,
    #[serde(default)]
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// ID pemanggilan tool dari client (bila ada).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// Ringkasan satu baris: perintah, path berkas, atau argumen utama.
    #[serde(default)]
    pub summary: String,
    /// Teks prompt, jawaban, respons tool, atau pesan galat (bisa dipotong).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_read: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_modified: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffRef>,
    /// Input tool mentah (sudah diredaksi); hanya bila diminta lewat [`EventFilter::with_input`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    /// Giliran event ini sudah dirangkum menjadi episode.
    #[serde(default)]
    pub summarized: bool,
}

impl SessionEvent {
    /// Gagal: ditandai gagal oleh client, atau perintah dengan exit code bukan nol.
    pub fn is_failure(&self) -> bool {
        self.failed || self.exit_code.is_some_and(|c| c != 0) || self.kind == EventKind::Error
    }

    /// Kunci "panggilan yang sama": tool + ringkasan input. Dipakai untuk melihat apakah
    /// panggilan yang gagal kemudian diulang dan berhasil.
    pub fn call_key(&self) -> String {
        format!("{}\u{1f}{}", self.tool.as_deref().unwrap_or(""), self.summary)
    }
}

/// Urai ID event menjadi (sesi, nomor prompt, indeks baris).
pub fn parse_event_id(id: &str) -> Option<(String, u32, usize)> {
    let rest = id.trim().strip_prefix("ev:")?;
    let (rest, idx) = rest.rsplit_once(':')?;
    let (session, prompt) = rest.rsplit_once(':')?;
    Some((session.to_string(), prompt.parse().ok()?, idx.parse().ok()?))
}

#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    /// Kosong = semua jenis.
    pub kinds: Vec<EventKind>,
    pub failed_only: bool,
    /// Semua kata harus muncul (tanpa beda huruf besar/kecil) di tool, ringkasan, atau teks.
    pub query: Option<String>,
    /// 0 = tanpa batas; bila terlampaui, yang TERBARU dipertahankan.
    pub limit: usize,
    /// Batas karakter `text`; 0 = tanpa pemotongan.
    pub text_max: usize,
    pub with_input: bool,
}

impl EventFilter {
    pub fn matches(&self, e: &SessionEvent) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind) {
            return false;
        }
        if self.failed_only && !e.is_failure() {
            return false;
        }
        if let Some(q) = self.query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            let hay = format!("{} {} {}", e.tool.as_deref().unwrap_or(""), e.summary, e.text.as_deref().unwrap_or("")).to_lowercase();
            if !q.to_lowercase().split_whitespace().all(|term| hay.contains(term)) {
                return false;
            }
        }
        true
    }
}

/// Apa yang terjadi pada panggilan identik berikutnya setelah sebuah kegagalan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetryOutcome {
    Succeeded,
    FailedAgain,
    NeverRetried,
}

/// Untuk event gagal di `events[idx]`: nasib panggilan identik berikutnya (tool + input sama).
pub fn retry_outcome(events: &[SessionEvent], idx: usize) -> RetryOutcome {
    let Some(e) = events.get(idx) else { return RetryOutcome::NeverRetried };
    let key = e.call_key();
    match events[idx + 1..].iter().find(|n| n.kind.is_tool() && n.call_key() == key) {
        Some(n) if n.is_failure() => RetryOutcome::FailedAgain,
        Some(_) => RetryOutcome::Succeeded,
        None => RetryOutcome::NeverRetried,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: EventKind, tool: &str, summary: &str, failed: bool) -> SessionEvent {
        SessionEvent {
            id: "ev:s:1:0".into(),
            session_id: "s".into(),
            client: "claude-code".into(),
            project: None,
            prompt_number: 1,
            kind,
            at: String::new(),
            tool: Some(tool.into()),
            tool_use_id: None,
            summary: summary.into(),
            text: None,
            failed,
            exit_code: None,
            duration_ms: None,
            mcp_server: None,
            files_read: vec![],
            files_modified: vec![],
            usage: None,
            handoff: None,
            input: None,
            summarized: false,
        }
    }

    #[test]
    fn classifies_tools() {
        assert_eq!(EventKind::of_tool("Bash"), EventKind::Command);
        assert_eq!(EventKind::of_tool("Edit"), EventKind::FileEdit);
        assert_eq!(EventKind::of_tool("Grep"), EventKind::FileRead);
        assert_eq!(EventKind::of_tool("mcp__engram__recall"), EventKind::Mcp);
        assert_eq!(mcp_server_of("mcp__engram__recall"), Some("engram"));
        assert_eq!(mcp_server_of("mcp__x"), None);
        assert_eq!(EventKind::of_tool("WebFetch"), EventKind::ToolCall);
        assert_eq!(EventKind::parse_list("command, file_edit,ngawur,command"), vec![EventKind::Command, EventKind::FileEdit]);
    }

    #[test]
    fn exit_code_and_ids() {
        assert_eq!(exit_code_from_text("Exit code 101\nerror[E0308]"), Some(101));
        assert_eq!(exit_code_from_text("Error: Exit code 2"), Some(2));
        assert_eq!(exit_code_from_text("semua tes lolos"), None);
        assert_eq!(parse_event_id("ev:abc-1:3:12"), Some(("abc-1".into(), 3, 12)));
        assert_eq!(parse_event_id("ep:abc"), None);
    }

    #[test]
    fn handoff_marker_roundtrip() {
        let m = handoff_marker("claude-code", "ea7f-210f");
        let r = parse_handoff_marker(&format!("lanjutkan tugas ini\n\n{m}")).unwrap();
        assert_eq!((r.client.as_str(), r.session_id.as_str()), ("claude-code", "ea7f-210f"));
        assert!(parse_handoff_marker("[engram-handoff from=a b session=../x]").is_none());
        assert!(parse_handoff_marker("tanpa penanda").is_none());
    }

    #[test]
    fn filter_and_retry_outcome() {
        let evs = vec![
            ev(EventKind::Command, "Bash", "cargo test -p memory-core", true),
            ev(EventKind::Command, "Bash", "cargo build", false),
            ev(EventKind::Command, "Bash", "cargo test -p memory-core", false),
            ev(EventKind::Command, "Bash", "npm test", true),
        ];
        assert_eq!(retry_outcome(&evs, 0), RetryOutcome::Succeeded);
        assert_eq!(retry_outcome(&evs, 3), RetryOutcome::NeverRetried);
        let f = EventFilter { failed_only: true, query: Some("CARGO test".into()), ..Default::default() };
        assert_eq!(evs.iter().filter(|e| f.matches(e)).count(), 1);
    }
}
