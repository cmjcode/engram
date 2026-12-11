//! Uji ujung-ke-ujung pipeline dengan LLM tiruan yang deterministik.

use chrono::NaiveDate;
use memory_core::model::*;
use memory_llm::ChatRequest;
use memory_llm::mock::last_user;
use serde_json::{Value, json};

use crate::Pipeline;
use crate::ingest::IngestDoc;
use crate::testkit::pipeline_with;

fn units(user: &str) -> Vec<(usize, String)> {
    user.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix('[')?;
            let (n, t) = rest.split_once("] ")?;
            Some((n.parse().ok()?, t.to_string()))
        })
        .collect()
}

fn fact(subject: &str, pred: &str, obj: &str, cat: &str, kind: &str, time: Value, quote: &str) -> Value {
    json!({"subject": subject, "predicate": pred, "object": obj, "object_is_entity": true, "category": cat,
           "kind": kind, "exclusive": true, "time": time, "quote": quote, "confidence": 0.9})
}

/// LLM tiruan: segment = satu unit per segmen; extract = pola kata kunci.
fn llm(req: &ChatRequest) -> memory_llm::Result<String> {
    let user = last_user(req);
    match req.task.as_str() {
        "segment" => {
            let segs: Vec<Value> = units(user)
                .into_iter()
                .map(|(i, t)| {
                    let noise = t.contains("wkwk") || t.contains("oke");
                    json!({"start": i, "end": i, "topic": "t", "about_subject": !t.contains("IKLAN"),
                           "significance": if noise { 0.0 } else { 0.9 }})
                })
                .collect();
            Ok(json!({"segments": segs}).to_string())
        }
        "extract" => {
            let text = user.split("TEKS:\n").nth(1).unwrap_or("");
            let mut out = json!({"title": "cerita", "summary": text, "time": {"kind": "unknown"},
                                  "entities": [{"name": "Budi", "kind": "person", "is_self": true}],
                                  "facts": [], "kin": [], "decisions": [], "quotes": [], "trait_signals": [], "emotions": []});
            let facts = out["facts"].as_array_mut().unwrap();
            if text.contains("Partai A") {
                facts.push(fact(
                    "Budi",
                    "mendukung",
                    "Partai A",
                    "afiliasi_politik",
                    "preference",
                    json!({"kind": "age", "age": 20}),
                    "saya pendukung Partai A",
                ));
            }
            if text.contains("Partai B") {
                facts.push(fact(
                    "Budi",
                    "mendukung",
                    "Partai B",
                    "afiliasi_politik",
                    "preference",
                    json!({"kind": "age", "age": 40}),
                    "saya pindah mendukung Partai B",
                ));
            }
            if text.contains("karangan") {
                facts.push(fact(
                    "Budi",
                    "tinggal di",
                    "Paris",
                    "tempat_tinggal",
                    "fact",
                    json!({"kind": "unknown"}),
                    "saya tinggal di Paris sejak lahir",
                ));
            }
            if text.contains("ambang kemiripan") {
                out["entities"].as_array_mut().unwrap().push(json!({"name": "Engram", "kind": "project"}));
                let facts = out["facts"].as_array_mut().unwrap();
                facts.push(json!({"subject": "Budi", "predicate": "menambahkan", "object": "tombol ekspor",
                                  "object_is_entity": false, "category": "lainnya", "kind": "fact", "exclusive": false,
                                  "time": {"kind": "unknown"}, "quote": "menambahkan tombol ekspor", "confidence": 0.9}));
                facts.push(json!({"subject": "Engram", "predicate": "konfigurasi retrieval", "object": "ambang kemiripan bawaan 0,45",
                                  "object_is_entity": false, "category": "lainnya", "kind": "fact", "exclusive": false,
                                  "time": {"kind": "unknown"}, "quote": "ambang kemiripan bawaan 0,45", "confidence": 0.9}));
                facts.push(json!({"subject": "Budi", "predicate": "merilis", "object": "versi uji ke tim",
                                  "object_is_entity": false, "category": "peristiwa", "kind": "fact", "exclusive": false,
                                  "time": {"kind": "unknown"}, "quote": "merilis versi uji ke tim", "confidence": 0.9}));
            }
            if text.contains("Pakde Karno") {
                out["entities"].as_array_mut().unwrap().push(json!({"name": "Pakde Karno", "kind": "person", "aliases": ["Karno"]}));
                out["kin"] = json!([{"person": "Pakde Karno", "term": "pakde", "quote": "Pakde Karno"}]);
            } else if text.contains("Pakde") {
                out["entities"].as_array_mut().unwrap().push(json!({"name": "Pakde", "kind": "person"}));
            }
            if text.contains("karyawan") {
                out["decisions"] =
                    json!([{"situation": "usaha rugi", "action": "gaji karyawan dulu", "quote": "karyawan tetap digaji dulu"}]);
                out["trait_signals"] =
                    json!([{"label": "peduli tim", "kind": "value", "polarity": 1, "quote": "karyawan tetap digaji dulu"}]);
            }
            Ok(out.to_string())
        }
        "same_entity" => Ok(json!({"same": false, "confidence": 0.2}).to_string()),
        "compact_episodes" => {
            let ids: Vec<String> =
                user.lines().filter_map(|l| l.strip_prefix('[')?.split_once(']').map(|(id, _)| id.to_string())).collect();
            Ok(json!({
                "rollups": [{
                    "episode_ids": ids,
                    "title": "Rangkuman Kerja Proyek",
                    "summary": "Ringkasan keputusan teknis proyek.",
                    "text": "Dalam proyek ini diputuskan pemakaian RocksDB dan perbaikan validasi tanggal."
                }]
            })
            .to_string())
        }
        "compact_facts" => Ok(json!({"merges": [], "closures": [], "rejections": []}).to_string()),
        other => Ok(json!({"text": format!("tiruan {other}")}).to_string()),
    }
}

async fn setup() -> (Pipeline, tempfile::TempDir) {
    let (p, dir) = pipeline_with(llm).await;
    let mut s = p.ensure_subject("budi", Some("Budi")).await.unwrap();
    s.anchors.birth = NaiveDate::from_ymd_opt(1979, 3, 10);
    p.store.put_subject(&s).await.unwrap();
    (p, dir)
}

async fn ingest(p: &Pipeline, kind: SourceKind, text: &str) -> Source {
    let out =
        p.ingest(IngestDoc { subject: "budi".into(), kind, title: "t".into(), text: text.into(), ..Default::default() }).await.unwrap();
    p.process_source(&out.source.id, out.job_id.as_deref()).await.unwrap();
    p.store.get_source(&out.source.id).await.unwrap().unwrap()
}

async fn self_id(p: &Pipeline) -> String {
    p.store.get_subject("budi").await.unwrap().unwrap().self_entity.unwrap()
}

#[tokio::test]
async fn party_change_is_stored_bitemporally_end_to_end() {
    let (p, _d) = setup().await;
    let src = ingest(
        &p,
        SourceKind::Interview,
        "Waktu umur 20 saya pendukung Partai A, ikut kampanye keliling kampung.\nSetelah umur 40 saya pindah mendukung Partai B karena kecewa dengan pimpinannya.",
    )
    .await;
    assert_eq!(src.status, SourceStatus::Done);
    assert_eq!(src.stats.episodes, 2, "{:?}", src.stats);
    let facts = p.store.facts_in_category(&self_id(&p).await, "afiliasi_politik").await.unwrap();
    let a = facts.iter().find(|f| f.object_text == "Partai A").unwrap();
    let b = facts.iter().find(|f| f.object_text == "Partai B").unwrap();
    assert_eq!(a.valid_from.as_deref(), Some("1999-03-10"));
    assert_eq!(a.valid_to.as_deref(), Some("2019-03-09"));
    assert_eq!(a.superseded_by.as_deref(), Some(b.id.as_str()));
    assert!(b.is_current());
    assert!(a.valid_at("2005-01-01") && !b.valid_at("2005-01-01"));
    // Partai menjadi entitas organisasi.
    let obj = p.store.get_entity(b.object_entity.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!(obj.kind, EntityKind::Org);
}

#[tokio::test]
async fn rerun_is_idempotent() {
    let (p, _d) = setup().await;
    let src = ingest(&p, SourceKind::Interview, "Waktu umur 20 saya pendukung Partai A dan aktif di organisasi pemuda kampung.").await;
    let before = p.store.stats("budi").await.unwrap();
    // Paksa jalankan ulang seolah job diulang.
    p.store.set_source_status(&src.id, SourceStatus::Pending, None).await.unwrap();
    p.process_source(&src.id, None).await.unwrap();
    let after = p.store.stats("budi").await.unwrap();
    assert_eq!(before.episodes, after.episodes);
    assert_eq!(before.facts, after.facts);
    // Ingest teks yang sama = duplikat, tidak ada job baru.
    let dup = p
        .ingest(IngestDoc {
            subject: "budi".into(),
            kind: SourceKind::Interview,
            text: "Waktu umur 20 saya pendukung Partai A dan aktif di organisasi pemuda kampung.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(dup.duplicate && dup.job_id.is_none());
}

#[tokio::test]
async fn retold_story_links_to_canonical_and_strengthens_fact() {
    let (p, _d) = setup().await;
    let story = "Waktu umur 20 saya pendukung Partai A, ikut kampanye keliling kampung naik sepeda.";
    ingest(&p, SourceKind::Interview, story).await;
    let src2 = ingest(&p, SourceKind::Interview, &format!("{story} ")).await; // hash sama -> duplikat
    assert_eq!(src2.stats.episodes, 1, "teks identik adalah duplikat sumber yang sama");
    let src3 = ingest(&p, SourceKind::Memoir, "Waktu umur 20 saya pendukung Partai A, ikut kampanye keliling kampung naik sepeda!").await;
    assert_eq!(src3.stats.retellings, 1, "{:?}", src3.stats);
    let eps = p.store.list_episodes("budi", &Default::default()).await.unwrap();
    let canonical = eps.iter().find(|e| e.status == EpisodeStatus::Active).unwrap();
    let retelling = eps.iter().find(|e| e.status == EpisodeStatus::Retelling).unwrap();
    assert_eq!(retelling.retelling_of.as_deref(), Some(canonical.id.as_str()));
    assert_eq!(canonical.retell_count, 1);
    let facts = p.store.facts_in_category(&self_id(&p).await, "afiliasi_politik").await.unwrap();
    assert_eq!(facts.len(), 1, "fakta yang diceritakan ulang tidak digandakan");
    assert_eq!(facts[0].evidence.len(), 2);
}

#[tokio::test]
async fn chat_noise_never_becomes_episode() {
    let (p, _d) = setup().await;
    let src = ingest(
        &p,
        SourceKind::Chat,
        "[2024-01-01 08:00] Budi: oke sip\n[2024-01-01 08:01] Ani: wkwk oke\n[2024-01-01 08:02] IKLAN promo pulsa murah",
    )
    .await;
    assert_eq!(src.status, SourceStatus::Skipped);
    assert_eq!(src.stats.episodes, 0);
    assert_eq!(src.stats.not_about_subject, 1);
    assert!(p.store.list_episodes("budi", &Default::default()).await.unwrap().is_empty());
}

#[tokio::test]
async fn kin_term_resolves_to_same_person_and_confirms_entity() {
    let (p, _d) = setup().await;
    ingest(&p, SourceKind::Interview, "Pakde Karno membuka toko batik di Solo waktu saya masih kecil sekali.").await;
    ingest(&p, SourceKind::Interview, "Suatu sore Pakde datang ke rumah membawa oleh-oleh serabi dari Solo untuk kami sekeluarga.").await;
    let ents = p.store.entities_by_alias("budi", "Karno").await.unwrap();
    assert_eq!(ents.len(), 1);
    let karno = &ents[0];
    assert_eq!(karno.status, EntityStatus::Confirmed, "{karno:?}");
    assert_eq!(karno.episode_ids.len(), 2);
    assert_eq!(karno.gender, Some(memory_core::Gender::Male));
    let kin = p.store.kin_for_subject("budi").await.unwrap();
    assert_eq!(kin.len(), 1);
    assert_eq!(kin[0].relation, memory_core::KinRelation::ParentSibling);
    assert_eq!(kin[0].older, Some(true));
}

#[tokio::test]
async fn fabricated_quotes_are_rejected() {
    let (p, _d) = setup().await;
    let src = ingest(&p, SourceKind::Interview, "Ini cerita karangan tentang perjalanan saya ke luar negeri yang panjang sekali.").await;
    assert_eq!(src.stats.facts_rejected, 1);
    assert_eq!(src.stats.facts, 0);
}

#[tokio::test]
async fn decisions_and_trait_signals_keep_only_supported_quotes() {
    let (p, _d) = setup().await;
    ingest(
        &p,
        SourceKind::Interview,
        "Waktu usaha rugi besar, saya bilang karyawan tetap digaji dulu, baru saya hitung kerugian saya sendiri.",
    )
    .await;
    let eps = p.store.list_episodes("budi", &Default::default()).await.unwrap();
    assert_eq!(eps[0].decisions.len(), 1);
    assert_eq!(eps[0].trait_signals.len(), 1);
    assert!(eps[0].emotions.is_empty());
}

#[tokio::test]
async fn untimed_state_fact_from_agent_session_stays_current() {
    // Fakta keadaan tanpa waktu sendiri dari sesi agent hari ini = berlaku sejak hari itu.
    // Dulu ia mewarisi tanggal titik episode (valid_from = valid_to = hari itu), sehingga
    // "ambang bawaan 0,45" sudah menjadi riwayat besoknya dan digantikan fakta tanpa nilai.
    let (p, _d) = setup().await;
    ingest(
        &p,
        SourceKind::AgentConversation,
        "Kami menetapkan ambang kemiripan bawaan 0,45, menambahkan tombol ekspor, lalu merilis versi uji ke tim.",
    )
    .await;
    let facts = p.store.list_facts("budi", Some(FactStatus::Active), 100).await.unwrap();
    let state = facts.iter().find(|f| f.predicate == "konfigurasi retrieval").expect("fakta konfigurasi tersimpan");
    assert!(state.valid_from.is_some());
    assert_eq!((state.valid_to.as_deref(), state.ongoing), (None, true), "{state:?}");
    let event = facts.iter().find(|f| f.predicate == "merilis").expect("fakta peristiwa tersimpan");
    assert_eq!(event.valid_to, event.valid_from, "peristiwa tetap satu titik waktu: {event:?}");
    // Tindakan subjek sendiri ("menambahkan tombol ekspor") adalah kejadian hari itu, bukan
    // keadaan: di vault nyata ribuan fakta seperti ini akan ikut "berlaku sekarang".
    let action = facts.iter().find(|f| f.predicate == "menambahkan").expect("fakta tindakan tersimpan");
    assert_eq!(action.valid_to, action.valid_from, "{action:?}");
}

#[tokio::test]
async fn repair_reopens_point_state_facts_only_when_applied() {
    let (p, _d) = setup().await;
    let point = |id: &str, entity: &str, pred: &str, obj: &str| {
        let mut f = fact_on(id, entity, pred, obj, None, "2026-12-11");
        f.category = "lainnya".into();
        f.valid_from = Some("2026-12-11".into());
        f.valid_to = Some("2026-12-11".into());
        f.ongoing = false;
        f
    };
    p.store.put_fact(&point("f_point", "engram", "konfigurasi retrieval", "ambang kemiripan bawaan 0,45")).await.unwrap();
    p.store.put_fact(&point("f_action", &self_id(&p).await, "menambahkan", "tombol ekspor")).await.unwrap();

    let preview = p.repair_memory("budi", false).await.unwrap();
    assert_eq!(preview.facts_reopened, 1);
    assert!(preview.fact_samples.iter().any(|[id, _, why]| id == "f_point" && why.contains("dibuka")), "{:?}", preview.fact_samples);
    assert_eq!(p.store.get_fact("f_point").await.unwrap().unwrap().valid_to.as_deref(), Some("2026-12-11"), "pratinjau tidak menulis");

    let applied = p.repair_memory("budi", true).await.unwrap();
    assert_eq!(applied.facts_reopened, 1);
    let after = p.store.get_fact("f_point").await.unwrap().unwrap();
    assert_eq!((after.valid_to.as_deref(), after.ongoing), (None, true));
    let action = p.store.get_fact("f_action").await.unwrap().unwrap();
    assert_eq!(action.valid_to.as_deref(), Some("2026-12-11"), "tindakan subjek tetap kejadian hari itu");
    assert_eq!(p.repair_memory("budi", false).await.unwrap().facts_reopened, 0, "idempoten");
}

#[tokio::test]
async fn offline_llm_falls_back_and_commits_episode() {
    let (p, _d) = pipeline_with(|_req| Err(memory_llm::LlmError::Other("llm offline".into()))).await;
    p.ensure_subject("budi", Some("Budi")).await.unwrap();
    let src = ingest(
        &p,
        SourceKind::AgentConversation,
        "Untuk project LLM-MEMORY, kita memutuskan memakai RocksDB sebagai storage engine utama dan BAAI/bge-m3 untuk embedding.",
    )
    .await;
    assert_eq!(src.status, SourceStatus::Done);
    assert_eq!(src.stats.episodes, 1);
    let eps = p.store.list_episodes("budi", &Default::default()).await.unwrap();
    assert_eq!(eps.len(), 1);
    assert!(eps[0].text.contains("RocksDB"));
    assert!(eps[0].time_start.is_some(), "AgentConversation tanpa waktu di teks memakai tanggal pencatatan");
    assert_ne!(eps[0].time_label(), "waktu tidak diketahui");
}

#[tokio::test]
async fn compact_rolls_up_episodes_and_compacts_facts_non_destructively() {
    let (p, _d) = setup().await;
    // Dua percakapan agent dari proyek yang sama, ditambah fakta afiliasi politik.
    let s1 = p
        .ingest(IngestDoc {
            subject: "budi".into(),
            kind: SourceKind::AgentConversation,
            title: "Diingat agent: antigravity:VOLTUNES".into(),
            text: "Waktu umur 20 saya pendukung Partai A dan memperbaiki modul tanggal di proyek VOLTUNES.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    p.process_source(&s1.source.id, None).await.unwrap();

    let s2 = p
        .ingest(IngestDoc {
            subject: "budi".into(),
            kind: SourceKind::AgentConversation,
            title: "Diingat agent: antigravity:VOLTUNES".into(),
            text: "Waktu usaha rugi, karyawan tetap digaji dulu sambil menyelesaikan unit test di proyek VOLTUNES.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    p.process_source(&s2.source.id, None).await.unwrap();

    let cands = p.compact_candidates("budi").await.unwrap();
    assert_eq!(cands.episode_clusters.len(), 1, "dua episode AgentConversation seproyek masuk kandidat klaster");
    assert_eq!(cands.episode_clusters[0].episodes.len(), 2);

    // Jalankan compact otomatis: 2 episode mikro menjadi 1 episode kanonik aktif + 2 retelling.
    let rep = p.compact("budi").await.unwrap();
    assert_eq!(rep.canonical_episodes_created, 1);
    assert_eq!(rep.episodes_compacted, 2);

    let active_eps = p
        .store
        .list_episodes("budi", &memory_store::EpisodeFilter { status: Some(EpisodeStatus::Active), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(active_eps.len(), 1);
    let canon = &active_eps[0];
    assert_eq!(canon.title, "Rangkuman Kerja Proyek");
    assert!(canon.time_start.is_some());
    assert_ne!(canon.time_label(), "waktu tidak diketahui");
    assert_eq!(canon.decisions.len(), 1, "keputusan dari episode anggota ikut terwarisi ke episode kanonik");
    assert_eq!(canon.trait_signals.len(), 1, "sinyal sifat ikut terwarisi ke episode kanonik");

    let all_eps = p.store.list_episodes("budi", &Default::default()).await.unwrap();
    assert_eq!(all_eps.len(), 3, "episode asli tidak dihapus dari penyimpanan");
    for m in all_eps.iter().filter(|e| e.id != canon.id) {
        assert_eq!(m.status, EpisodeStatus::Retelling);
        assert_eq!(m.retelling_of.as_deref(), Some(canon.id.as_str()));
    }

    // Uji pemadatan fakta (merge duplikat, close fakta lama, reject fakta sesaat).
    let sid = self_id(&p).await;
    let f_keep = Fact {
        id: "f_keep".into(),
        subject: "budi".into(),
        entity_id: sid.clone(),
        predicate: "mengembangkan".into(),
        category: "proyek".into(),
        object_entity: None,
        object_text: "Tabular".into(),
        kind: FactKind::Fact,
        exclusive: false,
        time: memory_core::TimeRef::Unknown,
        valid_from: Some("2026-02-01".into()),
        valid_to: None,
        ongoing: true,
        time_confidence: 1.0,
        observed_at: "2026-02-01".into(),
        confidence: 0.8,
        evidence: vec![Evidence { episode_id: all_eps[0].id.clone(), quote: "Tabular".into() }],
        status: FactStatus::Active,
        superseded_by: None,
        supersedes: None,
        created_at: "2026-02-01T00:00:00Z".into(),
        verified_at: None,
    };
    let f_dup = Fact {
        id: "f_dup".into(),
        valid_from: Some("2026-01-15".into()),
        confidence: 0.95,
        predicate: "memiliki proyek".into(),
        evidence: vec![Evidence { episode_id: all_eps[1].id.clone(), quote: "proyek Tabular".into() }],
        ..f_keep.clone()
    };
    let f_old = Fact { id: "f_old".into(), predicate: "mengerjakan".into(), object_text: "migrasi awal".into(), ..f_keep.clone() };
    let f_noise =
        Fact { id: "f_noise".into(), predicate: "sedang menjalankan".into(), object_text: "kompilasi Gradle".into(), ..f_keep.clone() };
    for f in [&f_keep, &f_dup, &f_old, &f_noise] {
        p.store.put_fact(f).await.unwrap();
    }

    let apply_rep = p
        .compact_apply(
            "budi",
            crate::compact::CompactPlan {
                episode_rollups: vec![],
                fact_merges: vec![crate::llm_types::FactMergeOut {
                    keep_id: "f_keep".into(),
                    absorb_ids: vec!["f_dup".into()],
                    predicate: Some("mengembangkan proyek".into()),
                    object_text: Some("Tabular".into()),
                }],
                fact_closures: vec![crate::llm_types::FactClosureOut {
                    fact_id: "f_old".into(),
                    valid_to: Some("2026-03-01".into()),
                    superseded_by: None,
                }],
                fact_rejections: vec!["f_noise".into()],
                review_decisions: vec![],
                principle_merges: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(apply_rep.facts_merged, 1);
    assert_eq!(apply_rep.facts_closed, 1);
    assert_eq!(apply_rep.facts_rejected, 1);

    let kept = p.store.get_fact("f_keep").await.unwrap().unwrap();
    assert_eq!(kept.evidence.len(), 2, "bukti fakta duplikat digabung ke fakta utama");
    assert_eq!(kept.valid_from.as_deref(), Some("2026-01-15"));
    assert_eq!(kept.confidence, 0.95);
    assert_eq!(kept.predicate, "mengembangkan proyek");

    let dup = p.store.get_fact("f_dup").await.unwrap().unwrap();
    assert_eq!(dup.status, FactStatus::Rejected);
    assert_eq!(dup.superseded_by.as_deref(), Some("f_keep"));

    let closed = p.store.get_fact("f_old").await.unwrap().unwrap();
    assert_eq!(closed.status, FactStatus::Active);
    assert_eq!(closed.valid_to.as_deref(), Some("2026-03-01"));
    assert!(!closed.is_current(), "fakta yang ditutup berpindah menjadi riwayat masa lalu");

    let rejected = p.store.get_fact("f_noise").await.unwrap().unwrap();
    assert_eq!(rejected.status, FactStatus::Rejected);
}

#[tokio::test]
async fn technical_entities_never_become_person_merge_reviews_and_auto_sanitize() {
    let (p, _d) = setup().await;
    // Simulasikan entitas dan review salah klasifikasi dari versi lama ("Orang yang sama?").
    let e1 = Entity {
        id: "ent_sensor".into(),
        subject: "budi".into(),
        name: "BACKEND/api-master-sensor".into(),
        aliases: vec![],
        kind: EntityKind::Person, // salah diklasifikasikan sebagai Person di versi lama
        gender: None,
        is_self: false,
        description: String::new(),
        status: EntityStatus::Confirmed,
        merged_into: None,
        mention_count: 2,
        episode_ids: vec![],
        created_at: "2026-01-01T00:00:00Z".into(),
        ..Default::default()
    };
    let e2 = Entity { id: "ent_project".into(), name: "BACKEND/api-trans-project".into(), ..e1.clone() };
    let e3 = Entity { id: "ent_file".into(), name: "total_value_formulation_test.go pada BACKEND/api-data-warehouse".into(), ..e1.clone() };
    let e4 = Entity { id: "ent_dw".into(), name: "BACKEND/api-data-warehouse".into(), ..e1.clone() };
    for e in [&e1, &e2, &e3, &e4] {
        p.store.put_entity(e, None).await.unwrap();
    }
    p.store
        .put_review(&ReviewItem {
            id: "rev_false_1".into(),
            subject: "budi".into(),
            kind: ReviewKind::EntityMerge,
            status: ReviewStatus::Open,
            summary: "Apakah \"BACKEND/api-master-sensor\" sama dengan \"BACKEND/api-trans-project\"? (kemiripan 0.82)".into(),
            targets: vec!["ent_sensor".into(), "ent_project".into()],
            payload: json!({"entity_a": "ent_sensor", "entity_b": "ent_project", "similarity": 0.82}),
            note: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            resolved_at: None,
        })
        .await
        .unwrap();
    p.store
        .put_review(&ReviewItem {
            id: "rev_false_2".into(),
            subject: "budi".into(),
            kind: ReviewKind::EntityMerge,
            status: ReviewStatus::Open,
            summary: "Apakah \"total_value_formulation_test.go pada BACKEND/api-data-warehouse\" sama dengan \"BACKEND/api-data-warehouse\"? (kemiripan 0.79)".into(),
            targets: vec!["ent_file".into(), "ent_dw".into()],
            payload: json!({"entity_a": "ent_file", "entity_b": "ent_dw", "similarity": 0.79}),
            note: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            resolved_at: None,
        })
        .await
        .unwrap();

    let (reclassified, dismissed) = p.sanitize_technical_entities("budi").await.unwrap();
    assert_eq!(reclassified, 4, "keempat entitas teknis dikoreksi dari Person ke Project/Component");
    assert_eq!(dismissed, 2, "kedua review EntityMerge false-positive otomatis ditolak");

    let sensor = p.store.get_entity("ent_sensor").await.unwrap().unwrap();
    assert_eq!(sensor.kind, EntityKind::Project);
    let file_ent = p.store.get_entity("ent_file").await.unwrap().unwrap();
    assert_eq!(file_ent.kind, EntityKind::Component);

    let open_revs = p.store.list_reviews("budi", ReviewStatus::Open, None, 50).await.unwrap();
    assert!(open_revs.is_empty(), "tidak ada review EntityMerge palsu yang tersisa");
}

#[tokio::test]
async fn manual_entity_merge_moves_facts_renames_dedups_and_merges_project_meta() {
    use crate::curate::MergeEntitiesIn;
    let (p, _d) = setup().await;
    let base = Entity {
        id: "ent_fox".into(),
        subject: "budi".into(),
        name: "FOX".into(),
        aliases: vec!["PROJECT/FOX".into()],
        kind: EntityKind::Project,
        gender: None,
        is_self: false,
        description: String::new(),
        status: EntityStatus::Confirmed,
        merged_into: None,
        mention_count: 3,
        episode_ids: vec!["ep1".into()],
        created_at: "2026-01-01T00:00:00Z".into(),
        ..Default::default()
    };
    let other = Entity {
        id: "ent_foxlogger".into(),
        name: "https://foxlogger.com".into(),
        aliases: vec!["FoxLogger".into()],
        mention_count: 5,
        episode_ids: vec!["ep2".into()],
        ..base.clone()
    };
    p.store.put_entity(&base, None).await.unwrap();
    p.store.put_entity(&other, None).await.unwrap();
    let sid = self_id(&p).await;
    let f = |id: &str, obj_entity: &str, quote: &str, observed: &str| Fact {
        id: id.into(),
        subject: "budi".into(),
        entity_id: sid.clone(),
        predicate: "memiliki proyek".into(),
        category: "kepemilikan".into(),
        object_entity: Some(obj_entity.into()),
        object_text: "FOXLOGGER".into(),
        kind: FactKind::Fact,
        exclusive: false,
        time: memory_core::TimeRef::Unknown,
        valid_from: None,
        valid_to: None,
        ongoing: true,
        time_confidence: 1.0,
        observed_at: observed.into(),
        confidence: 0.8,
        evidence: vec![Evidence { episode_id: id.into(), quote: quote.into() }],
        status: FactStatus::Active,
        superseded_by: None,
        supersedes: None,
        created_at: observed.into(),
        verified_at: None,
    };
    p.store.put_fact(&f("f_a", "ent_fox", "q1", "2026-01-01")).await.unwrap();
    p.store.put_fact(&f("f_b", "ent_foxlogger", "q2", "2026-02-01")).await.unwrap();
    let mut on_from = f("f_c", "ent_foxlogger", "q3", "2026-02-02");
    on_from.entity_id = "ent_foxlogger".into();
    on_from.object_entity = None;
    on_from.predicate = "menggunakan".into();
    on_from.object_text = "Go".into();
    p.store.put_fact(&on_from).await.unwrap();
    p.store
        .put_project_meta(&ProjectMeta::build(
            "budi",
            "FoxLogger",
            Some("gitlab.com/FOXLOGGER"),
            "catatan foxlogger",
            &["FOX".into()],
            None,
        ))
        .await
        .unwrap();

    // Validasi: entitas yang sama, jenis berbeda tanpa force.
    let same = MergeEntitiesIn { from: "ent_fox".into(), into: "ent_fox".into(), ..Default::default() };
    assert!(p.merge_entities_manual("budi", &same).await.is_err());

    let req = MergeEntitiesIn {
        from: "ent_foxlogger".into(),
        into: "ent_fox".into(),
        canonical_name: Some("FOX".into()),
        dry_run: true,
        force: false,
    };
    let preview = p.merge_entities_manual("budi", &req).await.unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.facts_moved, 2);
    assert_eq!(preview.facts_deduped, 1);
    assert_eq!(preview.project_meta_merged, vec!["FoxLogger".to_string()]);
    assert_eq!(p.store.get_entity("ent_foxlogger").await.unwrap().unwrap().status, EntityStatus::Confirmed, "dry run tidak menulis");

    let done = p.merge_entities_manual("budi", &MergeEntitiesIn { dry_run: false, ..req.clone() }).await.unwrap();
    assert_eq!(done.facts_deduped, 1);
    let from = p.store.get_entity("ent_foxlogger").await.unwrap().unwrap();
    assert_eq!(from.status, EntityStatus::Merged);
    assert_eq!(from.merged_into.as_deref(), Some("ent_fox"));
    let into = p.store.get_entity("ent_fox").await.unwrap().unwrap();
    assert_eq!(into.name, "FOX");
    for a in ["PROJECT/FOX", "https://foxlogger.com", "FoxLogger"] {
        assert!(into.aliases.iter().any(|x| x == a), "alias {a} ada: {:?}", into.aliases);
    }
    assert!(into.episode_ids.contains(&"ep2".to_string()));

    // Alias lama kini menunjuk ke FOX (dipakai project_context("FOXLOGGER")).
    let hits = p.store.entities_by_alias("budi", "FOXLOGGER").await.unwrap();
    assert_eq!(hits.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["ent_fox"]);

    // Fakta milik `from` pindah ke FOX; fakta kembar diserap ke yang paling lama.
    let moved = p.store.get_fact("f_c").await.unwrap().unwrap();
    assert_eq!(moved.entity_id, "ent_fox");
    let keep = p.store.get_fact("f_a").await.unwrap().unwrap();
    assert_eq!(keep.status, FactStatus::Active);
    assert_eq!(keep.evidence.len(), 2);
    let dup = p.store.get_fact("f_b").await.unwrap().unwrap();
    assert_eq!(dup.status, FactStatus::Rejected);
    assert_eq!(dup.superseded_by.as_deref(), Some("f_a"));

    // Record yang disentuh punya updated_at (agar menang saat sync).
    let raw: Option<Value> = p.store.get("fact", "f_c").await.unwrap();
    assert!(raw.unwrap()["updated_at"].as_str().is_some_and(|s| !s.is_empty()));

    // Metadata proyek FoxLogger digabung ke FOX.
    let meta = p.store.get_project_meta("budi", "FOX").await.unwrap().unwrap();
    assert_eq!(meta.project, "FOX");
    assert!(meta.tags.iter().any(|t| t == "FOX"));
    assert_eq!(meta.repo.as_deref(), Some("gitlab.com/FOXLOGGER"));
    assert!(meta.notes.contains("catatan foxlogger"));
    assert!(p.store.list_project_meta("budi").await.unwrap().iter().all(|m| m.project != "FoxLogger"));

    // Merge ulang dari entitas yang sudah tergabung ditolak.
    assert!(p.merge_entities_manual("budi", &MergeEntitiesIn { dry_run: false, ..req }).await.is_err());
}

// ------------------------------------------------------------- CRUD entitas (nama = identitas)

fn person(id: &str, name: &str, mentions: u32, created: &str) -> Entity {
    Entity {
        id: id.into(),
        subject: "budi".into(),
        kind: EntityKind::Person,
        name: name.into(),
        status: EntityStatus::Confirmed,
        mention_count: mentions,
        created_at: created.into(),
        ..Default::default()
    }
}

fn fact_on(id: &str, entity: &str, pred: &str, obj_text: &str, obj_entity: Option<&str>, observed: &str) -> Fact {
    Fact {
        id: id.into(),
        subject: "budi".into(),
        entity_id: entity.into(),
        predicate: pred.into(),
        category: "umum".into(),
        object_entity: obj_entity.map(str::to_string),
        object_text: obj_text.into(),
        kind: FactKind::Fact,
        exclusive: false,
        time: memory_core::TimeRef::Unknown,
        valid_from: None,
        valid_to: None,
        ongoing: true,
        time_confidence: 1.0,
        observed_at: observed.into(),
        confidence: 0.8,
        evidence: vec![Evidence { episode_id: format!("ep_{id}"), quote: id.into() }],
        status: FactStatus::Active,
        superseded_by: None,
        supersedes: None,
        created_at: observed.into(),
        verified_at: None,
    }
}

fn kin_edge(id: &str, from: &str, to: &str, relation: memory_core::kin::KinRelation) -> Kin {
    Kin {
        id: id.into(),
        subject: "budi".into(),
        from: from.into(),
        to: to.into(),
        relation,
        gender: None,
        older: None,
        term: String::new(),
        lineage: None,
        inferred: false,
        confidence: 0.8,
        evidence: vec![Evidence { episode_id: format!("ep_{id}"), quote: id.into() }],
        created_at: "2026-01-01T00:00:00Z".into(),
        retracted: false,
    }
}

#[tokio::test]
async fn rename_to_free_name_keeps_id_relations_and_old_name_as_alias() {
    use crate::curate::{EditStatus, EntityEdit};
    let (p, _d) = setup().await;
    let sid = self_id(&p).await;
    p.store.put_entity(&person("ent_budi_s", "Budi Santoso", 2, "2026-01-01T00:00:00Z"), None).await.unwrap();
    p.store.put_fact(&fact_on("f1", &sid, "kenal", "Budi Santoso", Some("ent_budi_s"), "2026-01-01")).await.unwrap();

    let o = p.update_entity("budi", "ent_budi_s", &EntityEdit { name: Some("Pak Budi".into()), ..Default::default() }).await.unwrap();
    assert_eq!(o.status, EditStatus::Updated);
    let e = o.entity.unwrap();
    assert_eq!((e.id.as_str(), e.name.as_str()), ("ent_budi_s", "Pak Budi"), "ID tetap, nama berubah");
    assert!(e.aliases.contains(&"Budi Santoso".to_string()), "nama lama jadi alias: {:?}", e.aliases);
    assert!(!e.curated_at.is_empty());
    assert_eq!(p.store.get_fact("f1").await.unwrap().unwrap().object_entity.as_deref(), Some("ent_budi_s"), "relasi tetap");
    assert_eq!(p.store.entities_by_alias("budi", "budi santoso").await.unwrap()[0].id, "ent_budi_s");

    // Mengganti kapitalisasi saja tidak menambah alias kembar.
    let o = p.update_entity("budi", "ent_budi_s", &EntityEdit { name: Some("PAK BUDI".into()), ..Default::default() }).await.unwrap();
    assert_eq!(o.entity.unwrap().aliases, vec!["Budi Santoso".to_string()]);

    // Menghapus alias diingat (untuk sync), dan alias itu tidak lagi menunjuk entitas ini.
    let o = p.update_entity("budi", "ent_budi_s", &EntityEdit { aliases: Some(vec![]), ..Default::default() }).await.unwrap();
    let e = o.entity.unwrap();
    assert!(e.aliases.is_empty());
    assert!(e.removed_aliases.contains(&"budi santoso".to_string()));
    assert!(p.store.entities_by_alias("budi", "Budi Santoso").await.unwrap().is_empty());

    // Tanpa perubahan -> unchanged; nama kosong ditolak.
    let o = p.update_entity("budi", "ent_budi_s", &EntityEdit { name: Some("PAK BUDI".into()), ..Default::default() }).await.unwrap();
    assert_eq!(o.status, EditStatus::Unchanged);
    assert!(p.update_entity("budi", "ent_budi_s", &EntityEdit { name: Some("  ".into()), ..Default::default() }).await.is_err());
}

#[tokio::test]
async fn rename_to_taken_name_previews_then_merges_into_one_id_and_keeps_relations_clean() {
    use crate::curate::{EditStatus, EntityEdit};
    use memory_core::kin::KinRelation;
    let (p, _d) = setup().await;
    let sid = self_id(&p).await;
    // "Pak Karno" dan "Sukarno" orang yang sama, tercatat dua kali.
    p.store.put_entity(&person("ent_karno", "Pak Karno", 1, "2026-02-01T00:00:00Z"), None).await.unwrap();
    let mut sukarno = person("ent_sukarno", "Sukarno", 4, "2026-01-01T00:00:00Z");
    sukarno.aliases = vec!["Pakde Sukarno".into()];
    p.store.put_entity(&sukarno, None).await.unwrap();
    // Fakta kembar, fakta yang menjadi rujukan diri setelah merge, dan fakta unik.
    p.store.put_fact(&fact_on("f_k1", "ent_karno", "lahir di", "Klaten", None, "2026-02-01")).await.unwrap();
    p.store.put_fact(&fact_on("f_s1", "ent_sukarno", "lahir di", "Klaten", None, "2026-01-05")).await.unwrap();
    p.store.put_fact(&fact_on("f_same", "ent_karno", "adalah", "Sukarno", Some("ent_sukarno"), "2026-02-02")).await.unwrap();
    p.store.put_fact(&fact_on("f_k2", "ent_karno", "bekerja di", "Pertamina", None, "2026-02-03")).await.unwrap();
    // Kekerabatan: dua edge "pakde dari subjek" (kembar setelah merge) + edge di antara keduanya.
    p.store.put_kin(&kin_edge("k_karno", "ent_karno", &sid, KinRelation::ParentSibling)).await.unwrap();
    p.store.put_kin(&kin_edge("k_sukarno", "ent_sukarno", &sid, KinRelation::ParentSibling)).await.unwrap();
    p.store.put_kin(&kin_edge("k_loop", "ent_karno", "ent_sukarno", KinRelation::Sibling)).await.unwrap();

    // Tanpa merge=true: hanya pratinjau, tidak ada yang ditulis.
    let edit = EntityEdit { name: Some("sukarno".into()), ..Default::default() };
    let o = p.update_entity("budi", "ent_karno", &edit).await.unwrap();
    assert_eq!(o.status, EditStatus::MergeRequired);
    assert_eq!(o.conflicts.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["ent_sukarno"]);
    assert_eq!(o.merges.len(), 1);
    assert!(o.merges[0].dry_run);
    assert_eq!(o.merges[0].facts_moved, 3);
    assert_eq!(p.store.get_entity("ent_karno").await.unwrap().unwrap().status, EntityStatus::Confirmed, "pratinjau tidak menulis");

    // Dengan merge=true: pemilik nama ("Sukarno") bertahan dengan nama baru yang diketik.
    let o = p.update_entity("budi", "ent_karno", &EntityEdit { merge: true, ..edit }).await.unwrap();
    assert_eq!(o.status, EditStatus::Merged);
    let s = o.entity.unwrap();
    assert_eq!(s.id, "ent_sukarno");
    assert_eq!(s.name, "sukarno");
    for a in ["Pak Karno", "Pakde Sukarno"] {
        assert!(s.aliases.iter().any(|x| x == a), "alias {a}: {:?}", s.aliases);
    }
    assert_eq!(s.mention_count, 5);
    let karno = p.store.get_entity("ent_karno").await.unwrap().unwrap();
    assert_eq!((karno.status, karno.merged_into.as_deref()), (EntityStatus::Merged, Some("ent_sukarno")));
    // Yang sudah digabung tidak muncul lagi di daftar maupun pencarian nama.
    let listed: Vec<String> = p.store.list_entities("budi", None, 100, 0).await.unwrap().into_iter().map(|e| e.id).collect();
    assert!(!listed.contains(&"ent_karno".to_string()));
    assert_eq!(p.store.entities_by_alias("budi", "Pak Karno").await.unwrap()[0].id, "ent_sukarno");

    // Fakta: pindah, kembar diserap ke yang paling lama, rujukan-diri ditolak.
    let f_k2 = p.store.get_fact("f_k2").await.unwrap().unwrap();
    assert_eq!((f_k2.entity_id.as_str(), f_k2.status), ("ent_sukarno", FactStatus::Active));
    let keep = p.store.get_fact("f_s1").await.unwrap().unwrap();
    assert_eq!(keep.status, FactStatus::Active);
    assert_eq!(keep.evidence.len(), 2);
    let dup = p.store.get_fact("f_k1").await.unwrap().unwrap();
    assert_eq!((dup.status, dup.superseded_by.as_deref()), (FactStatus::Rejected, Some("f_s1")));
    assert_eq!(p.store.get_fact("f_same").await.unwrap().unwrap().status, FactStatus::Rejected);

    // Kekerabatan: satu edge pakde (ID deterministik diutamakan), tanpa edge ke diri sendiri.
    let kin = p.store.kin_for_subject("budi").await.unwrap();
    assert!(kin.iter().all(|k| k.from != k.to), "tidak ada edge ke diri sendiri: {kin:?}");
    let pakde: Vec<&Kin> = kin.iter().filter(|k| k.relation == KinRelation::ParentSibling).collect();
    assert_eq!(pakde.len(), 1, "edge kembar ditarik: {pakde:?}");
    assert_eq!(pakde[0].from, "ent_sukarno");
    assert_eq!(pakde[0].evidence.len(), 2, "bukti edge kembar digabung");
    // Tombstone tetap tersimpan (untuk sync), hanya disembunyikan dari query.
    let loop_raw: Value = p.store.get("kin", "k_loop").await.unwrap().unwrap();
    assert_eq!(loop_raw["retracted"], json!(true));
    assert!(loop_raw["updated_at"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn self_entity_always_survives_a_name_merge() {
    use crate::curate::{EditStatus, EntityEdit};
    let (p, _d) = setup().await;
    let sid = self_id(&p).await;
    // Entitas lain yang ternyata diri subjek sendiri.
    p.store.put_entity(&person("ent_jay", "Jayuda", 3, "2026-01-01T00:00:00Z"), None).await.unwrap();
    p.store.put_fact(&fact_on("f_j", "ent_jay", "tinggal di", "Bandung", None, "2026-01-02")).await.unwrap();

    // Rename entitas lain ke nama subjek: diri subjek yang bertahan.
    let o = p.update_entity("budi", "ent_jay", &EntityEdit { name: Some("Budi".into()), merge: true, ..Default::default() }).await.unwrap();
    assert_eq!(o.status, EditStatus::Merged);
    assert_eq!(o.entity.as_ref().unwrap().id, sid);
    assert!(o.entity.unwrap().is_self);
    assert_eq!(p.store.get_fact("f_j").await.unwrap().unwrap().entity_id, sid);

    // Diri subjek tidak boleh diserap atau diubah jenisnya.
    p.store.put_entity(&person("ent_other", "Andi", 1, "2026-01-01T00:00:00Z"), None).await.unwrap();
    let o = p.update_entity("budi", &sid, &EntityEdit { name: Some("Andi".into()), merge: true, ..Default::default() }).await.unwrap();
    assert_eq!(o.entity.as_ref().unwrap().id, sid, "diri subjek menyerap Andi");
    assert_eq!(p.store.get_entity("ent_other").await.unwrap().unwrap().status, EntityStatus::Merged);
    assert!(p.update_entity("budi", &sid, &EntityEdit { kind: Some(EntityKind::Org), ..Default::default() }).await.is_err());
}

#[tokio::test]
async fn create_is_unique_and_duplicate_groups_can_be_merged() {
    use crate::curate::{EditStatus, EntityCreate};
    let (p, _d) = setup().await;
    let o = p
        .create_entity(
            "budi",
            &EntityCreate { name: "FOX".into(), kind: EntityKind::Project, aliases: vec!["FoxLogger".into()], ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(o.status, EditStatus::Created);
    let fox = o.entity.unwrap();
    // Nama yang sama (beda huruf) atau alias yang sama -> pemilik yang ada.
    for n in ["fox", "FOXLOGGER"] {
        let o = p.create_entity("budi", &EntityCreate { name: n.into(), ..Default::default() }).await.unwrap();
        assert_eq!(o.status, EditStatus::Exists);
        assert_eq!(o.entity.unwrap().id, fox.id);
    }

    // Data lama: dua entitas berbagi nama (jenis berbeda), satu lagi lewat alias.
    let mut a = person("dup_a", "Engram", 5, "2026-01-01T00:00:00Z");
    a.kind = EntityKind::Project;
    let mut b = person("dup_b", "engram", 1, "2026-03-01T00:00:00Z");
    b.kind = EntityKind::Tool;
    b.aliases = vec!["engram-cli".into()];
    let mut c = person("dup_c", "Engram CLI", 1, "2026-03-02T00:00:00Z");
    c.aliases = vec!["engram-cli".into()];
    for e in [&a, &b, &c] {
        p.store.put_entity(e, None).await.unwrap();
    }
    let groups = p.duplicate_entities("budi").await.unwrap();
    assert_eq!(groups.len(), 1, "A~B lewat 'engram', B~C lewat 'engram-cli': {groups:?}");
    let g = &groups[0];
    assert_eq!(g.entities.len(), 3);
    assert_eq!(g.survivor, "dup_a", "paling sering disebut");
    assert!(g.keys.contains(&"engram".to_string()));

    let ids: Vec<String> = g.entities.iter().map(|e| e.id.clone()).collect();
    let preview = p.merge_duplicate_group("budi", &ids, None, true).await.unwrap();
    assert!(preview.iter().all(|r| r.dry_run));
    assert_eq!(p.duplicate_entities("budi").await.unwrap().len(), 1, "pratinjau tidak menulis");
    let done = p.merge_duplicate_group("budi", &ids, Some("dup_a"), false).await.unwrap();
    assert_eq!(done.len(), 2);
    assert!(p.duplicate_entities("budi").await.unwrap().is_empty());
    let kept = p.store.get_entity("dup_a").await.unwrap().unwrap();
    assert_eq!(kept.kind, EntityKind::Project, "jenis entitas yang bertahan dipakai");
    assert!(kept.aliases.iter().any(|x| x == "Engram CLI"));
}

#[tokio::test]
async fn approving_a_merge_review_uses_the_same_transactional_merge() {
    let (p, _d) = setup().await;
    p.store.put_entity(&person("r_a", "Karno", 1, "2026-01-01T00:00:00Z"), None).await.unwrap();
    p.store.put_entity(&person("r_b", "Sukarno Hadi", 2, "2026-01-01T00:00:00Z"), None).await.unwrap();
    p.store.put_fact(&fact_on("rf", "r_a", "hobi", "memancing", None, "2026-01-01")).await.unwrap();
    // Review lain yang menyebut r_a ikut dialihkan/ditutup.
    let other = ReviewItem {
        id: "rev_other".into(),
        subject: "budi".into(),
        kind: ReviewKind::EntityMerge,
        summary: "sama?".into(),
        targets: vec!["r_a".into(), "r_b".into()],
        payload: json!({"new": "r_a", "existing": "r_b"}),
        status: ReviewStatus::Open,
        note: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        resolved_at: None,
    };
    p.store.put_review(&other).await.unwrap();
    p.merge_entities("r_a", "r_b").await.unwrap();
    assert_eq!(p.store.get_fact("rf").await.unwrap().unwrap().entity_id, "r_b");
    let r = p.store.get_review("rev_other").await.unwrap().unwrap();
    assert_eq!(r.status, ReviewStatus::Approved, "review yang kini membandingkan entitas sama ditutup");
    // Idempoten: merge ulang dari entitas yang sudah tergabung tidak error.
    p.merge_entities("r_a", "r_b").await.unwrap();
}

/// Dua repo berbeda bernama `backend` (remote git berbeda) tidak boleh menjadi satu proyek;
/// repo yang sama dari akar lain / tanpa remote tetap memakai nama dasar.
#[tokio::test]
async fn two_repos_with_same_name_get_distinct_projects() {
    let (p, _d) = pipeline_with(|_req| Err(memory_llm::LlmError::Other("llm offline".into()))).await;
    // Folder sementara OS diabaikan oleh deteksi proyek, jadi buat di dalam target crate.
    let base = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let mk = |org: &str, remote: Option<&str>| {
        let root = base.path().join(org).join("backend");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let cfg = remote.map(|r| format!("[remote \"origin\"]\n\turl = {r}\n")).unwrap_or_default();
        std::fs::write(root.join(".git").join("config"), cfg).unwrap();
        root.to_string_lossy().to_string()
    };
    let a = mk("ALPHA", Some("git@github.com:alpha/backend.git"));
    let b = mk("BETA", Some("git@github.com:beta/backend.git"));
    let c = mk("GAMMA", None);
    let a2 = mk("ALPHA2", Some("https://github.com/alpha/backend"));

    let name = |cwd: String| {
        let p = &p;
        async move { p.resolve_project_name("budi", Some("backend"), Some(&cwd)).await.unwrap() }
    };
    assert_eq!(name(a.clone()).await, "backend");
    assert_eq!(name(b.clone()).await, "BETA/backend", "remote berbeda → nama berkualifikasi");
    assert_eq!(name(a).await, "backend", "akar yang sama stabil");
    assert_eq!(name(b).await, "BETA/backend", "akar yang sama stabil");
    assert_eq!(name(c).await, "backend", "remote tak diketahui → dianggap sama (konservatif)");
    assert_eq!(name(a2).await, "backend", "klon lain dari remote yang sama → proyek yang sama");
    // Nama yang bukan basename repo (pilihan pengguna) tidak disentuh.
    assert_eq!(p.resolve_project_name("budi", Some("lain"), None).await.as_deref(), Some("lain"));

    let metas = p.store.list_project_meta("budi").await.unwrap();
    let be = metas.iter().find(|m| m.project == "backend").unwrap();
    assert_eq!(be.root_keys.len(), 3, "{:?}", be.root_keys);
    let beta = metas.iter().find(|m| m.project == "BETA/backend").unwrap();
    assert_eq!(beta.root_keys.len(), 1);
}
