//! Atribusi proyek dari folder kerja: nama proyek diambil dari akar repositori
//! git (bukan sekadar basename `cwd`), dan worktree git dipetakan ke repo
//! induknya sebagai alias sehingga memori dari semua worktree menyatu.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectId {
    /// Nama proyek kanonik (basename akar repo, atau repo induk bila worktree).
    pub name: String,
    /// Akar proyek (folder yang memuat `.git`, atau `cwd` bila bukan repo).
    pub root: PathBuf,
    /// Nama worktree bila `cwd` ada di worktree terpisah; dipakai sebagai alias.
    pub worktree: Option<String>,
    /// Ditemukan lewat `.git` (bukan tebakan dari nama folder).
    pub from_git: bool,
    /// [`root_key_of`] akar repo utama (worktree memakai akar repo induknya). Hanya lokal:
    /// membedakan dua repo bernama sama, tidak pernah dikirim ke hub.
    pub root_key: String,
}

fn is_ignored_dir(p: &Path) -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if p.parent().is_none() {
        return true;
    }
    if let Some(h) = &home
        && (p == h
            || p == h.join(".gemini")
            || p == h.join(".gemini").join("config")
            || p == h.join(".claude")
            || p == h.join(".codex")
            || p == h.join(".cursor"))
    {
        return true;
    }
    false
}

fn basename(p: &Path) -> Option<String> {
    let n = p.file_name()?.to_string_lossy().trim().to_string();
    if n.is_empty() || n.starts_with('.') { None } else { Some(n) }
}

/// Baca `gitdir: <path>` dari berkas `.git` (worktree/submodule).
fn gitdir_of(file: &Path) -> Option<PathBuf> {
    let s = std::fs::read_to_string(file).ok()?;
    let line = s.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim();
    let p = PathBuf::from(line);
    Some(if p.is_relative() { file.parent()?.join(p) } else { p })
}

/// Folder sementara OS (`/tmp`, `/private/tmp`, `/var/folders`, `$TMPDIR`): bukan proyek.
fn temp_root_of(p: &Path) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = ["/tmp", "/private/tmp", "/var/folders", "/private/var/folders", "/var/tmp", "/private/var/tmp"]
        .iter()
        .map(PathBuf::from)
        .collect();
    if let Some(t) = std::env::var_os("TMPDIR").map(PathBuf::from).filter(|t| t.is_absolute() && t.components().count() > 2) {
        roots.push(t);
    }
    roots.into_iter().find(|r| p.starts_with(r))
}

/// Nama folder versi Claude Code: setiap karakter non-alfanumerik menjadi `-`.
fn claude_encode(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Uraikan nama folder proyek Claude Code (`-Users-budi-Documents-PROJECT-LLM-MEMORY`) kembali
/// menjadi path yang ada di disk. Tanda `-` ambigu (pemisah path atau bagian nama), jadi
/// setiap langkah mencocokkan isi folder yang benar-benar ada, utamakan nama terpanjang.
pub fn decode_claude_project_dir(encoded: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, rest: &str, depth: usize) -> Option<PathBuf> {
        if rest.is_empty() {
            return Some(dir.to_path_buf());
        }
        if depth > 24 {
            return None;
        }
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        for n in names {
            let enc = claude_encode(&n);
            if enc.is_empty() {
                continue;
            }
            let next = if rest == enc { Some("") } else { rest.strip_prefix(&enc).and_then(|r| r.strip_prefix('-')) };
            if let Some(r) = next
                && let Some(found) = walk(&dir.join(&n), r, depth + 1)
            {
                return Some(found);
            }
        }
        None
    }
    let rest = encoded.strip_prefix('-')?;
    if rest.is_empty() {
        return None;
    }
    walk(Path::new("/"), rest, 0)
}

/// Path di dalam scratchpad Claude Code (`<tmp>/claude-<uid>/<proyek-terenkode>/<sesi>/...`):
/// kembalikan folder proyek asli yang dienkode di path itu.
fn claude_scratch_origin(p: &Path, temp_root: &Path) -> Option<PathBuf> {
    let rel = p.strip_prefix(temp_root).ok()?;
    let mut comps = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string());
    let mut first = comps.next()?;
    // `/var/folders/xx/yyyy/T/claude-501/...`: lewati segmen acak sampai `claude-*`.
    for _ in 0..4 {
        if first.starts_with("claude") {
            break;
        }
        first = comps.next()?;
    }
    if !first.starts_with("claude") {
        return None;
    }
    let encoded = comps.next()?;
    decode_claude_project_dir(&encoded).filter(|d| temp_root_of(d).is_none())
}

/// Deteksi proyek dari `cwd`. `None` bila `cwd` adalah home, root, folder konfigurasi agent,
/// atau folder sementara OS. Scratchpad Claude Code dipetakan ke proyek asal sesinya.
pub fn detect_project(cwd: &Path) -> Option<ProjectId> {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    if let Some(tr) = temp_root_of(&cwd) {
        let origin = claude_scratch_origin(&cwd, &tr)?;
        return detect_project(&origin);
    }
    let mut dir: Option<&Path> = Some(cwd.as_path());
    while let Some(d) = dir {
        if is_ignored_dir(d) {
            break;
        }
        let git = d.join(".git");
        if git.is_dir() {
            return basename(d).map(|name| ProjectId {
                name,
                root_key: root_key_of(d),
                root: d.to_path_buf(),
                worktree: None,
                from_git: true,
            });
        }
        if git.is_file() {
            // Worktree: gitdir menunjuk ke <repo>/.git/worktrees/<nama>.
            if let Some(gd) = gitdir_of(&git) {
                let s = gd.to_string_lossy().replace('\\', "/");
                if let Some(i) = s.find("/.git/worktrees/") {
                    let parent = PathBuf::from(&s[..i]);
                    if let Some(name) = basename(&parent) {
                        return Some(ProjectId {
                            name,
                            root_key: root_key_of(&parent),
                            root: d.to_path_buf(),
                            worktree: basename(d),
                            from_git: true,
                        });
                    }
                }
                // Submodule (`.git/modules/<nama>`): perlakukan folder ini sebagai proyek sendiri.
            }
            return basename(d).map(|name| ProjectId {
                name,
                root_key: root_key_of(d),
                root: d.to_path_buf(),
                worktree: None,
                from_git: true,
            });
        }
        dir = d.parent();
    }
    if is_ignored_dir(&cwd) {
        return None;
    }
    // Folder tanpa git bernama ID acak (workspace scratch klien, mis. `<hash-32>` atau UUID) bukan proyek:
    // dulu menghasilkan "proyek" seperti e7a31be915e00a13932b69242c425a7d di daftar sesi.
    basename(&cwd).filter(|n| !is_opaque_id(n)).map(|name| ProjectId {
        name,
        root_key: root_key_of(&cwd),
        root: cwd.clone(),
        worktree: None,
        from_git: false,
    })
}

/// Nama berupa ID acak: ≥ 16 karakter heksadesimal (boleh bertanda `-`, seperti UUID).
pub fn is_opaque_id(name: &str) -> bool {
    let hex: String = name.chars().filter(|c| *c != '-').collect();
    hex.len() >= 16 && hex.chars().all(|c| c.is_ascii_hexdigit()) && hex.chars().any(|c| c.is_ascii_digit())
}

/// Kunci akar proyek lokal: path absolut dengan `/`, huruf kecil, `~` untuk HOME, tanpa
/// garis miring di akhir. Stabil walau folder diakses dengan kapitalisasi berbeda (macOS).
pub fn root_key_of(root: &Path) -> String {
    let mut s = root.to_string_lossy().replace('\\', "/");
    if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().replace('\\', "/")).filter(|h| !h.is_empty()) {
        let home = home.trim_end_matches('/');
        if s == home {
            s = "~".into();
        } else if let Some(rest) = s.strip_prefix(&format!("{home}/")) {
            s = format!("~/{rest}");
        }
    }
    let s = s.trim_end_matches('/').to_lowercase();
    if s.is_empty() { "/".into() } else { s }
}

/// Dua URL remote menunjuk repositori yang sama (`git@host:org/repo.git` ≡
/// `https://host/org/repo`)? Dibandingkan lewat [`repo_short_name`] + host.
pub fn same_remote(a: &str, b: &str) -> bool {
    fn host(u: &str) -> String {
        let u = u.trim();
        let rest = u.split_once("://").map(|(_, r)| r).unwrap_or(u);
        let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
        rest.split(['/', ':']).next().unwrap_or("").to_lowercase()
    }
    let (ra, rb) = (repo_short_name(a).to_lowercase(), repo_short_name(b).to_lowercase());
    !ra.is_empty() && ra == rb && host(a) == host(b)
}

/// Nama proyek berkualifikasi `n` segmen terakhir dari akar repo, mis. `ADEMBRO/backend`
/// untuk `~/kerja/ADEMBRO/backend` dengan `n = 2`. `None` bila path tidak cukup dalam.
pub fn qualified_project_name(root: &Path, n: usize) -> Option<String> {
    let segs: Vec<String> = root
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(x) => Some(x.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    (n >= 1 && segs.len() >= n).then(|| segs[segs.len() - n..].join("/"))
}

/// Kunci pembanding nama proyek: huruf kecil, pemisah path disamakan, spasi dibuang.
pub fn project_key(name: &str) -> String {
    name.trim().to_lowercase().replace('\\', "/").replace(' ', "")
}

/// Dua nama proyek merujuk hal yang sama? `BACKEND/api-x` cocok dengan `api-x`.
pub fn same_project(a: &str, b: &str) -> bool {
    let (ka, kb) = (project_key(a), project_key(b));
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    ka == kb || ka.ends_with(&format!("/{kb}")) || kb.ends_with(&format!("/{ka}"))
}

/// Varian nama yang layak dipakai sebagai filter `project IN [...]` di database:
/// nama asli, huruf kecil, dan segmen terakhir setelah `/`.
pub fn project_variants<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let n = n.trim();
        if n.is_empty() {
            continue;
        }
        for v in [n.to_string(), n.to_lowercase(), n.rsplit('/').next().unwrap_or(n).to_string()] {
            if !v.is_empty() && !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// Alias yang layak menjadi nama proyek untuk filter `project IN [...]`.
///
/// Ekstraksi kadang menempelkan alias yang sebenarnya nama berkas (`src/engram.rs`), path
/// absolut (`/Applications/engram.app`), URL/host (`127.0.0.1:7878`), atau frasa deskriptif
/// ("aplikasi desktop di ..."). Alias seperti itu memperluas filter proyek sehingga episode dan
/// pelajaran proyek lain ikut terbawa ke konteks, jadi disaring di sisi baca dan tulis.
pub fn is_project_like_alias(alias: &str) -> bool {
    let a = alias.trim();
    if a.is_empty() || a.chars().count() > 64 {
        return false;
    }
    if a.starts_with('/') || a.starts_with('~') || a.starts_with('.') || a.contains('\\') {
        return false;
    }
    if a.contains("://") || a.contains(':') || a.contains('`') || a.contains('(') || a.contains(')') || a.contains('@') {
        return false;
    }
    if a.split_whitespace().count() > 3 {
        return false;
    }
    // Segmen bertitik = nama berkas (`engram.rs`) atau domain/registry (`ghcr.io/org/repo`).
    !a.split('/').any(|seg| seg.contains('.'))
}

/// Path relatif terhadap akar proyek bila berada di dalamnya; selain itu apa adanya.
pub fn relative_to_root(path: &str, root: Option<&Path>) -> String {
    if let Some(r) = root
        && let Ok(rel) = Path::new(path).strip_prefix(r)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.replace('\\', "/")
}

/// Metadata Git ringan (branch & commit SHA pendek) yang dibaca langsung dari `.git`
/// tanpa membuat proses eksternal (`git`), sehingga aman dan instan (< 0.1 ms) di dalam hook.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitInfo {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
}

fn resolve_git_ref(git_dir: &Path, common_dir: &Path, ref_name: &str) -> Option<String> {
    for base in [git_dir, common_dir] {
        let ref_file = base.join(ref_name);
        if let Ok(s) = std::fs::read_to_string(&ref_file) {
            let sha = s.trim();
            if sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(sha[..sha.len().min(12)].to_ascii_lowercase());
            }
        }
        let packed = base.join("packed-refs");
        if let Ok(s) = std::fs::read_to_string(&packed) {
            for line in s.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                if let Some((sha, r)) = line.split_once(' ')
                    && r.trim() == ref_name
                    && sha.len() >= 7
                    && sha.chars().all(|c| c.is_ascii_hexdigit())
                {
                    return Some(sha[..sha.len().min(12)].to_ascii_lowercase());
                }
            }
        }
    }
    None
}

/// Baca branch aktif dan commit SHA pendek dari `.git` (mendukung repo biasa & git worktree).
pub fn detect_git_info(cwd: &Path) -> Option<GitInfo> {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut dir: Option<&Path> = Some(cwd.as_path());
    while let Some(d) = dir {
        if is_ignored_dir(d) {
            break;
        }
        let git = d.join(".git");
        let (git_dir, common_dir) = if git.is_dir() {
            (git.clone(), git)
        } else if git.is_file() {
            let Some(gd) = gitdir_of(&git) else {
                dir = d.parent();
                continue;
            };
            let common = std::fs::read_to_string(gd.join("commondir"))
                .ok()
                .map(|s| {
                    let p = PathBuf::from(s.trim());
                    if p.is_relative() { gd.join(p) } else { p }
                })
                .or_else(|| gd.parent().and_then(|p| p.parent()).map(Path::to_path_buf))
                .unwrap_or_else(|| gd.clone());
            (gd, common)
        } else {
            dir = d.parent();
            continue;
        };

        let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
        let head = head.trim();
        if let Some(ref_name) = head.strip_prefix("ref:").map(str::trim) {
            let branch = ref_name.strip_prefix("refs/heads/").unwrap_or(ref_name).trim().to_string();
            let commit = resolve_git_ref(&git_dir, &common_dir, ref_name);
            return Some(GitInfo { branch: (!branch.is_empty()).then_some(branch), commit });
        } else if head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(GitInfo { branch: None, commit: Some(head[..head.len().min(12)].to_ascii_lowercase()) });
        }
        return None;
    }
    None
}

/// Apakah `s` berbentuk path berkas, bukan identifier kode. Ekstraksi kadang mengisi
/// daftar berkas dengan simbol (`memory_core::text`, `RecallOut`, nama fungsi tes); simbol
/// seperti itu tidak boleh dilaporkan sebagai "berkas yang sudah tidak ada di disk".
/// Path: tanpa spasi/`::`/kurung, dan berisi `/` atau berakhiran ekstensi (`main.rs`,
/// `Cargo.toml`, `.env`).
pub fn looks_like_path(s: &str) -> bool {
    if s.contains("::") || s.chars().any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '{' | '}' | ',' | '`')) {
        return false;
    }
    if s.contains('/') {
        return true;
    }
    match s.rsplit_once('.') {
        Some((stem, ext)) => {
            !ext.is_empty()
                && ext.len() <= 10
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && (stem.is_empty() || !stem.ends_with('.'))
        }
        None => false,
    }
}

/// Periksa daftar path berkas relatif terhadap akar proyek `root`; kembalikan daftar
/// berkas yang sudah tidak ada di disk (dihapus/dipindah sejak memori direkam).
///
/// Ekstraksi sering mencatat berkas tanpa foldernya (`recall.rs`) atau relatif terhadap
/// subfolder (`memory-extract/src/review.rs`). Path seperti itu tidak dicek di akar saja
/// (dulu `recall.rs` dilaporkan hilang padahal ada di `crates/memory-retrieve/src/`): berkas
/// dianggap masih ada bila ada berkas repo yang path-nya sama atau berakhiran `/<path>`.
pub fn check_stale_files(root: &Path, files: &[String]) -> Vec<String> {
    if !root.is_dir() {
        return vec![];
    }
    let mut index: Option<RepoFiles> = None;
    let mut stale = Vec::new();
    for f in files {
        let f = f.trim().trim_start_matches("./").replace('\\', "/");
        if f.is_empty() || f.starts_with('/') || f.contains("..") || !looks_like_path(&f) {
            continue;
        }
        if root.join(&f).exists() || stale.contains(&f) {
            continue;
        }
        let idx = index.get_or_insert_with(|| RepoFiles::scan(root));
        // Indeks terpotong (repo sangat besar): jangan menuduh berkas hilang tanpa bukti.
        if idx.truncated || idx.contains_suffix(&f) {
            continue;
        }
        stale.push(f);
    }
    stale
}

/// Folder yang tidak pernah berisi berkas sumber yang dirujuk memori.
const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".venv", "venv", "__pycache__", ".next", "dist", "build", ".cache", ".idea"];
/// Batas berkas yang dipindai untuk pencocokan nama berkas.
const MAX_REPO_FILES: usize = 60_000;

/// Daftar path relatif (pemisah `/`) semua berkas repo, tanpa proses eksternal.
struct RepoFiles {
    paths: Vec<String>,
    truncated: bool,
}

impl RepoFiles {
    fn scan(root: &Path) -> Self {
        let mut out = RepoFiles { paths: Vec::new(), truncated: false };
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if ft.is_dir() {
                    if !SKIP_DIRS.contains(&name.as_ref()) {
                        stack.push(entry.path());
                    }
                } else if ft.is_file() {
                    if out.paths.len() >= MAX_REPO_FILES {
                        out.truncated = true;
                        return out;
                    }
                    if let Ok(rel) = entry.path().strip_prefix(root) {
                        out.paths.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
        out
    }

    fn contains_suffix(&self, f: &str) -> bool {
        let tail = format!("/{f}");
        self.paths.iter().any(|p| p == f || p.ends_with(&tail))
    }
}

/// ID record metadata proyek yang deterministik dari (subjek, kunci proyek), sehingga
/// perangkat yang tersinkron menulis ke record yang sama, bukan duplikat.
pub fn project_meta_id(subject: &str, project: &str) -> String {
    // FNV-1a 64-bit dua kali dengan basis berbeda: cukup untuk kunci, bukan kriptografi.
    fn fnv(bytes: &[u8], basis: u64) -> u64 {
        bytes.iter().fold(basis, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
    }
    let input = format!("{}\u{0}{}", subject.trim(), project_key(project));
    format!("pm{:016x}{:016x}", fnv(input.as_bytes(), 0xcbf2_9ce4_8422_2325), fnv(input.as_bytes(), 0x6c62_272e_07bb_0142))
}

/// Target tautan bergaya Obsidian di `text`: `[[Nama]]`, `[[Nama|label]]`, `[[Nama#bagian]]`.
/// Urutan kemunculan dipertahankan, duplikat (kunci proyek sama) dibuang.
pub fn parse_wikilinks(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else { break };
        let inner = &after[..end];
        rest = &after[end + 2..];
        if inner.contains('\n') || inner.contains("[[") {
            continue;
        }
        let target = inner.split(['|', '#']).next().unwrap_or("").trim();
        if target.is_empty() || target.chars().count() > 120 {
            continue;
        }
        if !out.iter().any(|o| project_key(o) == project_key(target)) {
            out.push(target.to_string());
        }
    }
    out
}

/// Tautan `[[...]]` di teks episode: target selain proyek episode itu sendiri, maks. 12.
pub fn episode_links(text: &str, own_project: Option<&str>) -> Vec<String> {
    parse_wikilinks(text).into_iter().filter(|l| own_project.is_none_or(|p| !same_project(l, p))).take(12).collect()
}

/// Normalisasi satu tag: tanpa `#` di depan, spasi menjadi `-`, hanya huruf/angka dan `-_/.`.
pub fn normalize_tag(tag: &str) -> Option<String> {
    let t: String = tag
        .trim()
        .trim_start_matches('#')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
        .collect();
    let t = t.trim_matches(|c| c == '/' || c == '.').to_string();
    (!t.is_empty() && t.chars().count() <= 60).then_some(t)
}

/// Normalisasi daftar tag (juga menerima satu string berisi koma/spasi); duplikat
/// dibandingkan tanpa membedakan huruf besar-kecil.
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in tags {
        for part in raw.split([',', ' ', '\n', '\t']) {
            if let Some(t) = normalize_tag(part)
                && !out.iter().any(|o| o.eq_ignore_ascii_case(&t))
            {
                out.push(t);
            }
        }
    }
    out
}

/// Folder `.git` (atau common dir untuk worktree) dari repo yang memuat `cwd`.
fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut dir: Option<&Path> = Some(cwd.as_path());
    while let Some(d) = dir {
        if is_ignored_dir(d) {
            return None;
        }
        let git = d.join(".git");
        if git.is_dir() {
            return Some(git);
        }
        if git.is_file() {
            let gd = gitdir_of(&git)?;
            let common = std::fs::read_to_string(gd.join("commondir"))
                .ok()
                .map(|s| {
                    let p = PathBuf::from(s.trim());
                    if p.is_relative() { gd.join(p) } else { p }
                })
                .unwrap_or(gd);
            return Some(common);
        }
        dir = d.parent();
    }
    None
}

/// Versi proyek dari manifest di akar repo: `Cargo.toml` (`[package]` atau `[workspace.package]`),
/// `package.json`, atau `pyproject.toml` (`[project]`/`[tool.poetry]`). Tanpa proses eksternal.
pub fn detect_manifest_version(root: &Path) -> Option<String> {
    let read_toml = |name: &str| -> Option<toml::Value> { toml::from_str(&std::fs::read_to_string(root.join(name)).ok()?).ok() };
    let str_at = |v: &toml::Value, path: &[&str]| -> Option<String> {
        let mut cur = v;
        for k in path {
            cur = cur.get(k)?;
        }
        cur.as_str().map(str::to_string)
    };
    if let Some(v) = read_toml("Cargo.toml")
        && let Some(ver) = str_at(&v, &["workspace", "package", "version"]).or_else(|| str_at(&v, &["package", "version"]))
    {
        return Some(ver);
    }
    if let Ok(txt) = std::fs::read_to_string(root.join("package.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt)
        && let Some(ver) = v.get("version").and_then(|x| x.as_str())
    {
        return Some(ver.to_string());
    }
    let v = read_toml("pyproject.toml")?;
    str_at(&v, &["project", "version"]).or_else(|| str_at(&v, &["tool", "poetry", "version"]))
}

/// Jumlah berkas berubah/belum dilacak di working tree (`git status --porcelain`), atau `None`
/// bila git tidak tersedia. Dibatasi 2 detik agar konteks proyek tidak tertahan.
pub fn git_dirty_count(root: &Path) -> Option<usize> {
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Baca stdout di thread terpisah: keluaran besar memenuhi pipe dan menahan proses git.
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut out).ok().map(|_| out)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(15)),
        }
    }
    let out = reader.join().ok()??;
    Some(out.lines().filter(|l| !l.trim().is_empty()).count())
}

/// URL remote git (`origin` bila ada, selain itu remote pertama) dibaca langsung dari
/// `.git/config` tanpa proses eksternal. Kredensial di URL (`user:token@`) dibuang.
pub fn detect_git_remote(cwd: &Path) -> Option<String> {
    let cfg = std::fs::read_to_string(git_common_dir(cwd)?.join("config")).ok()?;
    let mut current: Option<String> = None;
    let mut first: Option<String> = None;
    for line in cfg.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            current =
                l.strip_prefix("[remote").and_then(|r| r.trim().strip_prefix('"')).and_then(|r| r.split('"').next()).map(str::to_string);
            continue;
        }
        let Some(name) = &current else { continue };
        if let Some((k, v)) = l.split_once('=')
            && k.trim() == "url"
        {
            let url = strip_url_credentials(v.trim());
            if url.is_empty() {
                continue;
            }
            if name == "origin" {
                return Some(url);
            }
            first.get_or_insert(url);
        }
    }
    first
}

fn strip_url_credentials(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://")
        && let Some((auth, host)) = rest.split_once('@')
        && !auth.contains('/')
    {
        return format!("{scheme}://{host}");
    }
    url.to_string()
}

/// Nama repositori ringkas dari URL remote: `git@github.com:org/repo.git` dan
/// `https://github.com/org/repo` menjadi `org/repo`.
pub fn repo_short_name(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    let path = if let Some((_, rest)) = u.split_once("://") {
        rest.split_once('/').map(|(_, p)| p).unwrap_or(rest)
    } else if let Some((_, p)) = u.split_once(':').filter(|(h, _)| h.contains('@') || h.contains('.')) {
        p
    } else {
        u
    };
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.len() {
        0 => u.to_string(),
        1 => segs[0].to_string(),
        n => format!("{}/{}", segs[n - 2], segs[n - 1]),
    }
}

/// URL halaman web repositori (https) dari URL remote, bila bisa diturunkan.
pub fn repo_web_url(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    if let Some(rest) = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")) {
        return Some(format!("https://{rest}"));
    }
    if let Some(rest) = u.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map(|(_, h)| h).unwrap_or(rest);
        let (host, path) = rest.split_once('/')?;
        let host = host.split(':').next().unwrap_or(host);
        return Some(format!("https://{host}/{path}"));
    }
    if let Some((left, path)) = u.split_once(':')
        && !left.contains('/')
    {
        let host = left.split_once('@').map(|(_, h)| h).unwrap_or(left);
        if host.contains('.') && !path.starts_with('/') {
            return Some(format!("https://{host}/{path}"));
        }
    }
    // Bentuk `github.com/org/repo` tanpa skema.
    let first = u.split('/').next().unwrap_or("");
    (first.contains('.') && u.matches('/').count() >= 2 && !u.contains(' ')).then(|| format!("https://{u}"))
}

/// Remote git proyek `name` dari daftar folder kerja sesi (`cwd`): folder pertama yang
/// terdeteksi sebagai repo bernama sama dan punya remote.
pub fn remote_for_project<'a>(name: &str, cwds: impl IntoIterator<Item = &'a str>) -> Option<String> {
    cwds.into_iter()
        .filter_map(|c| detect_project(Path::new(c)).filter(|p| p.from_git && same_project(&p.name, name)).map(|p| p.root))
        .find_map(|root| detect_git_remote(&root))
}

/// Grup proyek (mis. `VOLTUNES`): semua proyek yang berbagi tag grup yang sama.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ProjectGroup {
    /// Tag grup (tanpa `#`) yang menyatukan proyek-proyek ini.
    pub tags: Vec<String>,
    /// Nama proyek anggota lain (tanpa proyek yang ditanyakan), urut nama.
    pub members: Vec<String>,
    /// Proyek yang ditanyakan adalah proyek payung grup (namanya sama dengan tag).
    pub is_umbrella: bool,
    /// Calon proyek payung (nama = tag pertama) bila yang ditanyakan bukan payung;
    /// pemanggil memeriksa apakah proyek itu benar-benar punya memori.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub umbrella: Option<String>,
}

fn tag_key(t: &str) -> String {
    project_key(t.trim().trim_start_matches('#'))
}

/// Tentukan grup untuk proyek `proj` dari metadata semua proyek subjek.
///
/// Urutan sumber tag: (1) tag di metadata proyek itu, (2) nama proyek sama dengan
/// tag yang dipakai proyek lain (proyek payung, mis. `VOLTUNES`), (3) segmen awal
/// nama `GRUP/repo`, (4) nama folder induk di path kerja `cwds` (mis.
/// `.../VOLTUNES/BACKEND/api-x`) yang cocok dengan tag yang sudah ada.
/// Anggota = semua proyek lain yang memiliki salah satu tag itu.
pub fn resolve_group<'a>(metas: &[crate::ProjectMeta], proj: &str, cwds: impl IntoIterator<Item = &'a str>) -> Option<ProjectGroup> {
    let proj = proj.trim();
    if proj.is_empty() {
        return None;
    }
    let pk = project_key(proj);
    let own = metas.iter().find(|m| project_key(&m.project) == pk).or_else(|| metas.iter().find(|m| same_project(&m.project, proj)));
    let known: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for m in metas {
            for t in &m.tags {
                if !v.iter().any(|x| tag_key(x) == tag_key(t)) {
                    v.push(t.clone());
                }
            }
        }
        v
    };
    let find_known = |cand: &str| known.iter().find(|t| tag_key(t) == tag_key(cand)).cloned();

    let mut tags: Vec<String> = own.map(|m| m.tags.clone()).unwrap_or_default();
    let mut is_umbrella = false;
    if let Some(t) = find_known(proj) {
        is_umbrella = true;
        if !tags.iter().any(|x| tag_key(x) == tag_key(&t)) {
            tags.push(t);
        }
    }
    if tags.is_empty()
        && let Some((head, _)) = proj.split_once('/')
        && let Some(t) = find_known(head)
    {
        tags.push(t);
    }
    if tags.is_empty() {
        'outer: for c in cwds {
            let mut dir = Path::new(c).parent();
            while let Some(d) = dir {
                if is_ignored_dir(d) {
                    break;
                }
                if let Some(t) = basename(d).and_then(|n| find_known(&n)) {
                    tags.push(t);
                    break 'outer;
                }
                dir = d.parent();
            }
        }
    }
    if tags.is_empty() {
        return None;
    }
    let keys: Vec<String> = tags.iter().map(|t| tag_key(t)).collect();
    let mut members: Vec<String> = metas
        .iter()
        .filter(|m| !same_project(&m.project, proj))
        .filter(|m| m.tags.iter().any(|t| keys.contains(&tag_key(t))) || keys.contains(&project_key(&m.project)))
        .map(|m| m.project.clone())
        .collect();
    members.sort_by_key(|m| m.to_lowercase());
    members.dedup();
    let umbrella = if is_umbrella { None } else { tags.first().cloned() };
    members.retain(|m| umbrella.as_deref().is_none_or(|u| !same_project(m, u)));
    Some(ProjectGroup { tags, members, is_umbrella, umbrella })
}

#[cfg(test)]
mod tests {

    fn gm(p: &str, tags: &[&str]) -> crate::ProjectMeta {
        crate::ProjectMeta::build("s", p, None, "", &tags.iter().map(|t| t.to_string()).collect::<Vec<_>>(), None)
    }

    #[test]
    fn stale_check_ignores_code_identifiers() {
        use super::*;
        for p in ["src/main.rs", "Cargo.toml", "crates/a/b.rs", ".env", "README.md"] {
            assert!(looks_like_path(p), "{p}");
        }
        for s in ["memory_core::text", "RecallOut", "mcp_recall_output_stays_bounded_with_many_dispositions", "fn foo()", "Vec<String>", ""]
        {
            assert!(!looks_like_path(s), "{s}");
        }
        let dir = std::env::temp_dir().join(format!("engram-stale-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/text.rs"), "").unwrap();
        let files: Vec<String> = ["src/text.rs", "src/gone.rs", "memory_core::text", "RecallOut"].iter().map(|s| s.to_string()).collect();
        assert_eq!(check_stale_files(&dir, &files), vec!["src/gone.rs".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_check_finds_bare_and_subfolder_relative_names() {
        use super::*;
        // Kasus nyata ENGRAM: memori mencatat "recall.rs" dan "memory-extract/src/review.rs",
        // berkasnya ada di crates/...; dulu dilaporkan "sudah tidak ada di disk".
        let dir = std::env::temp_dir().join(format!("engram-stale-bare-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("crates/memory-retrieve/src")).unwrap();
        std::fs::create_dir_all(dir.join("crates/memory-extract/src")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("crates/memory-retrieve/src/recall.rs"), "").unwrap();
        std::fs::write(dir.join("crates/memory-extract/src/review.rs"), "").unwrap();
        std::fs::write(dir.join("target/debug/only_in_target.rs"), "").unwrap();
        let files: Vec<String> = [
            "recall.rs",
            "memory-extract/src/review.rs",
            "./crates/memory-retrieve/src/recall.rs",
            "gone.rs",
            "only_in_target.rs",
            "call.rs",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // "call.rs" tidak boleh cocok dengan ".../recall.rs" (harus batas folder); target/ diabaikan.
        assert_eq!(check_stale_files(&dir, &files), vec!["gone.rs".to_string(), "only_in_target.rs".to_string(), "call.rs".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_key_and_remote_and_qualified_name() {
        use super::*;
        assert_eq!(root_key_of(Path::new("/srv/Kerja/ADEMBRO/backend/")), "/srv/kerja/adembro/backend");
        if let Some(h) = std::env::var_os("HOME") {
            let p = PathBuf::from(h).join("Proj").join("Backend");
            assert_eq!(root_key_of(&p), "~/proj/backend");
        }
        assert!(same_remote("git@github.com:Org/api.git", "https://github.com/org/api"));
        assert!(!same_remote("git@github.com:org/api.git", "git@gitlab.com:org/api.git"));
        assert!(!same_remote("git@github.com:a/backend.git", "git@github.com:b/backend.git"));
        let r = Path::new("/srv/kerja/ADEMBRO/backend");
        assert_eq!(qualified_project_name(r, 2).as_deref(), Some("ADEMBRO/backend"));
        assert_eq!(qualified_project_name(r, 3).as_deref(), Some("kerja/ADEMBRO/backend"));
        assert_eq!(qualified_project_name(Path::new("/backend"), 2), None);
    }

    #[test]
    fn project_like_alias_rejects_files_paths_urls_and_phrases() {
        use super::is_project_like_alias as ok;
        for good in ["ENGRAM", "ENGRAM-DATA", "BACKEND/api-x", "LLM MEMORY", "api_ml_pakan"] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "src/engram.rs",
            "/Applications/engram.app",
            "aplikasi desktop di 127.0.0.1:7878",
            "ghcr.io/cmjcode/engram",
            "https://foxlogger.com/FoxLogger",
            "integrasi memori Engram (`src/engram.rs`)",
            "foxlogger.com",
            "~/Documents/x",
            "",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn resolve_group_by_tag_umbrella_prefix_and_cwd() {
        let metas = vec![
            gm("api-a", &["VOLTUNES"]),
            gm("api-b", &["#voltunes"]),
            gm("iot-pwa", &["VOLTUNES"]),
            gm("TRACKER", &["FOX"]),
            gm("lone", &[]),
        ];

        let g = super::resolve_group(&metas, "api-a", std::iter::empty()).unwrap();
        assert_eq!(g.members, vec!["api-b", "iot-pwa"]);
        assert_eq!(g.umbrella.as_deref(), Some("VOLTUNES"));
        assert!(!g.is_umbrella);

        // Nama proyek = tag: proyek payung, anggotanya seluruh grup.
        let u = super::resolve_group(&metas, "voltunes", std::iter::empty()).unwrap();
        assert!(u.is_umbrella && u.umbrella.is_none());
        assert_eq!(u.members, vec!["api-a", "api-b", "iot-pwa"]);

        // `GRUP/repo` tanpa metadata.
        let p = super::resolve_group(&metas, "VOLTUNES/api-new", std::iter::empty()).unwrap();
        assert_eq!(p.members, vec!["api-a", "api-b", "iot-pwa"]);

        // Repo baru tanpa tag: dikenali dari folder induk di path kerja.
        let c = super::resolve_group(&metas, "api-new", ["/work/PROJECT/VOLTUNES/BACKEND/api-new"]).unwrap();
        assert_eq!(c.tags, vec!["VOLTUNES"]);
        assert!(c.members.contains(&"api-a".to_string()));

        assert!(super::resolve_group(&metas, "lone", ["/work/PROJECT/lone"]).is_none());
        assert_eq!(super::resolve_group(&metas, "TRACKER", std::iter::empty()).unwrap().members, Vec::<String>::new());
    }
    use super::*;

    /// Direktori uji di luar folder temp OS (yang sengaja tidak dianggap proyek) dan di luar repo git.
    fn proj_tempdir() -> tempfile::TempDir {
        let base = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        tempfile::Builder::new().prefix(".engram-test-").tempdir_in(base).unwrap()
    }

    #[test]
    fn plain_folder_and_git_root() {
        let t = proj_tempdir();
        let repo = t.path().join("api-master-sensor");
        std::fs::create_dir_all(repo.join("src").join("deep")).unwrap();
        // Tanpa .git: pakai basename cwd.
        let p = detect_project(&repo.join("src").join("deep")).unwrap();
        assert_eq!(p.name, "deep");
        assert!(!p.from_git);
        std::fs::create_dir_all(repo.join(".git").join("refs").join("heads")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(repo.join(".git/refs/heads/main"), "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4\n").unwrap();
        let p = detect_project(&repo.join("src").join("deep")).unwrap();
        assert_eq!(p.name, "api-master-sensor");
        assert!(p.from_git);
        assert_eq!(p.root, std::path::absolute(&repo).unwrap());
        assert_eq!(relative_to_root(&repo.join("src/main.rs").to_string_lossy(), Some(&p.root)), "src/main.rs");

        let g = detect_git_info(&repo.join("src").join("deep")).unwrap();
        assert_eq!(g.branch.as_deref(), Some("main"));
        assert_eq!(g.commit.as_deref(), Some("a1b2c3d4e5f6"));

        std::fs::write(repo.join("src/main.rs"), "fn main() {}").unwrap();
        let stale = check_stale_files(&repo, &["src/main.rs".into(), "src/deleted.rs".into()]);
        assert_eq!(stale, vec!["src/deleted.rs".to_string()]);
    }

    #[test]
    fn worktree_maps_to_parent_repo() {
        let t = proj_tempdir();
        let repo = t.path().join("engram");
        std::fs::create_dir_all(repo.join(".git").join("worktrees").join("fitur-x")).unwrap();
        let wt = t.path().join("engram-fitur-x");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", repo.join(".git/worktrees/fitur-x").display())).unwrap();
        let p = detect_project(&wt).unwrap();
        assert_eq!(p.name, "engram");
        assert_eq!(p.worktree.as_deref(), Some("engram-fitur-x"));
    }

    #[test]
    fn temp_dirs_and_claude_scratchpads() {
        // Folder temp OS bukan proyek (dulu tercatat sebagai proyek "T").
        assert!(detect_project(Path::new("/private/var/folders/lz/b92rvr6129s/T")).is_none());
        assert!(detect_project(Path::new("/tmp/acak")).is_none());

        // Scratchpad Claude: nama proyek terenkode diuraikan kembali ke folder asli di disk.
        let t = proj_tempdir();
        let repo = t.path().join("LLM-MEMORY").join("inference_docker");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(t.path().join("LLM")).unwrap(); // tetangga yang menyesatkan
        let abs = std::path::absolute(&repo).unwrap();
        let enc = claude_encode(&abs.to_string_lossy());
        assert_eq!(decode_claude_project_dir(&enc).as_deref(), Some(abs.as_path()));
        let scratch = PathBuf::from(format!("/private/tmp/claude-503/{enc}/55964e9e-5f11/scratchpad/glands/v4"));
        let p = detect_project(&scratch).expect("scratchpad dipetakan ke repo asal");
        assert_eq!(p.name, "inference_docker");
        assert!(p.from_git);
        assert!(detect_project(Path::new("/private/tmp/claude-503/-tidak-ada-di-disk/s/scratchpad")).is_none());
    }

    #[test]
    fn ignores_home_and_root() {
        assert!(detect_project(Path::new("/")).is_none());
        if let Some(h) = std::env::var_os("HOME") {
            assert!(detect_project(Path::new(&h)).is_none());
        }
    }

    #[test]
    fn keys_and_variants() {
        assert!(same_project("BACKEND/api-master-sensor", "api-master-sensor"));
        assert!(same_project("LLM-MEMORY", "llm-memory"));
        assert!(!same_project("api-a", "api-b"));
        let v = project_variants(["BACKEND/Api-X", "engram"]);
        assert!(
            v.contains(&"BACKEND/Api-X".to_string())
                && v.contains(&"backend/api-x".to_string())
                && v.contains(&"Api-X".to_string())
                && v.contains(&"engram".to_string())
        );
    }

    #[test]
    fn wikilinks_tags_and_meta_id() {
        let l = parse_wikilinks("Pakai [[api-master-sensor]] dan [[TABULAR|tabel]], lihat [[api-master-sensor#auth]] serta [[ ]] [[rusak");
        assert_eq!(l, vec!["api-master-sensor".to_string(), "TABULAR".to_string()]);
        let t = normalize_tags(&["#OPERON, backend/api".into(), "operon".into(), "data warehouse".into(), "##".into()]);
        assert_eq!(t, vec!["OPERON".to_string(), "backend/api".to_string(), "data".to_string(), "warehouse".to_string()]);
        assert_eq!(normalize_tag("  #Data Warehouse "), Some("Data-Warehouse".into()));
        let a = project_meta_id("budi", "LLM-MEMORY");
        assert_eq!(a, project_meta_id("budi", "llm-memory"));
        assert_ne!(a, project_meta_id("budi", "LLM-MEMORY-2"));
        assert!(crate::ids::is_valid_id(&a));
        assert_eq!(
            episode_links("Pakai [[TABULAR]] dari [[llm-memory]] dan [[api-x|API]]", Some("LLM-MEMORY")),
            vec!["TABULAR".to_string(), "api-x".to_string()]
        );
        assert_eq!(episode_links("tanpa tautan", None), Vec::<String>::new());
    }

    #[test]
    fn repo_names_and_remote_detection() {
        assert_eq!(repo_short_name("git@github.com:org/repo.git"), "org/repo");
        assert_eq!(repo_short_name("https://github.com/org/sub/repo/"), "sub/repo");
        assert_eq!(repo_short_name("engram"), "engram");
        assert_eq!(repo_web_url("git@github.com:org/repo.git").as_deref(), Some("https://github.com/org/repo"));
        assert_eq!(repo_web_url("ssh://git@gitlab.com:2222/org/repo.git").as_deref(), Some("https://gitlab.com/org/repo"));
        assert_eq!(repo_web_url("github.com/org/repo").as_deref(), Some("https://github.com/org/repo"));
        assert_eq!(repo_web_url("engram"), None);

        let t = proj_tempdir();
        let repo = t.path().join("svc");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://github.com/up/svc.git\n[remote \"origin\"]\n\turl = https://user:tok@github.com/me/svc.git\n",
        )
        .unwrap();
        assert_eq!(detect_git_remote(&repo.join("src")).as_deref(), Some("https://github.com/me/svc.git"));
    }
}
