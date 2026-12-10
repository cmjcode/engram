use std::sync::Arc;

use memory_core::MemoryConfig;
use memory_import::Importer;
use memory_jobs::Runtime;
use memory_llm::mock::{ScriptedLlm, last_user};
use memory_llm::{ChatRequest, HashEmbedder};
use serde_json::{Value, json};

use crate::{AppState, ServiceControl, ServiceInfo, router};

const DIM: usize = 64;

fn llm(req: &ChatRequest) -> memory_llm::Result<String> {
    let user = last_user(req);
    Ok(match req.task.as_str() {
        "segment" => {
            let n = user.lines().filter(|l| l.starts_with('[')).count();
            json!({"segments": (0..n).map(|i| json!({"start": i, "end": i, "significance": 0.9})).collect::<Vec<_>>()}).to_string()
        }
        "extract" => json!({"title": "Toko batik", "summary": "Pakde membuka toko batik",
            "entities": [{"name": "Budi", "kind": "person", "is_self": true}, {"name": "Pakde Karno", "kind": "person", "aliases": ["Karno"]}],
            "facts": [{"subject": "Pakde Karno", "predicate": "membuka", "object": "toko batik di Solo", "category": "pekerjaan", "quote": "Pakde Karno membuka toko batik di Solo"}],
            "kin": [{"person": "Pakde Karno", "term": "pakde", "quote": "Pakde Karno"}]}).to_string(),
        "interview" => json!({"text": "Ceritakan masa kecil Bapak?"}).to_string(),
        "session" => {
            if user.contains("Pengguna: halo") {
                json!({"skip": true, "skip_reason": "basa-basi"}).to_string()
            } else {
                json!({
                    "skip": false,
                    "summary": {"request": "Perbaiki bug token login", "investigated": "src/auth.rs", "learned": "expiry memakai detik, bukan milidetik", "completed": "Perbaikan di src/auth.rs", "next_steps": "tambah tes regresi"},
                    "observations": [{
                        "obs_type": "bugfix", "title": "Bug expiry token login diperbaiki",
                        "narrative": "Token login kedaluwarsa terlalu cepat karena expiry dihitung dalam milidetik di src/auth.rs; diperbaiki menjadi detik.",
                        "concepts": ["token expiry"], "files_read": ["src/auth.rs"], "files_modified": ["src/auth.rs"],
                        "entities": [{"name": "src/auth.rs", "kind": "component"}, {"name": "LLM-MEMORY", "kind": "project"}],
                        "facts": [{"subject": "LLM-MEMORY", "predicate": "menyimpan expiry token dalam", "object": "detik", "category": "konvensi_kode", "quote": "expiry dihitung dalam detik"}],
                        "decisions": [{"situation": "token kedaluwarsa terlalu cepat", "action": "ubah satuan expiry ke detik", "reason": "server membandingkan dengan epoch detik"}],
                        "lessons": [{"kind": "pitfall", "title": "Expiry token harus dalam detik", "detail": "Jangan pakai milidetik", "quote": "expiry dihitung dalam detik"}],
                        "quotes": ["expiry dihitung dalam detik"]
                    }]
                }).to_string()
            }
        }
        _ => json!({"text": "ok"}).to_string(),
    })
}

async fn spawn(token: Option<&str>) -> (String, AppState, tempfile::TempDir) {
    spawn_with(token, None).await
}

async fn spawn_with(token: Option<&str>, services: Option<Arc<dyn ServiceControl>>) -> (String, AppState, tempfile::TempDir) {
    spawn_full(token, services, None, &[]).await
}

/// Server dengan token global opsional dan token per subjek `(subjek, token)`.
async fn spawn_tenant(token: Option<&str>, subject_tokens: &[(&str, &str)]) -> (String, AppState, tempfile::TempDir) {
    spawn_full(token, None, None, subject_tokens).await
}

async fn spawn_full(
    token: Option<&str>,
    services: Option<Arc<dyn ServiceControl>>,
    config_path: Option<std::path::PathBuf>,
    subject_tokens: &[(&str, &str)],
) -> (String, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = dir.path().to_path_buf();
    cfg.vault.default_subject = "budi".into();
    cfg.server.token_env = None;
    let rt = Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await.unwrap();
    let importer = Importer::new(rt.pipeline.clone(), None);
    let mut st = AppState::new(rt, importer);
    st.token = token.map(|t| Arc::new(t.to_string()));
    st.subject_tokens = Arc::new(subject_tokens.iter().map(|(s, t)| (t.to_string(), s.to_string())).collect());
    st.services = services;
    st.config_path = config_path;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(st.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), st, dir)
}

async fn post(c: &reqwest::Client, url: String, body: Value) -> Value {
    let r = c.post(&url).json(&body).send().await.unwrap();
    let status = r.status();
    if !status.is_success() {
        panic!("{url} -> {status}: {}", r.text().await.unwrap_or_default());
    }
    r.json().await.unwrap()
}

#[tokio::test]
async fn http_api_and_mcp_end_to_end() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let html = c.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("engram"));
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi", "birth": "1979-03-10"})).await;
    let r = post(
        &c,
        format!("{base}/api/subjects/budi/remember"),
        json!({"text": "Pakde Karno membuka toko batik di Solo waktu saya kecil.", "source": "uji"}),
    )
    .await;
    assert!(r["job_id"].is_string());
    st.rt.drain().await.unwrap();

    let stats: Value = c.get(format!("{base}/api/subjects/budi/stats")).send().await.unwrap().json().await.unwrap();
    assert_eq!(stats["stats"]["episodes"], 1);
    let eps: Value = c.get(format!("{base}/api/subjects/budi/episodes")).send().await.unwrap().json().await.unwrap();
    assert_eq!(eps.as_array().unwrap().len(), 1);
    let stream: Value = c.get(format!("{base}/api/subjects/budi/stream")).send().await.unwrap().json().await.unwrap();
    assert!(stream.is_array());
    let facts: Value = c.get(format!("{base}/api/subjects/budi/facts")).send().await.unwrap().json().await.unwrap();
    assert_eq!(facts.as_array().unwrap().len(), 1);
    assert_eq!(facts[0]["entity_name"], "Pakde Karno");
    let kin: Value = c.get(format!("{base}/api/subjects/budi/kin")).send().await.unwrap().json().await.unwrap();
    assert_eq!(kin.as_array().unwrap().len(), 1);
    assert_eq!(kin[0]["from_name"], "Pakde Karno");
    assert_eq!(kin[0]["relation_label"], "pakde");
    let rec = post(&c, format!("{base}/api/subjects/budi/recall"), json!({"query": "toko batik Pakde Karno"})).await;
    assert_eq!(rec["found"], true);
    let fam: Value = c.get(format!("{base}/api/subjects/budi/family")).send().await.unwrap().json().await.unwrap();
    assert!(fam["edges"].as_array().unwrap().iter().any(|e| e["label"] == "pakde"));
    let q: Value = c.get(format!("{base}/api/subjects/budi/interview/next")).send().await.unwrap().json().await.unwrap();
    assert!(q["question"].as_str().unwrap().contains("masa kecil"));
    let bad = c.get(format!("{base}/api/subjects/bud%27i/stats")).send().await.unwrap();
    assert_eq!(bad.status(), 400);

    // Import multipart (foto + caption berpasangan).
    let form = reqwest::multipart::Form::new()
        .part("file", reqwest::multipart::Part::bytes(b"Lebaran 1995 di rumah Mbah bersama sepupu.".to_vec()).file_name("lebaran.txt"))
        .part("file", reqwest::multipart::Part::bytes(vec![0xFF, 0xD8]).file_name("lebaran.jpg"))
        .part(
            "file",
            reqwest::multipart::Part::bytes(b"Catatan harian tentang sawah Bapak di Klaten.".to_vec()).file_name("../../catatan.md"),
        );
    let imp: Value = c.post(format!("{base}/api/subjects/budi/import")).multipart(form).send().await.unwrap().json().await.unwrap();
    assert_eq!(imp["queued"], 2, "{imp}");
    st.rt.drain().await.unwrap();
    let b: Value = c.get(format!("{base}/api/batches/{}", imp["batch_id"].as_str().unwrap())).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["batch"]["done"], 2);

    // MCP lewat HTTP.
    let init = post(
        &c,
        format!("{base}/mcp"),
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "engram");
    // Versi tidak dikenal -> versi terbaru yang didukung server.
    let init2 = post(
        &c,
        format!("{base}/mcp"),
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2030-01-01"}}),
    )
    .await;
    assert_eq!(init2["result"]["protocolVersion"], crate::mcp::PROTOCOL_VERSION);
    // Streamable HTTP: GET membuka stream SSE, tanpa Accept SSE -> 405.
    let no_sse = c.get(format!("{base}/mcp")).send().await.unwrap();
    assert_eq!(no_sse.status(), 405);
    let sse = c.get(format!("{base}/mcp")).header("Accept", "text/event-stream").send().await.unwrap();
    assert_eq!(sse.status(), 200);
    assert!(sse.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    drop(sse);
    // Profil coding hanya memuat tool sesi koding; profil tidak dikenal -> 400.
    let coding = post(&c, format!("{base}/mcp?profile=coding"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    let coding_names: Vec<&str> = coding["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(coding_names, crate::mcp::CODING_TOOLS);
    assert_eq!(
        c.post(format!("{base}/mcp?profile=nope"))
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let notif = c.post(format!("{base}/mcp")).json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).send().await.unwrap();
    assert_eq!(notif.status(), 202);
    let tools = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["recall", "who_is", "timeline", "principles", "persona_context", "family_tree", "remember", "memory_gaps", "compact"] {
        assert!(names.contains(&n), "{n}");
    }
    let recall_tool = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "recall").unwrap();
    assert_eq!(recall_tool["annotations"]["readOnlyHint"], true);
    assert_eq!(recall_tool["outputSchema"]["type"], "object");
    let comp = post(
        &c,
        format!("{base}/mcp"),
        json!({"jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": {"name": "compact", "arguments": {"mode": "candidates"}}}),
    )
    .await;
    assert_eq!(comp["result"]["isError"], false, "{comp}");
    assert_eq!(comp["result"]["structuredContent"]["mode"], "candidates");
    assert!(comp["result"]["structuredContent"]["candidates"].is_object());
    let call = post(
        &c,
        format!("{base}/mcp"),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "who_is", "arguments": {"name": "Karno"}}}),
    )
    .await;
    let text = call["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("pakde dari subjek"), "{text}");
    let none = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "resep rendang padang"}}})).await;
    assert!(none["result"]["content"][0]["text"].as_str().unwrap().contains("Tidak ada catatan"));
    let unknown = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 5, "method": "nope"})).await;
    assert_eq!(unknown["error"]["code"], -32601);
    let persona = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "persona_context", "arguments": {"question": "toko batik", "as_of": "1990-01-01"}}})).await;
    assert!(persona["result"]["content"][0]["text"].as_str().unwrap().contains("TIDAK tahu"));
}

#[tokio::test]
async fn mcp_progressive_disclosure_budget_and_redaction() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    // Rahasia di teks yang diingat tidak pernah tersimpan mentah; blok <private> dibuang.
    let secret_text = "Pakde Karno membuka toko batik di Solo. <private>alamat rumah rahasia</private> Token deploy: ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghij0123 dipakai CI.";
    let r = post(&c, format!("{base}/api/subjects/budi/remember"), json!({"text": secret_text, "source": "claude-code:LLM-MEMORY"})).await;
    let src: Value = c.get(format!("{base}/api/sources/{}", r["source_id"].as_str().unwrap())).send().await.unwrap().json().await.unwrap();
    let stored = serde_json::to_string(&src).unwrap();
    assert!(!stored.contains("ghp_ABCDEFGHIJ"), "{stored}");
    assert!(!stored.contains("alamat rumah rahasia"), "{stored}");
    assert!(stored.contains("<redacted type='github_pat'/>"), "{stored}");
    assert_eq!(src["source"]["project"], "LLM-MEMORY");
    // Teks yang seluruhnya privat ditolak.
    let bad = c.post(format!("{base}/api/subjects/budi/remember")).json(&json!({"text": "<private>semua</private>"})).send().await.unwrap();
    assert_eq!(bad.status(), 400);
    st.rt.drain().await.unwrap();

    // recall lewat MCP: indeks ringkas + structuredContent; get_episodes mengambil detail.
    let rec = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "toko batik Pakde Karno", "project": "LLM-MEMORY"}}})).await;
    let text = rec["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Indeks memori"), "{text}");
    // structuredContent ramping: teks konteks yang sama + ID butir, bukan RecallResult utuh.
    let sc = &rec["result"]["structuredContent"];
    assert_eq!(sc["context"].as_str().unwrap(), text);
    assert!(sc.get("episodes").is_none() && sc.get("dispositions").is_none(), "{sc}");
    let id = sc["refs"]["episodes"][0].as_str().unwrap().to_string();
    let det = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "get_episodes", "arguments": {"ids": [format!("ep:{id}")]}}})).await;
    assert_eq!(det["result"]["isError"], false, "{det}");
    assert!(det["result"]["content"][0]["text"].as_str().unwrap().contains("toko batik"));
    // Anggaran kecil memotong teks pada pagar terakhir.
    let small = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "toko batik", "detail": "full", "budget": 200}}})).await;
    assert!(small["result"]["content"][0]["text"].as_str().unwrap().chars().count() <= 200 * 4 + 400);
    // timeline dengan jangkar & project_context slim.
    let tl = post(
        &c,
        format!("{base}/mcp"),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "timeline", "arguments": {"anchor": id}}}),
    )
    .await;
    assert!(tl["result"]["content"][0]["text"].as_str().unwrap().contains("<- jangkar"));
    let pc = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "project_context", "arguments": {"project": "LLM-MEMORY", "budget": 800}}})).await;
    assert_eq!(pc["result"]["structuredContent"]["found"], true, "{pc}");
    assert!(pc["result"]["content"][0]["text"].as_str().unwrap().chars().count() <= 800 * 4 + 400);
    // Episode tersimpan dengan project (bukan null) dan API by-ids bekerja.
    let by: Value = post(&c, format!("{base}/api/subjects/budi/episodes/by-ids"), json!({"ids": [id]})).await;
    assert_eq!(by["episodes"][0]["project"], "LLM-MEMORY");
    let lessons: Value = c.get(format!("{base}/api/subjects/budi/lessons")).send().await.unwrap().json().await.unwrap();
    assert!(lessons.is_array());
}

#[tokio::test]
async fn mcp_recall_output_stays_bounded_with_many_dispositions() {
    use memory_core::model::Disposition;
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    post(
        &c,
        format!("{base}/api/subjects/budi/remember"),
        json!({"text": "Vlog SurrealKV membengkak karena episode ditulis ulang berkali-kali.", "source": "claude-code:ENGRAM"}),
    )
    .await;
    st.rt.drain().await.unwrap();
    // Kasus nyata: 213 disposisi berbukti panjang; kata "dan"/"cara" di query dulu mencocokkan semuanya.
    let quote = "Query bukti: BACKEND/query_validasi/bukti_pod_accounting_vs_poe.sql ".repeat(4);
    for i in 0..200 {
        let d: Disposition = serde_json::from_value(json!({
            "id": format!("d{i:03}"), "subject": "budi", "kind": "trait", "label": format!("sifat {i} dan cara kerja"),
            "description": "Subjek analitis dan berbasis bukti, memeriksa cara kerja data dan sistem secara teliti.",
            "confidence": 0.9, "status": "active",
            "evidence": (0..5).map(|k| json!({"episode_id": format!("ep{i}{k}"), "quote": quote})).collect::<Vec<_>>()
        }))
        .unwrap();
        st.rt.store.put_disposition(&d).await.unwrap();
    }
    let rec = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "kenapa vlog SurrealKV membengkak dan cara mengatasinya", "project": "ENGRAM", "limit": 6}}})).await;
    let size = serde_json::to_string(&rec["result"]).unwrap().len();
    assert!(size < 16_000, "output recall {size} byte: {rec}");
    let refs = &rec["result"]["structuredContent"]["refs"];
    assert!(refs["dispositions"].as_array().unwrap().is_empty(), "disposisi tak relevan lolos: {refs}");
    // Disposisi yang disebut namanya tetap muncul, dibatasi.
    let rec = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "analitis teliti memeriksa data sistem", "kinds": ["disposition"]}}})).await;
    let n = rec["result"]["structuredContent"]["refs"]["dispositions"].as_array().unwrap().len();
    assert!((1..=3).contains(&n), "{rec}");
}

#[tokio::test]
async fn mcp_principles_output_stays_bounded_with_many_principles() {
    use memory_core::model::Principle;
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    // Kasus nyata: 236 prinsip × ~9 bukti → `structuredContent` ~1,6 MB.
    let long = "dengan menjaga keutuhan data sumber dan menerapkan aturan ketat pada parameter skala ".repeat(6);
    for i in 0..240 {
        let p: Principle = serde_json::from_value(json!({
            "id": format!("pr{i:03}"), "subject": "budi", "domain": format!("domain {i}"),
            "statement": format!("Dalam pengembangan bidang {i}, ia {long}"),
            "confidence": 0.5 + (i % 40) as f32 / 100.0, "status": "active",
            "evidence": (0..9).map(|k| json!({"episode_id": format!("ep{i}x{k}"), "quote": long})).collect::<Vec<_>>()
        }))
        .unwrap();
        st.rt.store.put_principle(&p).await.unwrap();
    }
    for (id, args) in [(1, json!({})), (2, json!({"situation": "merancang tool MCP untuk agen AI"})), (3, json!({"limit": 30}))] {
        let r = post(
            &c,
            format!("{base}/mcp"),
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "principles", "arguments": args}}),
        )
        .await;
        let size = serde_json::to_string(&r["result"]).unwrap().len();
        assert!(size < 24_000, "principles {args} → {size} byte");
        let ps = r["result"]["structuredContent"]["principles"].as_array().unwrap_or_else(|| panic!("{r}"));
        assert!(ps.len() <= 30, "{args}");
        // Bukti hanya ID, bukan kutipan episode.
        for p in ps {
            assert!(p["evidence"].as_array().unwrap().iter().all(Value::is_string), "{p}");
        }
    }
}

#[tokio::test]
async fn mcp_feedback_closes_rejects_and_archives() {
    use memory_core::model::{Fact, Lesson};
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    let fact = |id: &str| -> Fact {
        serde_json::from_value(json!({
            "id": id, "subject": "budi", "entity_id": "ent1", "predicate": "memiliki bug pada", "category": "bug_fix",
            "object_text": "tool recall", "valid_from": "2026-11-01", "observed_at": "2026-11-01", "confidence": 0.7, "status": "active"
        }))
        .unwrap()
    };
    st.rt.store.put_fact(&fact("fa")).await.unwrap();
    st.rt.store.put_fact(&fact("fb")).await.unwrap();
    let l: Lesson = serde_json::from_value(json!({"id": "l1", "subject": "budi", "title": "Jebakan lama", "status": "active"})).unwrap();
    st.rt.store.put_lesson(&l).await.unwrap();
    let call = |id: u32, args: Value| {
        let c = c.clone();
        let url = format!("{base}/mcp");
        async move {
            post(&c, url, json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "feedback", "arguments": args}}))
                .await
        }
    };
    let r = call(1, json!({"id": "f:fa", "verdict": "stale"})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let fa = st.rt.store.get_fact("fa").await.unwrap().unwrap();
    assert!(fa.valid_to.is_some() && !fa.is_current(), "{fa:?}");
    call(2, json!({"id": "f:fb", "verdict": "wrong"})).await;
    assert_eq!(st.rt.store.get_fact("fb").await.unwrap().unwrap().status, memory_core::model::FactStatus::Rejected);
    let r = call(3, json!({"id": "ls:l1", "verdict": "wrong", "note": "kode sudah berubah"})).await;
    assert_eq!(r["result"]["structuredContent"]["kind"], "lesson", "{r}");
    let l = st.rt.store.get_lesson("l1").await.unwrap().unwrap();
    assert_eq!(l.status, "archived");
    assert!(l.archived_reason.as_deref().is_some_and(|r| r.starts_with("salah:")), "{l:?}");
    // ID tak dikenal / verdict salah → galat yang jelas, bukan diam.
    assert_eq!(call(4, json!({"id": "f:nope", "verdict": "stale"})).await["result"]["isError"], true);
    assert_eq!(call(5, json!({"id": "f:fa", "verdict": "maybe"})).await["result"]["isError"], true);
}

#[tokio::test]
async fn mcp_remember_reports_what_was_stored() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    // Tanpa worker latar: langsung kembali dengan state pending (tidak menunggu sia-sia).
    let t0 = std::time::Instant::now();
    let r = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "remember", "arguments": {"subject": "budi", "text": "Keputusan: vault ENGRAM dikompaksi berkala dengan ALTER SYSTEM COMPACT.", "source": "claude-code:ENGRAM"}}})).await;
    assert!(t0.elapsed() < std::time::Duration::from_secs(4), "menunggu tanpa worker");
    assert_eq!(r["result"]["structuredContent"]["state"], "pending", "{r}");
    // Dengan worker (disimulasikan drain paralel): hasil ekstraksi dilaporkan.
    st.rt.workers_active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let rt = st.rt.clone();
    let worker = tokio::spawn(async move {
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            rt.drain().await.unwrap();
        }
    });
    let r = post(&c, format!("{base}/mcp"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "remember", "arguments": {"subject": "budi", "text": "Akar masalah: vlog SurrealKV membengkak karena episode ditulis ulang saat sinkronisasi entitas merged.", "source": "claude-code:ENGRAM", "wait": 10}}})).await;
    worker.abort();
    let sc = &r["result"]["structuredContent"];
    assert!(matches!(sc["state"].as_str(), Some("processed" | "skipped")), "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Tersimpan"), "{text}");
    if sc["state"] == "processed" && !sc["episodes"].as_array().unwrap().is_empty() {
        assert!(text.contains("ep:"), "{text}");
    }
}

#[tokio::test]
async fn mcp_every_tool_structured_content_stays_bounded() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    let long = "Episode panjang tentang build ENGRAM, SurrealKV, dan recall MCP. ".repeat(40);
    for i in 0..60 {
        post(&c, format!("{base}/api/subjects/budi/remember"), json!({"text": format!("{i}: {long}"), "source": "claude-code:ENGRAM"}))
            .await;
    }
    st.rt.drain().await.unwrap();
    let calls = [
        ("timeline", json!({})),
        ("memory_gaps", json!({})),
        ("family_tree", json!({})),
        ("session_activity", json!({"mode": "search"})),
        ("compact", json!({"mode": "candidates"})),
        ("curate", json!({"action": "find_duplicates"})),
    ];
    for (i, (name, args)) in calls.into_iter().enumerate() {
        let r = post(
            &c,
            format!("{base}/mcp"),
            json!({"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": name, "arguments": args.clone()}}),
        )
        .await;
        let size = serde_json::to_string(&r["result"]).unwrap().len();
        // Anggaran bawaan + ruang ID; jauh di bawah batas yang dulu menembus ratusan KB.
        assert!(size < 40_000, "{name} {args} → {size} byte");
    }
}

#[tokio::test]
async fn hook_session_lifecycle_inject_and_file_context() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    let hook = |ev: &str, body: Value| post(&c, format!("{base}/api/hooks/claude-code/{ev}"), body);
    // Giliran basa-basi: LLM melewatkannya, tidak jadi episode.
    hook("session-init", json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x", "prompt": "halo"})).await;
    let r = hook(
        "summarize",
        json!({"session_id": "s1", "project": "LLM-MEMORY", "assistant_text": "Halo juga, ada yang bisa dibantu hari ini di proyek ini?"}),
    )
    .await;
    assert_eq!(r["ingested"], true, "{r}");
    st.rt.drain().await.unwrap();
    assert_eq!(st.rt.store.count_episodes("budi").await.unwrap(), 0);

    // Giliran kerja: prompt, dua tool (satu dilewati karena duplikat id), stop.
    let init = hook("session-init", json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x", "prompt": "perbaiki bug token login <private>password: rahasia123</private>"})).await;
    assert_eq!(init["prompt_number"], 2);
    hook("observation", json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x", "tool_use_id": "t1", "tool_name": "Read", "tool_input": {"file_path": "/tmp/x/src/auth.rs"}, "tool_response": "fn expiry() { ms }"})).await;
    hook("observation", json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x", "tool_use_id": "t1", "tool_name": "Read", "tool_input": {"file_path": "/tmp/x/src/auth.rs"}, "tool_response": "dup"})).await;
    let obs = hook("observation", json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x", "tool_use_id": "t2", "tool_name": "Edit", "tool_input": {"file_path": "/tmp/x/src/auth.rs", "old_string": "ms", "new_string": "s"}, "tool_response": {"stdout": "ok AKIAABCDEFGHIJKLMNOP"}})).await;
    assert_eq!(obs["tool_uses"], 2);
    let sum = hook("summarize", json!({"session_id": "s1", "project": "LLM-MEMORY", "assistant_text": "Selesai. Akar masalah: expiry dihitung dalam detik, bukan milidetik; src/auth.rs diperbaiki."})).await;
    assert_eq!(sum["ingested"], true, "{sum}");
    // Stop kedua pada giliran yang sama tidak menyimpan ulang.
    let again = hook("summarize", json!({"session_id": "s1", "project": "LLM-MEMORY", "assistant_text": "Selesai. Akar masalah: expiry dihitung dalam detik, bukan milidetik; src/auth.rs diperbaiki."})).await;
    assert!(again["ingested"] == false || again["duplicate"] == true, "{again}");
    st.rt.drain().await.unwrap();

    let src: Value =
        c.get(format!("{base}/api/sources/{}", sum["source_id"].as_str().unwrap())).send().await.unwrap().json().await.unwrap();
    let dump = src.to_string();
    assert!(!dump.contains("rahasia123") && !dump.contains("AKIAABCDEFGHIJKLMNOP"), "{dump}");
    assert_eq!(src["source"]["kind"], "agent_session");
    let eps: Value = c.get(format!("{base}/api/subjects/budi/episodes?limit=50")).send().await.unwrap().json().await.unwrap();
    let eps = eps.as_array().unwrap();
    assert_eq!(eps.len(), 2, "{eps:?}");
    let bug = eps.iter().find(|e| e["obs_type"] == "bugfix").expect("observasi bugfix");
    assert_eq!(bug["project"], "LLM-MEMORY");
    assert_eq!(bug["files_modified"][0], "src/auth.rs");
    assert_eq!(bug["session_id"], "s1");
    assert!(eps.iter().any(|e| e["obs_type"] == "session_summary"));
    let lessons: Value = c.get(format!("{base}/api/subjects/budi/lessons?project=LLM-MEMORY")).send().await.unwrap().json().await.unwrap();
    assert_eq!(lessons[0]["title"], "Expiry token harus dalam detik");
    assert_eq!(lessons[0]["kind"], "pitfall");
    let sessions: Value = c.get(format!("{base}/api/subjects/budi/sessions")).send().await.unwrap().json().await.unwrap();
    assert_eq!(sessions[0]["id"], "s1");
    assert_eq!(sessions[0]["episodes"], 2);

    // Injeksi konteks awal sesi: indeks ber-ID, muat anggaran, menyebut pelajaran & sesi terakhir.
    let ctx = hook("context", json!({"session_id": "s2", "project": "LLM-MEMORY", "cwd": "/tmp/x"})).await;
    assert_eq!(ctx["found"], true, "{ctx}");
    let text = ctx["text"].as_str().unwrap();
    assert!(text.contains("## Sesi terakhir") && text.contains("Expiry token harus dalam detik") && text.contains("[bugfix]"), "{text}");
    assert!(text.chars().count() <= 9500);
    let tight = hook("context", json!({"session_id": "s2", "project": "LLM-MEMORY", "max_chars": 600})).await;
    assert!(tight["text"].as_str().unwrap().chars().count() <= 600, "{tight}");
    assert!(tight["reductions"].as_u64().unwrap() > 0);
    let none = hook("context", json!({"session_id": "s3", "project": "PROYEK-ASING"})).await;
    assert_eq!(none["found"], false);
    // Konteks per berkas.
    let fc = hook("file-context", json!({"session_id": "s2", "project": "LLM-MEMORY", "file_path": "/tmp/x/src/auth.rs"})).await;
    assert_eq!(fc["found"], true, "{fc}");
    assert!(fc["text"].as_str().unwrap().contains("[diubah]"));
    let fc2 = hook("file-context", json!({"session_id": "s2", "file_path": "/tmp/x/src/lain.rs"})).await;
    assert_eq!(fc2["found"], false);
    // Regresi: episode lama/non-sesi tanpa files_read/files_modified (NONE) dulu membuat
    // array::any() galat dan seluruh file-context mengembalikan 500.
    st.rt
        .store
        .execute("UPDATE episode SET files_read = NONE, files_modified = NONE WHERE obs_type = 'session_summary';", memory_store::binds! {})
        .await
        .unwrap();
    let fc3 = hook("file-context", json!({"session_id": "s2", "project": "LLM-MEMORY", "file_path": "/tmp/x/src/auth.rs"})).await;
    assert_eq!(fc3["found"], true, "{fc3}");
    // Giliran Gemini/Antigravity tanpa tool.
    let turn = post(&c, format!("{base}/api/hooks/antigravity/turn"), json!({"session_id": "c9", "project": "LLM-MEMORY", "user_text": "catat: kita pakai SurrealDB embedded", "assistant_text": "Baik, dicatat bahwa LLM-MEMORY memakai SurrealDB embedded sebagai penyimpanan utama."})).await;
    assert_eq!(turn["ingested"], true, "{turn}");
    let end = hook("session-end", json!({"session_id": "s1", "project": "LLM-MEMORY"})).await;
    assert_eq!(end["ok"], true);
    let s1 = st.rt.store.get_session("s1").await.unwrap().unwrap();
    assert_eq!(s1.status, "completed");
    let bad = c.post(format!("{base}/api/hooks/claude-code/nope")).json(&json!({"session_id": "x"})).send().await.unwrap();
    assert_eq!(bad.status(), 404);
}

#[tokio::test]
async fn token_is_enforced_for_api_and_mcp_but_not_ui() {
    let (base, _st, _d) = spawn(Some("rahasia")).await;
    let c = reqwest::Client::new();
    assert_eq!(c.get(format!("{base}/")).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base}/api/subjects")).send().await.unwrap().status(), 401);
    assert_eq!(
        c.post(format!("{base}/mcp")).json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})).send().await.unwrap().status(),
        401
    );
    let ok = c.get(format!("{base}/api/subjects")).bearer_auth("rahasia").send().await.unwrap();
    assert_eq!(ok.status(), 200);
}

#[test]
fn subject_tokens_env_is_parsed_leniently() {
    let m = crate::parse_subject_tokens(" tenant_a=tok-a, tenant_b = tok-b ,tanpa-sama-dengan, Subjek Tidak Valid=x, kosong= ");
    assert_eq!(m.len(), 2, "{m:?}");
    assert_eq!(m.get("tok-a").map(String::as_str), Some("tenant_a"));
    assert_eq!(m.get("tok-b").map(String::as_str), Some("tenant_b"));
    assert!(crate::parse_subject_tokens("").is_empty());
}

#[tokio::test]
async fn subject_token_is_scoped_to_its_own_subject() {
    let (base, st, _d) = spawn_tenant(Some("global"), &[("tenant_a", "tok-a"), ("tenant_b", "tok-b")]).await;
    let c = reqwest::Client::new();
    let status_get = |path: &str, tok: &str| {
        let (c, url, tok) = (c.clone(), format!("{base}{path}"), tok.to_string());
        async move { c.get(&url).bearer_auth(tok).send().await.unwrap().status().as_u16() }
    };
    let status_post = |path: &str, tok: &str, body: Value| {
        let (c, url, tok) = (c.clone(), format!("{base}{path}"), tok.to_string());
        async move { c.post(&url).bearer_auth(tok).json(&body).send().await.unwrap().status().as_u16() }
    };

    // Tanpa token / token salah: 401 seperti biasa.
    assert_eq!(c.get(format!("{base}/api/subjects")).send().await.unwrap().status(), 401);
    assert_eq!(status_get("/api/subjects", "tok-salah").await, 401);

    // Token global bisa semua: buat dua tenant.
    for s in ["tenant_a", "tenant_b"] {
        assert_eq!(status_post("/api/subjects", "global", json!({"id": s, "name": s})).await, 200, "{s}");
    }

    // Token A: subjeknya sendiri boleh, subjek B dan endpoint admin ditolak 403.
    assert_eq!(status_get("/api/subjects/tenant_a/stats", "tok-a").await, 200);
    assert_eq!(status_get("/api/subjects/tenant_b/stats", "tok-a").await, 403);
    assert_eq!(status_post("/api/subjects/tenant_b/remember", "tok-a", json!({"text": "x"})).await, 403);
    for p in ["/api/settings", "/api/jobs", "/api/storage", "/api/services", "/api/about", "/api/mcp/clients"] {
        assert_eq!(status_get(p, "tok-a").await, 403, "{p}");
    }
    assert_eq!(status_post("/api/pick-folder", "tok-a", json!({})).await, 403);
    assert_eq!(status_post("/api/update/check", "tok-a", json!({})).await, 403);

    // POST /api/subjects hanya untuk id yang sama; GET hanya memperlihatkan subjeknya.
    assert_eq!(status_post("/api/subjects", "tok-a", json!({"id": "tenant_b", "name": "B"})).await, 403);
    assert_eq!(status_post("/api/subjects", "tok-a", json!({"id": "tenant_a", "name": "Tenant A"})).await, 200);
    let list: Value = c.get(format!("{base}/api/subjects")).bearer_auth("tok-a").send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = list["subjects"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["tenant_a"]);
    assert_eq!(list["default"], "tenant_a");
    let all: Value = c.get(format!("{base}/api/subjects")).bearer_auth("global").send().await.unwrap().json().await.unwrap();
    assert_eq!(all["subjects"].as_array().unwrap().len(), 2);

    // MCP dengan token A: argumen subject=tenant_b dipaksa jadi tenant_a; list_subjects ditolak.
    let mcp = |tok: &str, body: Value| {
        let (c, url, tok) = (c.clone(), format!("{base}/mcp?profile=operon"), tok.to_string());
        async move {
            let r = c.post(&url).bearer_auth(tok).json(&body).send().await.unwrap();
            assert_eq!(r.status(), 200);
            r.json::<Value>().await.unwrap()
        }
    };
    let r = mcp(
        "tok-a",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "remember",
        "arguments": {"subject": "tenant_b", "text": "Pakde Karno membuka toko batik di Solo waktu saya kecil.", "source": "uji"}}}),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let r = mcp("tok-a", json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "list_subjects", "arguments": {}}}))
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    let r = mcp("tok-a", json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"})).await;
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, crate::mcp::OPERON_TOOLS);
    st.rt.drain().await.unwrap();
    let stats = |s: &str| {
        let (c, url) = (c.clone(), format!("{base}/api/subjects/{s}/stats"));
        async move { c.get(&url).bearer_auth("global").send().await.unwrap().json::<Value>().await.unwrap()["stats"]["episodes"].clone() }
    };
    assert_eq!(stats("tenant_a").await, 1);
    assert_eq!(stats("tenant_b").await, 0);
    // recall lewat token A dengan subject=tenant_b tetap membaca tenant_a.
    let r = mcp("tok-a", json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "recall", "arguments": {"subject": "tenant_b", "query": "toko batik"}}})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("batik"), "{r}");
    let r = mcp(
        "tok-b",
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "recall", "arguments": {"query": "toko batik"}}}),
    )
    .await;
    assert!(!r["result"]["content"][0]["text"].as_str().unwrap().contains("batik"), "{r}");

    // Record lintas subjek: sumber milik A tidak bisa dibaca token B, bisa oleh A dan global.
    let sources: Value =
        c.get(format!("{base}/api/subjects/tenant_a/sources")).bearer_auth("global").send().await.unwrap().json().await.unwrap();
    let src_id = sources
        .as_array()
        .and_then(|a| a.first())
        .or_else(|| sources["sources"].as_array().and_then(|a| a.first()))
        .and_then(|s| s["id"].as_str())
        .unwrap()
        .to_string();
    assert_eq!(status_get(&format!("/api/sources/{src_id}"), "tok-b").await, 403);
    assert_eq!(status_get(&format!("/api/sources/{src_id}"), "tok-a").await, 200);
    assert_eq!(status_get(&format!("/api/sources/{src_id}"), "global").await, 200);
    assert_eq!(status_post("/api/reviews/tidak-ada", "tok-a", json!({"decision": "approve"})).await, 404);

    // Token global tetap bisa semua.
    assert_eq!(status_get("/api/subjects/tenant_b/stats", "global").await, 200);
    assert_eq!(status_get("/api/jobs", "global").await, 200);
}

#[tokio::test]
async fn subject_tokens_work_without_global_token() {
    let (base, _st, _d) = spawn_tenant(None, &[("tenant_a", "tok-a")]).await;
    let c = reqwest::Client::new();
    assert_eq!(c.get(format!("{base}/api/subjects")).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/api/subjects")).bearer_auth("tok-a").send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base}/api/subjects/tenant_b/stats")).bearer_auth("tok-a").send().await.unwrap().status(), 403);
    assert_eq!(c.get(format!("{base}/api/health")).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn mcp_install_disabled_without_local_url() {
    let (base, _st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let r: Value = c.get(format!("{base}/api/mcp/clients")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["enabled"], false);
    let res = c.post(format!("{base}/api/mcp/clients/vscode/install")).send().await.unwrap();
    assert_eq!(res.status(), 400);
    let res = c.post(format!("{base}/api/mcp/clients/nope/install")).send().await.unwrap();
    assert_eq!(res.status(), 404);
}

/// Penjaga: UI tidak boleh memakai glyph/emoji sebagai ikon (font sering tidak
/// punya glyph-nya dan tampil sebagai kotak). Hanya tanda baca tipografis yang
/// tersedia di semua font yang diizinkan; ikon wajib SVG inline.
#[test]
fn ui_has_no_icon_glyphs() {
    const ALLOWED: &[char] = &['·', '–', '—', '…'];
    for (name, src) in [
        ("index.html", crate::INDEX_HTML),
        ("app.js", crate::APP_JS),
        ("app.css", crate::APP_CSS),
        ("liquid-glass.js", crate::LIQUID_GLASS_JS),
        ("graph.js", crate::GRAPH_JS),
    ] {
        let bad: Vec<char> = src.chars().filter(|c| !c.is_ascii() && !ALLOWED.contains(c)).collect();
        assert!(bad.is_empty(), "{name} memuat karakter non-ASCII yang dilarang: {bad:?}");
    }
}

/// Penjaga: WebView aplikasi desktop (Tauri) tidak menampilkan dialog browser,
/// jadi `prompt()`/`confirm()`/`alert()` akan diam-diam gagal. Pakai formulir di halaman.
#[test]
fn ui_has_no_browser_dialogs() {
    for (name, src) in [("app.js", crate::APP_JS), ("graph.js", crate::GRAPH_JS)] {
        for call in ["prompt(", "confirm(", "alert("] {
            let used = src.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| l.contains(call));
            assert!(!used, "{name} memakai {call}");
        }
    }
}

/// Smoke test graf proyek (bola 3D & 2D) di Node dengan DOM/kanvas tiruan; dilewati bila `node`
/// tidak terpasang. Lihat `scripts/ui-graph-smoke.mjs`.
#[test]
fn ui_graph_smoke_test_passes() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/ui-graph-smoke.mjs");
    let out = match std::process::Command::new("node").arg(script).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("node tidak tersedia, smoke test graf dilewati: {e}");
            return;
        }
    };
    assert!(
        out.status.success(),
        "smoke test graf gagal:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Pengendali palsu: layanan "workers" berhenti sampai dijalankan.
struct FakeServices(std::sync::Mutex<bool>);

impl ServiceControl for FakeServices {
    fn list(&self) -> Vec<ServiceInfo> {
        let workers = *self.0.lock().unwrap();
        vec![
            ServiceInfo { id: "server".into(), name: "Server".into(), description: String::new(), running: true },
            ServiceInfo { id: "workers".into(), name: "Worker".into(), description: String::new(), running: workers },
        ]
    }

    fn start(&self, id: &str) -> Result<(), String> {
        match id {
            "workers" => {
                *self.0.lock().unwrap() = true;
                Ok(())
            }
            "server" => Ok(()),
            _ => Err(format!("layanan tidak dikenal: {id}")),
        }
    }

    fn update_progress(&self) -> Option<crate::settings::UpdateProgress> {
        Some(crate::settings::UpdateProgress {
            running: true,
            stage: "downloading".into(),
            version: Some("0.0.17".into()),
            downloaded_bytes: 5_242_880,
            total_bytes: Some(10_485_760),
            percent: Some(50),
            message: Some("Mengunduh update v0.0.17 — 5.0 / 10.0 MB (50%)".into()),
            error: None,
        })
    }
}

#[tokio::test]
async fn services_status_and_start() {
    let (base, _st, _d) = spawn_with(None, Some(Arc::new(FakeServices(std::sync::Mutex::new(false))))).await;
    let c = reqwest::Client::new();
    let r: Value = c.get(format!("{base}/api/services")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["enabled"], true);
    assert_eq!(r["services"][1]["running"], false);
    assert_eq!(r["update_progress"]["running"], true);
    assert_eq!(r["update_progress"]["percent"], 50);

    let prog: Value = c.get(format!("{base}/api/update/progress")).send().await.unwrap().json().await.unwrap();
    assert_eq!(prog["running"], true);
    assert_eq!(prog["stage"], "downloading");
    assert_eq!(prog["version"], "0.0.17");
    assert_eq!(prog["percent"], 50);
    // Server embedding (di luar engram) ikut dilaporkan; embedder uji selalu hidup.
    let emb = &r["services"][2];
    assert_eq!((emb["id"].as_str(), emb["external"].as_bool(), emb["running"].as_bool()), (Some("embedding"), Some(true), Some(true)));
    let llm = &r["services"][3];
    assert_eq!((llm["id"].as_str(), llm["external"].as_bool(), llm["running"].as_bool()), (Some("llm"), Some(true), Some(true)));

    let r = post(&c, format!("{base}/api/services/start-all"), json!({})).await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["started"], json!(["workers"]));
    assert_eq!(r["services"][1]["running"], true);
    assert_eq!(r["services"][2]["id"], "embedding");

    // Panggilan kedua ketika semua sudah jalan: started kosong.
    let r2 = post(&c, format!("{base}/api/services/start-all"), json!({})).await;
    assert_eq!(r2["started"], json!([]));

    let r = post(&c, format!("{base}/api/services/workers/start"), json!({})).await;
    assert_eq!(r["services"][1]["running"], true);
    assert_eq!(r["services"][2]["id"], "embedding");

    let bad = c.post(format!("{base}/api/services/nope/start")).send().await.unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn services_disabled_without_controller() {
    let (base, _st, _d) = spawn(None).await;
    let r: Value = reqwest::get(format!("{base}/api/services")).await.unwrap().json().await.unwrap();
    assert_eq!(r["enabled"], false);
    let bad = reqwest::Client::new().post(format!("{base}/api/services/workers/start")).send().await.unwrap();
    assert_eq!(bad.status(), 400);
    // start-all tetap berjalan untuk memproses ulang job gagal & cek server eksternal.
    let c = reqwest::Client::new();
    let ok = post(&c, format!("{base}/api/services/start-all"), json!({})).await;
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["enabled"], false);
}

#[tokio::test]
async fn storage_and_sync_settings_api() {
    let (base, st, _dir) = spawn(None).await;
    let c = reqwest::Client::new();
    let r: Value = c.get(format!("{base}/api/storage")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["vault"], json!(st.rt.vault.root()));
    assert_eq!(r["can_change"], false, "tanpa aplikasi desktop lokasi tidak bisa diubah dari UI");
    let bad = c.post(format!("{base}/api/storage/move")).json(&json!({"path": "/tmp/x"})).send().await.unwrap();
    assert_eq!(bad.status(), 400);

    // Atur folder sync + kata sandi, lalu jalankan.
    let drive = tempfile::tempdir().unwrap();
    let r: Value = c
        .put(format!("{base}/api/sync"))
        .json(&json!({"dir": drive.path(), "interval_minutes": 5, "device_name": "Laptop", "passphrase": "rahasia-keluarga"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["configured"], true);
    assert_eq!(r["encrypted"], true);
    assert_eq!(r["settings"]["interval_minutes"], 5);
    let run = post(&c, format!("{base}/api/sync/run"), json!({})).await;
    assert_eq!(run["pushed"], true, "{run}");
    let r: Value = c.get(format!("{base}/api/sync")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["devices"][0]["name"], "Laptop");
    assert!(r["last_sync_at"].is_string());

    // Kata sandi terlalu pendek ditolak; folder relatif ditolak.
    let bad = c.put(format!("{base}/api/sync")).json(&json!({"dir": drive.path(), "passphrase": "pendek"})).send().await.unwrap();
    assert_eq!(bad.status(), 400);
    let bad = c.put(format!("{base}/api/sync")).json(&json!({"dir": "relatif/folder"})).send().await.unwrap();
    assert_eq!(bad.status(), 400);
    // Mematikan sync.
    let r: Value = c.put(format!("{base}/api/sync")).json(&json!({"dir": null})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["configured"], false);
}

#[tokio::test]
async fn about_and_settings_api() {
    let cfg_dir = tempfile::tempdir().unwrap();
    let path = cfg_dir.path().join("memory.toml");
    std::fs::write(&path, "[llm]\nbase_url = \"http://localhost:5211/v1\"\n\n[index]\nhnsw_m = 24\n").unwrap();
    let (base, _st, _d) = spawn_full(None, None, Some(path.clone()), &[]).await;
    let c = reqwest::Client::new();

    let a: Value = c.get(format!("{base}/api/about")).send().await.unwrap().json().await.unwrap();
    assert_eq!(a["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(a["host"], "server");
    assert_eq!(a["can_restart"], false);

    let s: Value = c.get(format!("{base}/api/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["editable"], true);
    assert_eq!(s["values"]["llm"]["base_url"], "http://localhost:5211/v1");
    assert_eq!(s["values"]["llm"]["api_key_set"], false);

    // Simpan: kunci lain di berkas tetap, API key tidak pernah dikirim balik.
    let r = c
        .put(format!("{base}/api/settings"))
        .json(&json!({"values": {"llm": {"extract_model": "qwen3", "api_key": "sk-rahasia"}, "pipeline": {"workers": 4}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let s: Value = r.json().await.unwrap();
    assert_eq!(s["values"]["llm"]["extract_model"], "qwen3");
    assert_eq!(s["values"]["llm"]["api_key_set"], true);
    assert_eq!(s["values"]["pipeline"]["workers"], 4);
    assert_eq!(s["restart_required"], true);
    assert!(!s.to_string().contains("sk-rahasia"));
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(file.contains("hnsw_m = 24"), "{file}");
    assert!(file.contains("sk-rahasia"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // Kunci di luar daftar dan nilai tidak valid ditolak; berkas tidak berubah.
    for bad in [json!({"index": {"hnsw_m": 8}}), json!({"pipeline": {"workers": 0}}), json!({"embedding": {"provider": "x"}})] {
        let r = c.put(format!("{base}/api/settings")).json(&json!({"values": bad})).send().await.unwrap();
        assert_eq!(r.status(), 400, "{bad}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), file);

    // Tes koneksi memakai nilai yang belum disimpan.
    let t =
        post(&c, format!("{base}/api/settings/test"), json!({"kind": "embedding", "values": {"embedding": {"provider": "hash"}}})).await;
    assert_eq!(t["ok"], true);
    let t = post(&c, format!("{base}/api/settings/test"), json!({"kind": "llm", "values": {"llm": {"base_url": "http://127.0.0.1:9/v1"}}}))
        .await;
    assert_eq!(t["ok"], false);

    // Tanpa aplikasi desktop: buka ulang, pasang update, dan buka folder tidak tersedia.
    for ep in ["restart", "update/install", "open"] {
        let r = c.post(format!("{base}/api/{ep}")).json(&json!({"target": "vault"})).send().await.unwrap();
        assert_eq!(r.status(), 400, "{ep}");
    }
}

#[tokio::test]
async fn settings_read_only_without_config_path() {
    let (base, _st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let s: Value = c.get(format!("{base}/api/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["editable"], false);
    assert_eq!(s["restart_required"], false);
    assert_eq!(s["values"]["embedding"]["provider"], "hash");
    let r = c.put(format!("{base}/api/settings")).json(&json!({"values": {"pipeline": {"workers": 3}}})).send().await.unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn watched_folders_api() {
    let (base, _st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let important = tempfile::tempdir().unwrap();
    std::fs::write(important.path().join("catatan.md"), "Budi mencatat arsitektur sistem memori.").unwrap();

    let added = post(
        &c,
        format!("{base}/api/subjects/budi/watched-folders"),
        json!({"path": important.path(), "label": "Catatan Arsitektur", "scan": false}),
    )
    .await;
    let fid = added["folder"]["id"].as_str().unwrap().to_string();
    assert_eq!(added["folder"]["label"], "Catatan Arsitektur");

    let list: Value = c.get(format!("{base}/api/subjects/budi/watched-folders")).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["folders"].as_array().unwrap().len(), 1);

    let removed = post(&c, format!("{base}/api/watched-folders/{fid}/remove"), json!({})).await;
    assert_eq!(removed["ok"], true);

    let list_after: Value = c.get(format!("{base}/api/subjects/budi/watched-folders")).send().await.unwrap().json().await.unwrap();
    assert!(list_after["folders"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn project_meta_api_links_tags_and_overview() {
    let (base, _st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let put = |body: Value| {
        let c = c.clone();
        let url = format!("{base}/api/subjects/budi/projects/meta");
        async move {
            let r = c.put(&url).json(&body).send().await.unwrap();
            assert!(r.status().is_success(), "{}", r.text().await.unwrap());
            r.json::<Value>().await.unwrap()
        }
    };
    let saved = put(json!({"project": "BACKEND/api-x", "repo": "git@github.com:org/api-x.git", "notes": "Konsumen [[LLM-MEMORY]] dan [[TABULAR|tabel]]", "tags": ["#backend", "OPERON, backend"]})).await;
    assert_eq!(saved["meta"]["tags"], json!(["backend", "OPERON"]));
    assert_eq!(saved["meta"]["links"], json!(["LLM-MEMORY", "TABULAR"]));
    put(json!({"project": "LLM-MEMORY", "notes": "", "tags": ["operon"]})).await;

    let get = |p: &str| {
        let c = c.clone();
        let url = format!("{base}/api/subjects/budi/projects/meta?project={}", p.replace('/', "%2F"));
        async move { c.get(&url).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let m = get("LLM-MEMORY").await;
    assert_eq!(m["backlinks"], json!(["BACKEND/api-x"]));
    assert_eq!(m["all_tags"], json!(["backend", "OPERON"]));
    // Nama pendek menemukan metadata berawalan folder; URL web diturunkan dari remote SSH.
    let m = get("api-x").await;
    assert_eq!(m["meta"]["project"], "BACKEND/api-x");
    assert_eq!(m["repo_name"], "org/api-x");
    assert_eq!(m["repo_url"], "https://github.com/org/api-x");

    // Beranda proyek memuat proyek yang hanya punya metadata, beserta tag dan backlink.
    let ov: Value = c.get(format!("{base}/api/subjects/budi/projects")).send().await.unwrap().json().await.unwrap();
    let find = |n: &str| {
        ov["projects"].as_array().unwrap().iter().find(|p| p["project"] == n).cloned().unwrap_or_else(|| panic!("{n} tidak ada: {ov}"))
    };
    assert_eq!(find("BACKEND/api-x")["tags"], json!(["backend", "OPERON"]));
    assert_eq!(find("LLM-MEMORY")["backlinks"], json!(["BACKEND/api-x"]));

    // Semua kolom kosong menghapus metadata; validasi nama kosong.
    let cleared = put(json!({"project": "LLM-MEMORY", "notes": "  ", "tags": []})).await;
    assert_eq!(cleared["deleted"], true);
    assert!(get("LLM-MEMORY").await["meta"].is_null());
    let bad = c.put(format!("{base}/api/subjects/budi/projects/meta")).json(&json!({"project": " "})).send().await.unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn project_graph_api_and_episode_backlinks() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    // Agent menautkan proyek lain lewat `[[...]]` di teks `remember`.
    let text = "Pakde Karno membuka toko batik di Solo. Skema datanya dipakai ulang oleh [[TABULAR]] dan [[LLM-MEMORY]].";
    post(&c, format!("{base}/api/subjects/budi/remember"), json!({"text": text, "source": "claude-code:LLM-MEMORY"})).await;
    st.rt.drain().await.unwrap();
    let eps: Value = c.get(format!("{base}/api/subjects/budi/episodes?project=LLM-MEMORY")).send().await.unwrap().json().await.unwrap();
    let ep = eps
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["text"].as_str().is_some_and(|t| t.contains("[[TABULAR]]")))
        .cloned()
        .unwrap_or_else(|| panic!("episode bertautan tidak ada: {eps}"));
    // Tautan ke proyek sendiri dibuang.
    assert_eq!(ep["links"], json!(["TABULAR"]));

    for (p, tags) in [("TABULAR", json!(["data"])), ("LLM-MEMORY", json!(["Data"]))] {
        let r = c.put(format!("{base}/api/subjects/budi/projects/meta")).json(&json!({"project": p, "tags": tags})).send().await.unwrap();
        assert!(r.status().is_success());
    }
    // Backlink dari memori agent terpisah dari backlink catatan.
    let m: Value = c.get(format!("{base}/api/subjects/budi/projects/meta?project=TABULAR")).send().await.unwrap().json().await.unwrap();
    assert_eq!(m["episode_backlinks"], json!(["LLM-MEMORY"]), "{m}");
    assert_eq!(m["backlinks"], json!([]));
    let ov: Value = c.get(format!("{base}/api/subjects/budi/projects")).send().await.unwrap().json().await.unwrap();
    let tab = ov["projects"].as_array().unwrap().iter().find(|p| p["project"] == "TABULAR").cloned().unwrap();
    assert_eq!(tab["episode_backlinks"], json!(["LLM-MEMORY"]));

    // Graf global: tautan terarah + tag bersama (tanpa membedakan huruf besar-kecil).
    let g: Value = c.get(format!("{base}/api/subjects/budi/projects/graph")).send().await.unwrap().json().await.unwrap();
    let has_edge = |g: &Value, from: &str, to: &str, kind: &str| {
        g["edges"].as_array().unwrap().iter().any(|e| e["from"] == from && e["to"] == to && e["kind"] == kind)
    };
    assert!(has_edge(&g, "p:llm-memory", "p:tabular", "link"), "{g}");
    assert!(has_edge(&g, "p:tabular", "t:data", "tag") && has_edge(&g, "p:llm-memory", "t:data", "tag"), "{g}");
    let node = |g: &Value, id: &str| g["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).cloned();
    assert_eq!(node(&g, "p:llm-memory").unwrap()["kind"], "project");
    assert_eq!(g["truncated"], false);
    // Waktu memori terakhir untuk filter aktivitas: ada pada proyek bermemori dan diwarisi tag.
    let last = node(&g, "p:llm-memory").unwrap()["last_at"].as_str().unwrap_or("").to_string();
    assert!(last.starts_with("20"), "{g}");
    assert_eq!(node(&g, "t:data").unwrap()["last_at"], json!(last));

    // Graf lokal dari sisi proyek yang ditautkan.
    let l: Value = c
        .get(format!("{base}/api/subjects/budi/projects/graph?project=TABULAR&depth=1&tags=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(l["focus"], "p:tabular");
    assert!(node(&l, "p:llm-memory").is_some() && node(&l, "t:data").is_none(), "{l}");

    // project_context TABULAR menyebut LLM-MEMORY sebagai proyek terkait.
    let pc: Value = c.get(format!("{base}/api/subjects/budi/project-context?project=TABULAR")).send().await.unwrap().json().await.unwrap();
    assert_eq!(pc["related"], json!(["LLM-MEMORY"]), "{}", pc["related"]);

    let bad = c.get(format!("{base}/api/subjects/budi/projects/graph?project={}", "x".repeat(201))).send().await.unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn hub_routes_mount_only_when_enabled_and_bypass_memory_token() {
    // Tanpa hub: /hub tidak ada.
    let (base, _st, _d) = spawn(Some("rahasia-lokal")).await;
    let c = reqwest::Client::new();
    // Tanpa hub: path tak dikenal ditolak middleware token lokal (401) atau tidak ditemukan (404).
    let none = c.get(format!("{base}/hub")).send().await.unwrap().status().as_u16();
    assert!(none == 401 || none == 404, "{none}");
    assert_eq!(c.get(format!("{base}/hub/api/info")).bearer_auth("rahasia-lokal").send().await.unwrap().status(), 404);
    // Rute akun hub lokal tetap di balik MEMORY_TOKEN.
    assert_eq!(c.get(format!("{base}/api/hub/account")).send().await.unwrap().status(), 401);
    let acc: Value = c.get(format!("{base}/api/hub/account")).bearer_auth("rahasia-lokal").send().await.unwrap().json().await.unwrap();
    assert_eq!(acc["serving_hub"], false);

    // Dengan hub: halaman & API hub terbuka tanpa MEMORY_TOKEN, API terautentikasi menolak tanpa JWT.
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = dir.path().to_path_buf();
    cfg.server.token_env = None;
    let rt = Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await.unwrap();
    let hub_cfg = memory_core::config::HubConfig {
        enabled: true,
        base_url: "http://127.0.0.1:1".into(),
        github_client_id: "gh".into(),
        ..Default::default()
    };
    let http = reqwest::Client::new();
    let hub = memory_hub::HubState::with_parts(
        rt.store.clone(),
        hub_cfg,
        memory_hub::HubSecrets::for_tests(),
        http.clone(),
        Arc::new(memory_hub::server::ReqwestProviderClient::new(http.clone())),
        Arc::new(memory_hub::server::ReqwestGithub::new(http)),
    )
    .await
    .unwrap();
    let importer = Importer::new(rt.pipeline.clone(), None);
    let mut st = AppState::new(rt, importer);
    st.token = Some(Arc::new("rahasia-lokal".into()));
    st.hub = Some(hub);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(st);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://{addr}");
    let page = c.get(format!("{base}/hub")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("/hub.js"), "{page}");
    assert!(c.get(format!("{base}/hub.js")).send().await.unwrap().text().await.unwrap().contains("hubApi"));
    let info: Value = c.get(format!("{base}/hub/api/info")).send().await.unwrap().json().await.unwrap();
    assert_eq!(info["providers"], json!(["github"]));
    assert_eq!(c.get(format!("{base}/hub/api/repos")).send().await.unwrap().status(), 401);
    assert_eq!(
        c.get(format!("{base}/hub/api/repos")).bearer_auth("rahasia-lokal").send().await.unwrap().status(),
        401,
        "token lokal bukan kredensial hub"
    );
    // Login GitHub mengalihkan ke github.com dengan callback ke hub ini.
    let nr = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let r = nr.get(format!("{base}/hub/auth/login/github")).send().await.unwrap();
    assert_eq!(r.status(), 307);
    let loc = r.headers()["location"].to_str().unwrap();
    assert!(loc.starts_with("https://github.com/login/oauth/authorize") && loc.contains("hub%2Fauth%2Fcallback%2Fgithub"), "{loc}");
    // Google tidak dikonfigurasi: pesan jelas.
    assert_eq!(nr.get(format!("{base}/hub/auth/login/google")).send().await.unwrap().status(), 400);
}

#[tokio::test]
async fn vault_sync_through_server_with_hub_login() {
    use memory_core::model::SourceKind;
    use memory_extract::ingest::IngestDoc;
    use memory_hub::client::HubCreds;
    use memory_hub::server::auth::users;
    use memory_hub::server::{Provider, ProviderIdentity};
    use memory_jobs::sync::{self, SyncSettings};
    use memory_jobs::sync_server as ss;

    // Server pusat: hub (login GitHub) + vault sendiri; hanya budi@example.com pemilik sync.
    let sdir = tempfile::tempdir().unwrap();
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = sdir.path().to_path_buf();
    cfg.server.token_env = None;
    cfg.server.sync_owners = vec!["Budi@Example.com".into()];
    let srt = Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await.unwrap();
    let http = reqwest::Client::new();
    let hub_cfg = memory_core::config::HubConfig {
        enabled: true,
        base_url: "http://127.0.0.1:1".into(),
        github_client_id: "gh".into(),
        ..Default::default()
    };
    let hub = memory_hub::HubState::with_parts(
        srt.store.clone(),
        hub_cfg,
        memory_hub::HubSecrets::for_tests(),
        http.clone(),
        Arc::new(memory_hub::server::ReqwestProviderClient::new(http.clone())),
        Arc::new(memory_hub::server::ReqwestGithub::new(http)),
    )
    .await
    .unwrap();
    let importer = Importer::new(srt.pipeline.clone(), None);
    let mut st = AppState::new(srt.clone(), importer);
    st.token = Some(Arc::new("rahasia-lokal".into()));
    st.hub = Some(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(st);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    let base = format!("http://{addr}");
    let host = base.trim_start_matches("http://").to_string();

    let token_for = |name: &'static str| {
        let hub = hub.clone();
        async move {
            let ident = ProviderIdentity {
                provider_id: format!("gh-{name}"),
                email: format!("{name}@example.com"),
                email_verified: true,
                name: Some(name.into()),
                avatar_url: None,
            };
            let u = users::login_identity(&hub, Provider::GitHub, &ident).await.unwrap();
            users::issue_tokens(&hub, &u, "uji").await.unwrap()
        }
    };
    let laptop = |dir: std::path::PathBuf, name: &'static str| {
        let base = base.clone();
        async move {
            let mut cfg = MemoryConfig::for_tests(DIM);
            cfg.vault.path = dir;
            let r = Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await.unwrap();
            // Pengguna hanya mengisi URL (tanpa skema pun boleh untuk https; di sini loopback http).
            let s = sync::save_settings(
                &r.vault,
                SyncSettings {
                    server: Some(format!("{base}/")),
                    interval_minutes: 0,
                    device_name: Some(name.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(s.server.as_deref(), Some(base.as_str()));
            r
        }
    };
    let ingest = |r: Runtime, text: &'static str| async move {
        r.pipeline
            .ingest(IngestDoc { subject: "budi".into(), kind: SourceKind::Memoir, text: text.into(), ..Default::default() })
            .await
            .unwrap();
        r.drain().await.unwrap();
    };
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = laptop(da.path().to_path_buf(), "Laptop").await;
    let b = laptop(db.path().to_path_buf(), "PC kantor").await;

    // Belum login: pesan "perlu login" agar UI memulai login GitHub.
    let err = sync::sync_now(&a).await.unwrap_err().to_string();
    assert!(err.contains(ss::NEED_LOGIN), "{err}");
    assert_eq!(sync::status(&a).server_account, None);

    // Login (di aplikasi: browser GitHub; di sini token langsung).
    let budi = token_for("budi").await;
    for r in [&a, &b] {
        HubCreds::from_token(&base, &budi).save_to(&ss::creds_path(&r.vault)).unwrap();
    }
    assert_eq!(sync::status(&a).server_account.as_deref(), Some("budi@example.com"));

    // A mengunggah ceritanya; server menggabungkan ke vault-nya sendiri.
    ingest(a.clone(), "Waktu kecil saya tinggal di rumah kayu dekat sungai bersama simbah di desa.").await;
    let ra = sync::sync_now(&a).await.unwrap();
    assert!(ra.pushed && ra.source_files_out >= 1, "{ra:?}");
    assert_eq!(srt.store.count_episodes("budi").await.unwrap(), 1);
    assert!(!ss::list_sources(&srt.vault.sources_dir()).is_empty());

    // B menarik dari server dan bisa langsung mencari (embedding dihitung di B).
    let rb = sync::sync_now(&b).await.unwrap();
    assert_eq!(rb.pulled_from, vec![host.clone()], "{rb:?}");
    assert!(rb.added > 0 && rb.embedded > 0 && rb.source_files_in >= 1, "{rb:?}");
    assert_eq!(b.store.count_episodes("budi").await.unwrap(), 1);
    assert!(b.retriever.recall(&memory_retrieve::RecallQuery::new("budi", "rumah kayu dekat sungai")).await.unwrap().found);

    // B menambah cerita; A menerimanya lewat server. Tidak ada yang hilang.
    ingest(b.clone(), "Tahun 1998 saya merantau ke Jakarta dan bekerja di pabrik tekstil di Tangerang.").await;
    sync::sync_now(&b).await.unwrap();
    sync::sync_now(&a).await.unwrap();
    for r in [&a, &b, &srt] {
        assert_eq!(r.store.count_episodes("budi").await.unwrap(), 2);
    }

    // Setelah stabil: sync tanpa perubahan tidak mengunggah maupun menarik ulang (304).
    sync::sync_now(&a).await.unwrap();
    sync::sync_now(&b).await.unwrap();
    let quiet = sync::sync_now(&a).await.unwrap();
    assert!(!quiet.pushed && quiet.pulled_from.is_empty() && quiet.added + quiet.updated == 0, "{quiet:?}");

    // Akun lain yang login lewat hub yang sama ditolak (bukan pemilik).
    let dc = tempfile::tempdir().unwrap();
    let c = laptop(dc.path().to_path_buf(), "Orang lain").await;
    HubCreds::from_token(&base, &token_for("sari").await).save_to(&ss::creds_path(&c.vault)).unwrap();
    let err = sync::sync_now(&c).await.unwrap_err().to_string();
    assert!(err.contains("tidak diizinkan"), "{err}");
    assert_eq!(c.store.count_episodes("budi").await.unwrap(), 0);

    // Langsung lewat HTTP: tanpa token 401, token global boleh, path sumber jahat ditolak.
    let hc = reqwest::Client::new();
    assert_eq!(hc.get(format!("{base}/api/vault-sync/info")).send().await.unwrap().status(), 401);
    let info: Value =
        hc.get(format!("{base}/api/vault-sync/info")).bearer_auth("rahasia-lokal").send().await.unwrap().json().await.unwrap();
    assert_eq!(info["account"], "token");
    let bad = hc.put(format!("{base}/api/vault-sync/sources/.ssh%2Fid_rsa")).bearer_auth("rahasia-lokal").body("x").send().await.unwrap();
    assert_eq!(bad.status(), 400);
    let bad =
        hc.put(format!("{base}/api/vault-sync/sources/a/%2E%2E/%2E%2E/x")).bearer_auth("rahasia-lokal").body("x").send().await.unwrap();
    assert!(bad.status().is_client_error(), "{}", bad.status());
    assert!(!sdir.path().join("x").exists());

    // Sync Google Drive tetap jalan berdampingan dengan server.
    let drive = tempfile::tempdir().unwrap();
    let mut s = sync::load_settings(&a.vault);
    s.dir = Some(drive.path().to_path_buf());
    sync::save_settings(&a.vault, s).unwrap();
    let both = sync::sync_now(&a).await.unwrap();
    assert!(both.pushed, "snapshot pertama ke folder Drive: {both:?}");
    assert_eq!(sync::status(&a).devices.len(), 1);
    assert!(sync::load_settings(&a.vault).server.is_some());
}

#[tokio::test]
async fn entity_crud_api_name_is_identity() {
    let (base, _st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    let ents = format!("{base}/api/subjects/budi/entities");
    let a = post(&c, ents.clone(), json!({"name": "Pak Karno", "kind": "person"})).await;
    assert_eq!(a["status"], "created");
    let b = post(&c, ents.clone(), json!({"name": "Sukarno", "kind": "person"})).await;
    let (a_id, b_id) = (a["entity"]["id"].as_str().unwrap().to_string(), b["entity"]["id"].as_str().unwrap().to_string());
    // Nama yang sudah ada -> pemiliknya, bukan entitas baru.
    assert_eq!(post(&c, ents.clone(), json!({"name": "SUKARNO"})).await["status"], "exists");

    // Rute statis /duplicates tidak tertangkap sebagai /{id}.
    let dups: Value = c.get(format!("{ents}/duplicates")).send().await.unwrap().json().await.unwrap();
    assert_eq!(dups, json!([]));

    // Rename ke nama bebas: ID tetap.
    let patch = |id: &str, body: Value| {
        let (c, url) = (c.clone(), format!("{ents}/{id}"));
        async move {
            let r = c.patch(&url).json(&body).send().await.unwrap();
            assert!(r.status().is_success(), "{url}: {}", r.status());
            r.json::<Value>().await.unwrap()
        }
    };
    let r = patch(&a_id, json!({"name": "Karno"})).await;
    assert_eq!((r["status"].as_str(), r["entity"]["id"].as_str()), (Some("updated"), Some(a_id.as_str())));
    assert_eq!(r["entity"]["aliases"], json!(["Pak Karno"]));

    // Rename ke nama milik entitas lain: pratinjau dulu, lalu digabung jadi satu ID.
    let r = patch(&a_id, json!({"name": "Sukarno"})).await;
    assert_eq!(r["status"], "merge_required");
    assert_eq!(r["conflicts"][0]["id"], b_id.as_str());
    let r = patch(&a_id, json!({"name": "Sukarno", "merge": true})).await;
    assert_eq!(r["status"], "merged");
    assert_eq!(r["entity"]["id"], b_id.as_str());
    let list: Value = c.get(ents.clone()).send().await.unwrap().json().await.unwrap();
    let names: Vec<&str> = list.as_array().unwrap().iter().filter_map(|e| e["name"].as_str()).collect();
    assert!(names.contains(&"Sukarno") && !names.contains(&"Karno"), "{names:?}");

    // Mengedit entitas yang sudah digabung ditolak dengan 400, bukan 500.
    let r = c.patch(format!("{ents}/{a_id}")).json(&json!({"name": "X"})).send().await.unwrap();
    assert_eq!(r.status(), reqwest::StatusCode::BAD_REQUEST);
}

/// Alur sesi agent lewat API dan MCP: aktivitas sesi, kandidat pelajaran yang tidak
/// terlihat agent sampai disetujui, promosi skill, dan brief handoff.
#[tokio::test]
async fn agent_loop_activity_lessons_and_handoff() {
    let (base, st, _d) = spawn(None).await;
    let c = reqwest::Client::new();
    let get = |path: String| {
        let (c, base) = (c.clone(), base.clone());
        async move { c.get(format!("{base}{path}")).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let mcp = |name: &str, args: Value| {
        post(
            &c,
            format!("{base}/mcp"),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
        )
    };
    post(&c, format!("{base}/api/subjects"), json!({"id": "budi", "name": "Budi"})).await;
    let hook = |ev: &str, body: Value| post(&c, format!("{base}/api/hooks/claude-code/{ev}"), body);
    let sess = json!({"session_id": "s1", "project": "LLM-MEMORY", "cwd": "/tmp/x"});
    let with = |extra: Value| {
        let mut b = sess.clone();
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    hook("session-init", with(json!({"prompt": "perbaiki bug token login"}))).await;
    hook("observation", with(json!({"tool_use_id": "t1", "tool_name": "Bash", "tool_input": {"command": "cargo test auth"}, "tool_response": {"exit_code": 101, "stdout": "test expiry ... FAILED"}, "failed": true}))).await;
    hook("observation", with(json!({"tool_use_id": "t2", "tool_name": "Edit", "tool_input": {"file_path": "/tmp/x/src/auth.rs", "old_string": "ms", "new_string": "s"}, "tool_response": "ok"}))).await;
    hook("observation", with(json!({"tool_use_id": "t3", "tool_name": "Bash", "tool_input": {"command": "cargo test auth"}, "tool_response": {"stdout": "test result: ok"}}))).await;
    hook("summarize", with(json!({"assistant_text": "Selesai. Akar masalah: expiry dihitung dalam detik, bukan milidetik; src/auth.rs diperbaiki.", "usage": {"model": "m", "input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 100, "cache_write_tokens": 0}}))).await;
    st.rt.drain().await.unwrap();

    // Event ternormalisasi dan ringkasan sesi.
    let ev = get("/api/sessions/s1/events".into()).await;
    assert_eq!(ev["schema"], "engram.session_event.v1");
    let kinds: Vec<&str> = ev["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["prompt", "command", "file_edit", "command", "assistant", "usage"]);
    let only_failed = get("/api/sessions/s1/events?failed=true".into()).await;
    assert_eq!(only_failed["events"].as_array().unwrap().len(), 1);
    assert_eq!(only_failed["events"][0]["exit_code"], 101);
    let sum = get("/api/sessions/s1/summary".into()).await;
    assert_eq!(sum["failures"][0]["outcome"], "succeeded");
    // `/tmp/x` bukan repo git, jadi path tidak direlatifkan terhadap akar proyek.
    assert!(sum["files_modified"][0]["path"].as_str().unwrap().ends_with("src/auth.rs"));
    assert_eq!(sum["usage"]["cache_read_tokens"], 100);
    assert_eq!(sum["session"]["failures"], 1);

    // Pencarian lintas sesi, ekspor JSONL, dan tool MCP.
    let found = get("/api/subjects/budi/activity?q=cargo%20test&kinds=command".into()).await;
    assert_eq!(found["events"].as_array().unwrap().len(), 2);
    let bad = c.get(format!("{base}/api/subjects/budi/activity?kinds=ngawur")).send().await.unwrap();
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);
    let export = c.get(format!("{base}/api/subjects/budi/activity/export?session=s1")).send().await.unwrap();
    assert!(export.headers()["content-type"].to_str().unwrap().contains("ndjson"));
    let body = export.text().await.unwrap();
    assert_eq!(body.lines().count(), 6);
    assert!(body.lines().all(|l| serde_json::from_str::<Value>(l).unwrap()["schema"] == "engram.session_event.v1"));
    let act = mcp("session_activity", json!({"mode": "summary", "session_id": "s1"})).await;
    assert_eq!(act["result"]["structuredContent"]["mode"], "summary");
    assert!(act["result"]["content"][0]["text"].as_str().unwrap().contains("percobaan ulang: succeeded"), "{act}");
    let failed = mcp("session_activity", json!({"failed_only": true})).await;
    let event_id = failed["result"]["structuredContent"]["events"][0]["id"].as_str().unwrap().to_string();
    let full = mcp("session_activity", json!({"mode": "event", "ids": [event_id.clone()]})).await;
    assert!(full["result"]["content"][0]["text"].as_str().unwrap().contains("FAILED"));

    // Kandidat tulisan agent: tidak terlihat di konteks sesi sampai disetujui.
    let created = mcp("curate_lesson", json!({"action": "create", "kind": "debugging_pattern", "title": "Cek satuan waktu saat token cepat kedaluwarsa", "detail": "Bandingkan satuan expiry dengan epoch server.", "applicability": "saat tes auth gagal karena expiry", "session_id": "s1", "evidence_events": [event_id], "tags": ["Auth"]})).await;
    let lesson = &created["result"]["structuredContent"];
    assert_eq!(
        (lesson["status"].as_str(), lesson["origin"].as_str(), lesson["tags"][0].as_str()),
        (Some("candidate"), Some("authored"), Some("auth")),
        "{created}"
    );
    let id = lesson["id"].as_str().unwrap().to_string();
    let cands = get("/api/subjects/budi/lessons?status=candidate".into()).await;
    assert_eq!(cands.as_array().unwrap().len(), 1);
    assert_eq!(get("/api/subjects/budi/lessons?kind=debugging_pattern&q=satuan".into()).await.as_array().unwrap().len(), 1);
    assert!(get("/api/subjects/budi/lessons?q=tidakada".into()).await.as_array().unwrap().is_empty());
    let ctx = hook("context", json!({"session_id": "s2", "project": "LLM-MEMORY", "cwd": "/tmp/x"})).await;
    assert!(!ctx["text"].as_str().unwrap().contains("Cek satuan waktu"), "kandidat bocor ke konteks sesi");
    // Kandidat belum bisa dijadikan skill.
    let early = c.get(format!("{base}/api/subjects/budi/lessons/{id}/skill")).send().await.unwrap();
    assert_eq!(early.status(), reqwest::StatusCode::BAD_REQUEST);

    let approved = post(&c, format!("{base}/api/subjects/budi/lessons/{id}/approve"), json!({})).await;
    assert_eq!(approved["lesson"]["status"], "active");
    let ctx = hook("context", json!({"session_id": "s3", "project": "LLM-MEMORY", "cwd": "/tmp/x"})).await;
    assert!(ctx["text"].as_str().unwrap().contains("Cek satuan waktu"), "{ctx}");

    // Promosi ke skill proyek.
    let repo = tempfile::tempdir().unwrap();
    let draft = get(format!("/api/subjects/budi/lessons/{id}/skill")).await;
    assert!(draft["content"].as_str().unwrap().contains("Gunakan saat: saat tes auth gagal karena expiry"));
    let promoted = post(&c, format!("{base}/api/subjects/budi/lessons/{id}/promote"), json!({"root": repo.path()})).await;
    let written = promoted["skill"]["written"][0].as_str().unwrap();
    assert!(std::path::Path::new(written).is_file());
    let twice = c.post(format!("{base}/api/subjects/budi/lessons/{id}/promote")).json(&json!({"root": repo.path()})).send().await.unwrap();
    assert_eq!(twice.status(), reqwest::StatusCode::BAD_REQUEST, "tidak menimpa tanpa force");
    let unknown = c.post(format!("{base}/api/subjects/budi/lessons/{id}/ngawur")).json(&json!({})).send().await.unwrap();
    assert_eq!(unknown.status(), reqwest::StatusCode::BAD_REQUEST);

    // Handoff: brief memuat permintaan dan perintah; sesi lanjutan tertaut lewat penanda.
    let h = get("/api/sessions/s1/handoff".into()).await;
    let brief = h["brief"].as_str().unwrap();
    assert!(brief.contains("perbaiki bug token login") && brief.contains("cargo test auth"), "{brief}");
    assert!(h["runtimes"].as_array().unwrap().iter().any(|r| r["client"] == "claude-code" && r["native_resume"] == true));
    hook("session-init", json!({"session_id": "s9", "project": "LLM-MEMORY", "cwd": "/tmp/x", "prompt": "Lanjutkan pekerjaan.\n\n[engram-handoff from=claude-code session=s1]"})).await;
    let s9 = get("/api/sessions/s9".into()).await;
    assert_eq!(s9["session"]["handoff_from"]["session_id"], "s1");
    let missing = c.get(format!("{base}/api/sessions/tidak-ada/summary")).send().await.unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
}
