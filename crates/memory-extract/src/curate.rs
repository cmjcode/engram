//! Kurasi manual memori oleh pengguna/agent: cari entitas dan gabungkan dua
//! entitas yang ternyata sama (mis. proyek `FOX` dan `FoxLogger`).
//!
//! Berbeda dengan merge lewat review (`EntityMerge`) yang hanya muncul bila
//! resolver mendeteksi kemiripan, di sini pengguna menentukan sendiri pasangan
//! entitasnya. Semua perubahan reversibel di tingkat data: entitas sumber hanya
//! diberi status `merged` + `merged_into`, fakta duplikat hanya `rejected` +
//! `superseded_by`.

use std::collections::HashMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use memory_core::model::*;
use memory_core::project::same_project;
use memory_core::text::normalize;

use crate::{ExtractError, Pipeline, Result};

/// Permintaan merge entitas manual.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MergeEntitiesIn {
    /// ID entitas yang diserap (akan berstatus `merged`).
    pub from: String,
    /// ID entitas tujuan (tetap aktif).
    pub into: String,
    /// Nama kanonik baru untuk entitas tujuan (opsional); nama lama menjadi alias.
    #[serde(default)]
    pub canonical_name: Option<String>,
    /// Hanya hitung dampak tanpa menulis apa pun.
    #[serde(default)]
    pub dry_run: bool,
    /// Izinkan merge dua entitas berjenis berbeda (mis. `org` ke `project`).
    #[serde(default)]
    pub force: bool,
}

/// Hasil (atau pratinjau) merge entitas.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MergeReport {
    pub dry_run: bool,
    pub from: Option<Entity>,
    pub into: Option<Entity>,
    /// Fakta yang pelaku/objeknya dipindah dari `from` ke `into`.
    pub facts_moved: usize,
    pub kin_moved: usize,
    pub episodes_moved: usize,
    /// Fakta kembar (predikat + objek sama) yang diserap setelah merge.
    pub facts_deduped: usize,
    /// Metadata proyek (`tags`, `notes`, `repo`) yang digabung ke proyek tujuan.
    pub project_meta_merged: Vec<String>,
}

fn fact_key(f: &Fact) -> (String, String, String, String) {
    (
        f.entity_id.clone(),
        normalize(&f.predicate),
        f.object_entity.clone().unwrap_or_default(),
        normalize(&f.object_text),
    )
}

fn push_unique(list: &mut Vec<String>, v: &str) {
    let v = v.trim();
    if !v.is_empty() && !list.iter().any(|x| x.eq_ignore_ascii_case(v)) {
        list.push(v.to_string());
    }
}

impl Pipeline {
    /// Cari entitas aktif berdasarkan nama atau alias (substring, tanpa beda huruf/tanda baca).
    pub async fn find_entities(&self, subject: &str, query: &str, kind: Option<EntityKind>, limit: usize) -> Result<Vec<Entity>> {
        let q = normalize(query);
        if q.is_empty() {
            return Ok(vec![]);
        }
        let mut out = self.store.entities_by_alias(subject, query).await?;
        out.retain(|e| kind.is_none_or(|k| e.kind == k));
        for e in self.store.list_entities(subject, kind, 5000, 0).await? {
            if out.iter().any(|x| x.id == e.id) {
                continue;
            }
            if std::iter::once(&e.name).chain(e.aliases.iter()).any(|n| normalize(n).contains(&q)) {
                out.push(e);
            }
        }
        out.truncate(limit.max(1));
        Ok(out)
    }

    /// Gabungkan entitas `from` ke `into` atas permintaan pengguna. Selain yang dilakukan
    /// [`Pipeline::merge_entities`] (alias, episode, fakta, kekerabatan), fungsi ini juga
    /// mengganti nama kanonik, menyerap fakta kembar, menggabung metadata proyek, dan
    /// mendukung `dry_run`.
    pub async fn merge_entities_manual(&self, subject: &str, req: &MergeEntitiesIn) -> Result<MergeReport> {
        let (from_id, into_id) = (req.from.trim(), req.into.trim());
        if from_id.is_empty() || into_id.is_empty() {
            return Err(ExtractError::Invalid("from dan into wajib diisi".into()));
        }
        if from_id == into_id {
            return Err(ExtractError::Invalid("from dan into tidak boleh sama".into()));
        }
        let from = self.store.get_entity(from_id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {from_id} tidak ada")))?;
        let into = self.store.get_entity(into_id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {into_id} tidak ada")))?;
        if from.subject != subject || into.subject != subject {
            return Err(ExtractError::Invalid("kedua entitas harus milik subjek yang sama".into()));
        }
        if from.status == EntityStatus::Merged {
            return Err(ExtractError::Invalid(format!("entitas {from_id} sudah digabung ke {}", from.merged_into.as_deref().unwrap_or("?"))));
        }
        if into.status == EntityStatus::Merged {
            return Err(ExtractError::Invalid(format!(
                "entitas tujuan {into_id} sudah digabung ke {}; pakai entitas itu sebagai tujuan",
                into.merged_into.as_deref().unwrap_or("?")
            )));
        }
        if from.is_self {
            return Err(ExtractError::Invalid("entitas diri subjek tidak boleh diserap; jadikan ia tujuan".into()));
        }
        if from.kind != into.kind && !req.force {
            return Err(ExtractError::Invalid(format!(
                "jenis entitas berbeda ({:?} vs {:?}); kirim force=true bila yakin",
                from.kind, into.kind
            )));
        }
        let canonical = req.canonical_name.as_deref().map(str::trim).filter(|s| !s.is_empty());

        let from_facts = self.store.facts_for_entity(from_id).await?;
        let kin_moved = self.store.kin_touching(from_id).await?.len();
        let episodes_moved = self.store.episodes_mentioning(from_id, 10_000).await?.len();
        let from_names: Vec<String> = std::iter::once(from.name.clone()).chain(from.aliases.iter().cloned()).collect();
        let mut into_names: Vec<String> = std::iter::once(into.name.clone()).chain(into.aliases.iter().cloned()).collect();
        if let Some(c) = canonical {
            into_names.push(c.to_string());
        }
        let absorbed_metas: Vec<ProjectMeta> = self
            .store
            .list_project_meta(subject)
            .await?
            .into_iter()
            .filter(|m| from_names.iter().any(|n| same_project(&m.project, n)))
            .filter(|m| !into_names.iter().any(|n| same_project(&m.project, n)))
            .collect();

        let mut report = MergeReport {
            dry_run: req.dry_run,
            facts_moved: from_facts.len(),
            kin_moved,
            episodes_moved,
            project_meta_merged: absorbed_metas.iter().map(|m| m.project.clone()).collect(),
            ..Default::default()
        };

        if req.dry_run {
            // Perkiraan fakta kembar: gabungan fakta kedua entitas dengan `from` diganti `into`.
            let mut all = self.store.facts_for_entity(into_id).await?;
            for mut f in from_facts {
                if f.entity_id == from_id {
                    f.entity_id = into_id.to_string();
                }
                if f.object_entity.as_deref() == Some(from_id) {
                    f.object_entity = Some(into_id.to_string());
                }
                if !all.iter().any(|x| x.id == f.id) {
                    all.push(f);
                }
            }
            report.facts_deduped = duplicate_groups(&all).iter().map(|g| g.len() - 1).sum();
            report.from = Some(from);
            report.into = Some(into);
            return Ok(report);
        }

        // 1. Merge inti: alias, episode, fakta, kekerabatan (dengan updated_at baru).
        self.merge_entities(from_id, into_id).await?;

        // 2. Nama kanonik: nama lama masuk alias.
        let mut into = self.store.get_entity(into_id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {into_id} hilang")))?;
        if let Some(c) = canonical
            && c != into.name
        {
            let old = std::mem::replace(&mut into.name, c.to_string());
            into.aliases.retain(|a| a != c);
            push_unique(&mut into.aliases, &old);
            let emb = self.embedder.embed_one(&crate::resolve::entity_embed_text(&into)).await.ok();
            self.store.put_entity(&into, emb.as_deref()).await?;
        }

        // 3. Fakta kembar setelah merge: simpan yang paling lama dikenal, serap sisanya.
        let facts = self.store.facts_for_entity(into_id).await?;
        for group in duplicate_groups(&facts) {
            let mut group: Vec<Fact> = group.into_iter().cloned().collect();
            group.sort_by(|a, b| a.observed_at.cmp(&b.observed_at).then(a.id.cmp(&b.id)));
            let mut keep = group.remove(0);
            for mut dup in group {
                for ev in &dup.evidence {
                    if !keep.evidence.iter().any(|x| x.episode_id == ev.episode_id && x.quote == ev.quote) {
                        keep.evidence.push(ev.clone());
                    }
                }
                keep.confidence = keep.confidence.max(dup.confidence);
                if let Some(df) = &dup.valid_from
                    && keep.valid_from.as_ref().is_none_or(|kf| df < kf)
                {
                    keep.valid_from = Some(df.clone());
                }
                dup.status = FactStatus::Rejected;
                dup.superseded_by = Some(keep.id.clone());
                self.store.put_fact(&dup).await?;
                report.facts_deduped += 1;
            }
            self.store.put_fact(&keep).await?;
        }

        // 4. Metadata proyek milik nama-nama `from` digabung ke proyek tujuan.
        if !absorbed_metas.is_empty() {
            let target_name = into.name.clone();
            let prev = self.store.get_project_meta(subject, &target_name).await?;
            let mut tags: Vec<String> = prev.as_ref().map(|p| p.tags.clone()).unwrap_or_default();
            let mut notes = prev.as_ref().map(|p| p.notes.clone()).unwrap_or_default();
            let mut repo = prev.as_ref().and_then(|p| p.repo.clone());
            for m in &absorbed_metas {
                for t in &m.tags {
                    push_unique(&mut tags, t);
                }
                let n = m.notes.trim();
                if !n.is_empty() && !notes.contains(n) {
                    if !notes.trim().is_empty() {
                        notes.push_str("\n\n");
                    }
                    notes.push_str(n);
                }
                if repo.is_none() {
                    repo = m.repo.clone();
                }
            }
            let project = prev.as_ref().map(|p| p.project.clone()).unwrap_or(target_name);
            let merged = ProjectMeta::build(subject, &project, repo.as_deref(), &notes, &tags, prev.as_ref());
            self.store.put_project_meta(&merged).await?;
            for m in &absorbed_metas {
                if m.id != merged.id {
                    self.store.delete_project_meta(&m.id).await?;
                }
            }
        }

        report.from = self.store.get_entity(from_id).await?;
        report.into = self.store.get_entity(into_id).await?;
        Ok(report)
    }
}

/// Kelompok fakta aktif (tidak ditolak) yang kembar: pelaku, predikat, dan objek sama.
fn duplicate_groups(facts: &[Fact]) -> Vec<Vec<&Fact>> {
    let mut by_key: HashMap<(String, String, String, String), Vec<&Fact>> = HashMap::new();
    for f in facts.iter().filter(|f| f.status != FactStatus::Rejected) {
        by_key.entry(fact_key(f)).or_default().push(f);
    }
    let mut groups: Vec<Vec<&Fact>> = by_key.into_values().filter(|g| g.len() > 1).collect();
    groups.sort_by(|a, b| a[0].id.cmp(&b[0].id));
    groups
}
