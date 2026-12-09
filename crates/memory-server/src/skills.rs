//! Pemasangan Agent Skills bawaan engram (`agent-skills/skills/*/SKILL.md`) ke folder skill
//! pengguna. Isi skill ditanam saat kompilasi.
//!
//! Engram hanya menyentuh berkas miliknya: tiap skill yang dipasang disertai berkas
//! `.engram-hash` berisi sidik isi yang ditulis. Berkas yang isinya sudah tidak cocok
//! dengan sidik itu dianggap diubah tangan dan tidak ditimpa atau dihapus tanpa `force`.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::install::Dirs;

/// Skill bawaan: (nama folder, isi `SKILL.md`).
pub const BUNDLED: &[(&str, &str)] = &[
    ("engram-recall", include_str!("../../../agent-skills/skills/engram-recall/SKILL.md")),
    ("engram-distill", include_str!("../../../agent-skills/skills/engram-distill/SKILL.md")),
    ("engram-promote", include_str!("../../../agent-skills/skills/engram-promote/SKILL.md")),
    ("engram-handoff", include_str!("../../../agent-skills/skills/engram-handoff/SKILL.md")),
];

const HASH_FILE: &str = ".engram-hash";

/// Sidik isi (FNV-1a 64-bit): cukup untuk mengenali "berkas ini masih yang engram tulis".
fn fingerprint(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillState {
    /// Belum terpasang.
    Missing,
    /// Terpasang dan sama dengan versi bawaan.
    Installed,
    /// Terpasang oleh engram versi lain, belum diubah tangan.
    Outdated,
    /// Isinya diubah tangan, atau berkas itu bukan tulisan engram.
    Modified,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillStatus {
    pub name: String,
    pub dir: String,
    pub path: String,
    pub state: SkillState,
    /// Apa yang dilakukan perintah terakhir: `written` | `removed` | `skipped` | `` (status saja).
    #[serde(default)]
    pub action: String,
}

/// Folder skill tujuan: `~/.agents/skills` selalu; `~/.claude/skills` bila Claude Code
/// dipakai di komputer ini (`~/.claude` ada).
pub fn default_dirs(dirs: &Dirs) -> Vec<PathBuf> {
    let mut out = vec![dirs.home.join(".agents").join("skills")];
    if dirs.home.join(".claude").is_dir() {
        out.push(dirs.home.join(".claude").join("skills"));
    }
    out
}

fn state_of(skill_dir: &Path, body: &str) -> SkillState {
    let Ok(current) = std::fs::read_to_string(skill_dir.join("SKILL.md")) else { return SkillState::Missing };
    if current == body {
        return SkillState::Installed;
    }
    match std::fs::read_to_string(skill_dir.join(HASH_FILE)) {
        Ok(h) if h.trim() == fingerprint(&current) => SkillState::Outdated,
        _ => SkillState::Modified,
    }
}

fn entry(dir: &Path, name: &str, state: SkillState, action: &str) -> SkillStatus {
    SkillStatus {
        name: name.to_string(),
        dir: dir.display().to_string(),
        path: dir.join(name).join("SKILL.md").display().to_string(),
        state,
        action: action.to_string(),
    }
}

pub fn status(targets: &[PathBuf]) -> Vec<SkillStatus> {
    targets.iter().flat_map(|d| BUNDLED.iter().map(move |(name, body)| entry(d, name, state_of(&d.join(name), body), ""))).collect()
}

/// Pasang atau perbarui. Berkas yang diubah tangan dilewati kecuali `force`.
pub fn install(targets: &[PathBuf], force: bool) -> std::io::Result<Vec<SkillStatus>> {
    let mut out = Vec::new();
    for d in targets {
        for (name, body) in BUNDLED {
            let skill_dir = d.join(name);
            let state = state_of(&skill_dir, body);
            if state == SkillState::Modified && !force {
                out.push(entry(d, name, state, "skipped"));
                continue;
            }
            std::fs::create_dir_all(&skill_dir)?;
            if state != SkillState::Installed {
                std::fs::write(skill_dir.join("SKILL.md"), body)?;
            }
            std::fs::write(skill_dir.join(HASH_FILE), fingerprint(body))?;
            out.push(entry(d, name, SkillState::Installed, if state == SkillState::Installed { "" } else { "written" }));
        }
    }
    Ok(out)
}

/// Hapus skill yang ditulis engram. Berkas yang diubah tangan dilewati kecuali `force`.
/// Folder skill hanya dihapus bila sudah kosong.
pub fn uninstall(targets: &[PathBuf], force: bool) -> std::io::Result<Vec<SkillStatus>> {
    let mut out = Vec::new();
    for d in targets {
        for (name, body) in BUNDLED {
            let skill_dir = d.join(name);
            let state = state_of(&skill_dir, body);
            match state {
                SkillState::Missing => out.push(entry(d, name, state, "")),
                SkillState::Modified if !force => out.push(entry(d, name, state, "skipped")),
                _ => {
                    std::fs::remove_file(skill_dir.join("SKILL.md"))?;
                    let _ = std::fs::remove_file(skill_dir.join(HASH_FILE));
                    // Gagal bila folder masih berisi berkas lain milik pengguna: biarkan.
                    let _ = std::fs::remove_dir(&skill_dir);
                    out.push(entry(d, name, SkillState::Missing, "removed"));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_skills_have_valid_frontmatter() {
        for (name, body) in BUNDLED {
            assert!(body.starts_with("---\n"), "{name}: frontmatter");
            let fm = body[4..].split("\n---\n").next().unwrap();
            assert!(fm.contains(&format!("name: {name}\n")), "{name}: nama harus sama dengan folder");
            let desc = fm.lines().find_map(|l| l.strip_prefix("description: ")).unwrap_or("");
            assert!(desc.len() > 40 && desc.len() <= 1024, "{name}: panjang deskripsi");
            assert!(desc.contains("Use "), "{name}: deskripsi harus menyebut kapan dipakai");
            assert!(body.is_ascii(), "{name}: skill ditulis dalam ASCII");
        }
    }

    #[test]
    fn install_update_and_uninstall_respect_hand_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let targets = vec![tmp.path().join("skills")];
        assert!(status(&targets).iter().all(|s| s.state == SkillState::Missing));

        let r = install(&targets, false).unwrap();
        assert!(r.iter().all(|s| s.state == SkillState::Installed && s.action == "written"));
        // Idempoten.
        assert!(install(&targets, false).unwrap().iter().all(|s| s.action.is_empty()));

        let recall = targets[0].join("engram-recall");
        // Versi lama tulisan engram (sidik cocok) -> diperbarui.
        std::fs::write(recall.join("SKILL.md"), "versi lama").unwrap();
        std::fs::write(recall.join(HASH_FILE), fingerprint("versi lama")).unwrap();
        assert_eq!(state_of(&recall, BUNDLED[0].1), SkillState::Outdated);
        install(&targets, false).unwrap();
        assert_eq!(state_of(&recall, BUNDLED[0].1), SkillState::Installed);

        // Diubah tangan -> tidak ditimpa, tidak dihapus.
        std::fs::write(recall.join("SKILL.md"), "catatan saya sendiri").unwrap();
        let r = install(&targets, false).unwrap();
        assert_eq!(r.iter().find(|s| s.name == "engram-recall").unwrap().action, "skipped");
        let r = uninstall(&targets, false).unwrap();
        assert_eq!(r.iter().find(|s| s.name == "engram-recall").unwrap().action, "skipped");
        assert_eq!(std::fs::read_to_string(recall.join("SKILL.md")).unwrap(), "catatan saya sendiri");
        assert!(!targets[0].join("engram-distill").exists());

        // `force` menghapusnya juga.
        uninstall(&targets, true).unwrap();
        assert!(!recall.exists());
    }
}
