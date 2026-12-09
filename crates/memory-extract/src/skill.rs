//! Promosi pelajaran aktif menjadi Agent Skill proyek: `<akar>/.agents/skills/<slug>/SKILL.md`.
//!
//! Berkas itu biasanya di-commit dan dibaca semua agent yang membuka repo, jadi syaratnya
//! lebih ketat daripada pelajaran di memori: harus `active`, harus menyebut kapan berlaku
//! (deskripsi skill menentukan kapan harness memuatnya), dan tidak boleh memuat rahasia.

use std::path::Path;

use memory_core::config::PrivacyConfig;
use memory_core::model::Lesson;
use memory_core::privacy;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::curate::LessonEdit;
use crate::{ExtractError, Pipeline, Result};

/// Folder skill proyek (standar Agent Skills) dan salinannya untuk Claude Code.
pub const SKILLS_DIR: &str = ".agents/skills";
pub const CLAUDE_SKILLS_DIR: &str = ".claude/skills";
/// Batas panjang `description` di frontmatter skill.
const DESCRIPTION_MAX: usize = 1024;
const EVIDENCE_MAX: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillDraft {
    pub lesson_id: String,
    pub slug: String,
    /// Path relatif terhadap akar proyek.
    pub rel_path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PromoteOutcome {
    #[serde(flatten)]
    pub draft: SkillDraft,
    /// Berkas yang ditulis (path absolut); kosong pada pratinjau.
    pub written: Vec<String>,
}

/// Skalar YAML satu baris berkutip ganda.
fn yaml_str(s: &str) -> String {
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("\"{}\"", one_line.replace('\\', "\\\\").replace('"', "\\\""))
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}...", s.chars().take(max.saturating_sub(3)).collect::<String>()) }
}

/// Susun isi `SKILL.md` (fungsi murni, deterministik). `Err` menjelaskan syarat yang gagal.
pub fn render_skill(l: &Lesson, privacy_cfg: &PrivacyConfig) -> std::result::Result<SkillDraft, String> {
    if l.status != "active" {
        return Err(format!("hanya pelajaran aktif yang bisa dijadikan skill (status sekarang: {}); setujui dulu kandidatnya", l.status));
    }
    let applicability = l.applicability.trim();
    if applicability.is_empty() {
        return Err("`applicability` kosong: deskripsi skill harus menyebut pemicunya (perintah, path, atau pesan galat). Isi dulu lewat sunting pelajaran".into());
    }
    let quotes: Vec<&str> = l.evidence.iter().map(|e| e.quote.trim()).filter(|q| !q.is_empty()).take(EVIDENCE_MAX).collect();
    // Berkas ini di-commit: periksa rahasia walau redaksi dimatikan di konfigurasi.
    let strict = PrivacyConfig { redact: true, ..privacy_cfg.clone() };
    let (_, hits) =
        privacy::redact(&format!("{}\n{}\n{applicability}\n{}\n{}", l.title, l.detail, l.tags.join(" "), quotes.join("\n")), &strict);
    if hits > 0 {
        return Err(format!("isi pelajaran memuat {hits} rahasia (token/kredensial); berkas skill akan di-commit, hapus dulu nilainya"));
    }
    let slug = l.skill_slug();
    let title = l.title.trim().trim_end_matches('.');
    let description = clip(&format!("{title}. Gunakan saat: {applicability}"), DESCRIPTION_MAX);
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("name: {slug}\n"));
    out.push_str(&format!("description: {}\n", yaml_str(&description)));
    out.push_str("metadata:\n");
    out.push_str(&format!("  engram_lesson_id: {}\n", yaml_str(&l.id)));
    out.push_str(&format!("  engram_kind: {}\n", l.kind.as_str()));
    if !l.tags.is_empty() {
        out.push_str(&format!("  engram_tags: [{}]\n", l.tags.iter().map(|t| yaml_str(t)).collect::<Vec<_>>().join(", ")));
    }
    if let Some(s) = l.source_session.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("  engram_source_session: {}\n", yaml_str(s)));
    }
    out.push_str("---\n\n");
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!("**Kapan berlaku:** {applicability}\n\n"));
    out.push_str(l.detail.trim());
    out.push('\n');
    if !quotes.is_empty() {
        out.push_str("\n## Bukti\n\n");
        for q in quotes {
            out.push_str(&format!("- {}\n", clip(&q.split_whitespace().collect::<Vec<_>>().join(" "), 300)));
        }
    }
    Ok(SkillDraft { lesson_id: l.id.clone(), rel_path: format!("{SKILLS_DIR}/{slug}/SKILL.md"), slug, content: out })
}

impl Pipeline {
    /// Pratinjau skill sebuah pelajaran, tanpa menulis apa pun.
    pub async fn lesson_skill(&self, subject: &str, id: &str) -> Result<SkillDraft> {
        let l = self
            .store
            .get_lesson(id)
            .await?
            .filter(|l| l.subject == subject)
            .ok_or_else(|| ExtractError::Invalid(format!("pelajaran {id} tidak ada")))?;
        render_skill(&l, &self.cfg.privacy).map_err(ExtractError::Invalid)
    }

    /// Tulis skill ke `<root>/.agents/skills/<slug>/SKILL.md` (dan salinannya ke
    /// `.claude/skills/` bila `claude_copy`), lalu catat path-nya di pelajaran. Menolak
    /// menimpa berkas yang ada kecuali `force`.
    pub async fn promote_lesson(&self, subject: &str, id: &str, root: &Path, force: bool, claude_copy: bool) -> Result<PromoteOutcome> {
        let draft = self.lesson_skill(subject, id).await?;
        if !root.is_dir() {
            return Err(ExtractError::Invalid(format!("akar proyek bukan folder: {}", root.display())));
        }
        let mut targets = vec![root.join(&draft.rel_path)];
        if claude_copy {
            targets.push(root.join(CLAUDE_SKILLS_DIR).join(&draft.slug).join("SKILL.md"));
        }
        if !force && let Some(p) = targets.iter().find(|p| p.exists()) {
            return Err(ExtractError::Invalid(format!("{} sudah ada; pakai force untuk menimpa", p.display())));
        }
        let mut written = Vec::new();
        for p in &targets {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(p, &draft.content)?;
            written.push(p.display().to_string());
        }
        let edit = LessonEdit { action: Some("set_skill".into()), skill_path: Some(draft.rel_path.clone()), ..Default::default() };
        self.curate_lesson(subject, id, &edit).await?;
        Ok(PromoteOutcome { draft, written })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::model::{Evidence, LessonKind};

    fn lesson() -> Lesson {
        Lesson {
            id: "lesson:abc".into(),
            subject: "budi".into(),
            project: Some("app".into()),
            kind: LessonKind::Pitfall,
            title: "Jalankan cargo check tanpa memory-desktop.".into(),
            title_key: Lesson::title_key_of("Jalankan cargo check tanpa memory-desktop."),
            detail: "Build desktop butuh ruang disk besar.\nPakai `--exclude memory-desktop`.".into(),
            applicability: "saat menjalankan `cargo check` di repo ini".into(),
            tags: vec!["cargo".into(), "disk".into()],
            source_session: Some("sess-1".into()),
            evidence: vec![Evidence { episode_id: "ep:1".into(), quote: "No space left on device".into() }],
            ..Default::default()
        }
    }

    #[test]
    fn render_is_deterministic() {
        let d = render_skill(&lesson(), &PrivacyConfig::default()).unwrap();
        assert_eq!(d.slug, "jalankan-cargo-check-tanpa-memory-desktop");
        assert_eq!(d.rel_path, ".agents/skills/jalankan-cargo-check-tanpa-memory-desktop/SKILL.md");
        let expected = "---\nname: jalankan-cargo-check-tanpa-memory-desktop\ndescription: \"Jalankan cargo check tanpa memory-desktop. Gunakan saat: saat menjalankan `cargo check` di repo ini\"\nmetadata:\n  engram_lesson_id: \"lesson:abc\"\n  engram_kind: pitfall\n  engram_tags: [\"cargo\", \"disk\"]\n  engram_source_session: \"sess-1\"\n---\n\n# Jalankan cargo check tanpa memory-desktop\n\n**Kapan berlaku:** saat menjalankan `cargo check` di repo ini\n\nBuild desktop butuh ruang disk besar.\nPakai `--exclude memory-desktop`.\n\n## Bukti\n\n- No space left on device\n";
        assert_eq!(d.content, expected);
        assert_eq!(d, render_skill(&lesson(), &PrivacyConfig::default()).unwrap());
    }

    #[test]
    fn refuses_unfit_lessons() {
        let cfg = PrivacyConfig::default();
        let mut l = lesson();
        l.status = "candidate".into();
        assert!(render_skill(&l, &cfg).unwrap_err().contains("aktif"));
        let mut l = lesson();
        l.applicability = "  ".into();
        assert!(render_skill(&l, &cfg).unwrap_err().contains("applicability"));
        let mut l = lesson();
        l.detail = "pakai token ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD untuk push".into();
        assert!(render_skill(&l, &cfg).unwrap_err().contains("rahasia"));
    }

    #[test]
    fn yaml_scalar_is_escaped() {
        assert_eq!(yaml_str("a \"b\"\n c\\d"), "\"a \\\"b\\\" c\\\\d\"");
    }
}
