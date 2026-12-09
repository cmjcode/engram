# Plan: membawa fitur agent-beacon ke engram

Status: usulan, 9 Desember 2026. Belum ada kode yang diubah.
Pembaca: engineer atau model AI yang akan mengimplementasikan di repo ENGRAM (v0.8.0,
`SCHEMA_VERSION = 3`). Semua path relatif terhadap akar repo. Komentar kode dan pesan
commit berbahasa Indonesia (konvensi repo).

Sumber pembanding: `github.com/asymptote-labs/agent-beacon` (README dan `docs/` pada
HEAD tanggal 9 Desember 2026, lisensi MIT, ditulis dalam Go). Engram berlisensi
AGPL/komersial dan ditulis dalam Rust, jadi yang dibawa adalah **konsep dan perilaku**,
bukan kode. Teks skill ditulis ulang, tidak disalin.

## 0. Ringkasan

Beacon adalah lapisan telemetri sesi agent lintas harness dengan satu putaran belajar di
atasnya: *tangkap sesi → nilai → kandidat pelajaran → review manusia → memori → dipakai
agent lain lewat MCP atau Agent Skill*. Engram sudah punya separuh putaran itu (hook sesi,
spool giliran, ekstraksi pelajaran, antrean review, MCP) dan lebih kuat di sisi memori
(fakta bi-temporal, graf entitas, prinsip, hub tim). Yang belum ada di engram:

| # | Fitur beacon | Keadaan engram sekarang | Yang dibangun | Ukuran |
|---|---|---|---|---|
| B1 | Model event sesi yang seragam (command, exit code, MCP, token, error) | `SpoolLine` hanya `Prompt`/`Tool`/`Assistant` di `crates/memory-extract/src/session.rs` | Event ternormalisasi + ID event stabil + pemakaian token | sedang |
| B2 | Putaran memori ber-gerbang review: evaluasi → kandidat → setujui/tolak/gantikan | Pelajaran langsung `active` saat diekstrak (`process.rs:731-758`) | Status kandidat, evaluator, review, kandidat tulisan tangan | sedang |
| B3 | Tool MCP aktivitas (`search_activity`, `get_activity_event`, ...) | Hanya memori (`recall`, `get_episodes`, ...); sesi mentah hanya lewat `GET /api/sessions/{id}` | Satu tool `session_activity` + aksi pelajaran di `curate` | kecil |
| B4 | Agent Skills + plugin marketplace + promosi memori menjadi `SKILL.md` | Blok aturan di CLAUDE.md lewat `install.rs` | Folder `agent-skills/`, `engram skills install`, `engram lessons promote` | sedang |
| B5 | Session handoff (lanjutkan sesi di harness lain) | Tidak ada | `engram handoff list/export/resume` + penanda handoff | sedang |
| B6 | Lensa per sesi di dashboard (berkas berubah, token, kegagalan, MCP, prompt) | Halaman detail sesi menampilkan giliran apa adanya | Tab lensa bawaan di UI | sedang |
| B7 | Cakupan harness luas (30+) lewat hook, OTLP, dan polling session store | Hook: Claude Code, Gemini CLI, Antigravity. MCP: 6 client | Pembaca session store Codex, Cursor, OpenCode + backfill | besar |
| B8 | Ekspor JSONL / penerusan ke infrastruktur sendiri | Ekspor vault saja | `engram sessions export` JSONL | kecil |

Urutan kerja: **B1 → B2 → B3 → B4 → B5 → B6 → B8 → B7**. B1 adalah fondasi semua yang
lain. B2 sampai B4 menutup putaran belajar dan paling terasa bagi agent. B7 diletakkan
terakhir karena paling besar dan paling bergantung pada format pihak ketiga yang berubah.

### Bukan sasaran

Tidak dibawa, dengan alasannya:

- **Beacon Cloud, login akun, share trace publik.** Engram sudah punya hub tim
  (`crates/memory-hub`) yang sengaja tidak menyimpan transkrip mentah.
- **Paket SIEM (Splunk, Sentinel, Datadog, Wazuh, ...), MDM, instalasi mode sistem.**
  Ini kebutuhan tim keamanan perusahaan, di luar tujuan engram sebagai memori pribadi.
- **Threat rules / detections / `scan`.** Produk terpisah. Bisa dipertimbangkan setelah
  B1 karena event-nya sudah tersedia.
- **Ekstensi browser, cloud agent, CI exec, SDK, LLM gateway, kolektor OTLP.** Engram
  sudah mengimpor ekspor chat lewat `crates/memory-import/src/adapters/chat_export.rs`.
- **Lensa kustom dalam iframe ber-sandbox.** B6 hanya membuat lensa bawaan. Beacon sendiri
  menyatakan sandbox-nya tidak bisa menjamin data tidak keluar.

### Hubungan dengan plan lain

- `docs/PLAN-kualitas-memori-agent.md` **F3** (arsip/koreksi pelajaran lewat API dan MCP)
  dan **F4** (pelajaran hanya dari keputusan) beririsan dengan B2. B2 memakai aksi kurasi
  yang sama dengan F3: bila F3 belum dikerjakan, B2 yang membuatnya, jangan dua kali.
  Gerbang review B2 menyelesaikan gejala F4 dari sisi lain (usulan yang salah tidak pernah
  aktif tanpa disetujui), tetapi perbaikan prompt F4 tetap berguna untuk mengurangi kandidat
  sampah.
- `docs/PLAN-KURASI-MEMORI.md`: semua perubahan status pelajaran lewat `curate.rs` dan
  `subject_lock`. Jangan membuat jalur kurasi kedua.

### Aturan untuk semua fase

1. **Jangan simpan event mentah di SurrealDB.** Event tetap di berkas JSONL
   `vault/sessions/<sesi>/p<N>.jsonl`. SurrealKV menyimpan setiap versi lama di value log
   (akar masalah vault 38 GB di CHANGELOG `[Unreleased]`), jadi tabel yang sering ditulis
   ulang harus dihindari.
2. **Tanpa migrasi yang menulis ulang record.** Field baru memakai `#[serde(default)]`.
   Record lama dibaca apa adanya. `SCHEMA_VERSION` naik ke 4 hanya untuk indeks baru (pola
   `V2`/`V3` di `crates/memory-store/src/migrations.rs`).
3. **Setiap field baru di `Lesson` atau `Session` harus diisi di semua initializer.**
   Lokasi yang diketahui: `crates/memory-extract/src/process.rs:743`,
   `crates/memory-jobs/src/repo_bundle.rs:1090` dan `:1737`, serta tes. Jalankan
   `cargo check --workspace --tests` setelah tiap perubahan struct.
4. **Setiap perubahan status memperbarui `updated_at`**, karena sinkronisasi memilih sisi
   berdasarkan timestamp.
5. **Semua teks yang keluar dari vault melewati `memory_core::privacy::redact`**: brief
   handoff, proyeksi evaluator, ekspor JSONL, isi skill.
6. **Ikon UI memakai `icon("nama")` dan registri `ICONS`** di
   `crates/memory-server/ui/app.js:44`. Tidak ada glyph Unicode atau emoji. Teks baru masuk
   `ui/i18n.js`.
7. **Tes yang gagal tanpa perubahan dan lolos dengan perubahan** untuk setiap fitur. Pola:
   `crates/memory-server/src/tests.rs::hook_session_lifecycle_inject_and_file_context` untuk
   alur hook, `crates/memory-extract/src/pipeline_tests.rs` + `testkit.rs` + `memory_llm::mock`
   untuk pipeline.

---

## B1. Model event sesi yang seragam

### Tujuan
Satu bentuk event untuk semua client, cukup kaya untuk B2 (bukti pelajaran), B5 (brief),
B6 (lensa), dan B8 (ekspor).

### Desain

**Penyimpanan tetap `SpoolLine`**, diperluas secara kompatibel ke belakang di
`crates/memory-extract/src/session.rs`:

```rust
enum SpoolLine {
    Prompt { text, at },
    Tool {
        id, name, input, response, failed, at, files_read, files_modified,
        #[serde(default)] exit_code: Option<i32>,      // Bash / shell
        #[serde(default)] duration_ms: Option<u64>,
        #[serde(default)] mcp_server: Option<String>,  // dari nama `mcp__<server>__<tool>`
    },
    Assistant { text, at },
    // baru
    Usage { model: String, input_tokens: u64, output_tokens: u64,
            cache_read_tokens: u64, cache_write_tokens: u64, at: String },
    Error { message: String, at: String },
    Handoff { from_client: String, from_session: String, at: String },   // lihat B5
}
```

Baris lama tetap terbaca karena semua field baru `serde(default)`. Biner lama yang membaca
spool baru membuang varian yang tidak dikenalnya (`filter_map(...ok())` di `session_turns`),
jadi tidak ada yang rusak.

**Bentuk baca publik** di berkas baru `crates/memory-core/src/trace.rs`:

```rust
pub enum EventKind { Prompt, Assistant, ToolCall, Command, FileEdit, FileRead, Mcp, Usage, Error, Handoff }

pub struct SessionEvent {
    pub id: String,            // "ev:<session>:<prompt_number>:<index_baris>", stabil
    pub session_id: String,
    pub client: String,
    pub project: Option<String>,
    pub prompt_number: u32,
    pub kind: EventKind,
    pub at: String,
    pub tool: Option<String>,
    pub summary: String,       // dari describe_input()
    pub text: Option<String>,  // prompt / jawaban / respons terpotong
    pub failed: bool,
    pub exit_code: Option<i32>,
    pub mcp_server: Option<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub usage: Option<Usage>,
}
```

`EventKind` diturunkan saat membaca, tidak disimpan: `Bash` → `Command`,
`Edit`/`Write`/`NotebookEdit` → `FileEdit`, `Read`/`Grep`/`Glob` → `FileRead`,
nama berawalan `mcp__` → `Mcp`, sisanya `ToolCall`.

**Pembaca** di `session.rs`:

- `pub fn session_events(&self, session_id, filter: &EventFilter) -> Vec<SessionEvent>`,
  dengan `EventFilter { kinds, failed_only, query, limit, text_max }`.
- `session_turns` (dipakai `GET /api/sessions/{id}`) ditulis ulang di atas
  `session_events` supaya hanya ada satu pembaca spool.

**Pengisian field baru:**

| Field | Sumber | Lokasi |
|---|---|---|
| `exit_code` | `tool_response` Bash (Claude Code mengirim objek dengan stdout/stderr dan status) | `record_tool_use`, `session.rs:305` |
| `mcp_server` | potong nama tool `mcp__<server>__<tool>` | `record_tool_use` |
| `Usage` | blok `usage` pada pesan asisten di transkrip Claude Code, dijumlah per giliran | `claude_transcript`, `apps/memory-cli/src/hook.rs:131`, dikirim sebagai field baru `usage` di `HookIn` (`crates/memory-server/src/hooks.rs:112`) dan `TurnEnd` |
| `Error` | `failed == true` tanpa respons, atau event hook gagal | `record_tool_use` |

Bentuk persis `tool_response` Bash dan blok `usage` harus dicek pada payload nyata saat
implementasi (rekam satu sesi, lihat `vault/sessions/`), bukan diasumsikan dari plan ini.

**`Session`** (`crates/memory-core/src/model.rs:944`) mendapat penghitung agar daftar sesi
tidak perlu membuka berkas: `input_tokens`, `output_tokens`, `failures`, `commands`
(semua `u64`/`u32`, `serde(default)`), dan `handoff_from: Option<HandoffRef>`.

### Berkas

| Berkas | Aksi |
|---|---|
| `crates/memory-core/src/trace.rs` | BUAT: `SessionEvent`, `EventKind`, `EventFilter`, `Usage` |
| `crates/memory-core/src/lib.rs`, `model.rs` | UBAH: ekspor modul, field baru `Session` |
| `crates/memory-extract/src/session.rs` | UBAH: varian spool, `session_events`, penghitung |
| `apps/memory-cli/src/hook.rs` | UBAH: baca `usage` dari transkrip |
| `crates/memory-server/src/hooks.rs` | UBAH: `HookIn.usage` |

### Tes
- Spool lama (tanpa field baru) terbaca dan menghasilkan event yang sama seperti sebelumnya.
- `Bash` dengan exit 1 → `EventKind::Command`, `failed`, `exit_code == Some(1)`.
- `mcp__engram__recall` → `EventKind::Mcp`, `mcp_server == "engram"`.
- ID event stabil antara dua pembacaan, sebelum dan sesudah spool berganti nama menjadi
  `.done.jsonl`.

---

## B2. Putaran memori ber-gerbang review

### Tujuan
Pelajaran baru tidak langsung mempengaruhi agent. Ia menjadi kandidat, dinilai, lalu
disetujui, ditolak, atau digantikan. Agent juga bisa menulis kandidat sendiri dari sesi.

### Model data

`Lesson` (`model.rs:1018`) ditambah, semua `serde(default)`:

```rust
pub applicability: String,            // "saat menjalankan cargo test di crate X pada checkout baru"
pub tags: Vec<String>,
pub origin: String,                   // "extracted" | "authored" | "imported"
pub source_session: Option<String>,
pub evidence_events: Vec<String>,     // ID event B1
pub eval: Option<LessonEval>,
pub review_note: Option<String>,
pub reviewed_at: Option<String>,
pub superseded_by: Option<String>,
pub skill_path: Option<String>,       // diisi B4
```

```rust
pub struct LessonEval { pub task_success: f32, pub reusable: f32, pub grounded: f32,
                        pub score: f32, pub model: String, pub at: String }
```

`status` (string) mendapat nilai baru: `candidate`, `rejected`, `superseded`, di samping
`active`, `archived`, `promoted`. Catatan: `promoted` sudah berarti "menjadi prinsip"
(`distill.rs:115`), jadi promosi ke skill **tidak** memakai status, melainkan `skill_path`.

`LessonKind` (`model.rs:984`) ditambah `Workflow` dan `DebuggingPattern`, beserta
`parse` (`"workflow" | "alur"`, `"debugging_pattern" | "debug"`) dan `label_id`.

`ReviewKind` (`model.rs:899`) ditambah `LessonCandidate`, sehingga kandidat muncul di
antrean review yang sudah ada (UI, `engram review list`, `POST /api/reviews/{id}`).

### Gerbang

Konfigurasi baru di `crates/memory-core/src/config.rs` dan `memory.toml.example`:

```toml
[lessons]
review_gate = "auto"        # "auto" | "always" | "off"
auto_accept_score = 0.75    # hanya untuk "auto"
min_task_success = 0.50
min_score = 0.60
eval_max_events = 80
eval_field_chars = 1200
```

- `off`: perilaku sekarang (langsung `active`).
- `always`: seperti beacon, semua pelajaran baru `candidate` sampai manusia memutuskan.
- `auto` (**rekomendasi sebagai bawaan**): pelajaran baru `candidate`; evaluator
  menilainya; `score >= auto_accept_score` dan `task_success >= min_task_success` →
  `active` otomatis; di bawah `min_score` → `rejected` otomatis dengan catatan; di antaranya
  → `ReviewItem` terbuka.

Pelajaran yang sudah `active` sebelum fitur ini **tidak disentuh**. Pelajaran yang muncul
lagi (`occurrences` naik) tidak mengubah statusnya.

Perubahan di `process.rs:743`: `status` ditentukan `cfg.lessons.review_gate`, `origin =
"extracted"`, `source_session` dari sumber `AgentSession`.

### Evaluator

Berkas baru `crates/memory-extract/src/evaluate.rs`. Berbeda dari beacon (yang memanggil
layanan luar Jev/SubQ), engram memakai `llm.light_model` yang sudah dikonfigurasi lewat
`memory-llm`, jadi tidak ada tujuan jaringan baru.

1. **Proyeksi**: `session_events` sesi sumber, hanya `Prompt`, `Command`, `ToolCall`,
   `FileEdit`, `Mcp`, `Error`; paling banyak `eval_max_events` event (buang yang tertua),
   tiap teks dipotong `eval_field_chars`, lalu `privacy::redact`.
2. **Rubrik** (prompt baru di `prompts.rs`, keluaran JSON tiga angka 0..1):
   - `task_success`: apakah tugas rekayasa di sesi ini selesai dengan berhasil?
   - `reusable`: apakah pelajaran ini koreksi, alur, atau pola debug yang dapat dipakai ulang?
   - `grounded`: apakah pelajaran didukung bukti konkret di event (perintah gagal lalu
     perintah berbeda yang berhasil, koreksi pengguna)?
3. `score` = rata-rata ketiganya. `task_success` adalah prasyarat, bukan satu suara.
4. Tipe keluaran di `llm_types.rs`, mengikuti pola tipe ekstraksi yang ada.
5. `--dry-run` menampilkan sesi terpilih dan perkiraan token tanpa memanggil LLM.

Evaluator dijalankan sebagai job (`memory-jobs`), bukan di jalur hook, agar hook tetap
cepat.

### Review dan kurasi

Di `crates/memory-extract/src/curate.rs` (di bawah `subject_lock`), empat aksi:

| Aksi | Efek |
|---|---|
| `lesson_create` | Kandidat tulisan tangan: `kind`, `title`, `detail`, `applicability`, `tags`, `session_id` wajib; `evidence_events` opsional. `origin = "authored"`, `eval = None`. Dedup dengan `lesson_by_key` |
| `lesson_approve` | `candidate → active`; boleh mengganti `title`/`detail`/`kind`/`applicability`; isi `review_note`, `reviewed_at` |
| `lesson_reject` | `candidate|active → rejected` dengan alasan (ini juga memenuhi F3 plan kualitas) |
| `lesson_supersede` | `→ superseded`, `superseded_by = <id pengganti>`; pengganti harus `active` |

`review.rs`: menyelesaikan `ReviewItem` jenis `LessonCandidate` memanggil aksi di atas
(`Approved → lesson_approve`, `Rejected → lesson_reject`).

Permukaan:

- CLI (`apps/memory-cli/src/main.rs`, subperintah baru `Lessons`):
  `engram lessons list [--status S] [--kind K] [-q TEKS] [--project P]`,
  `show <id>`, `create --session <id> --kind K --title T [--applicability A] [--tag X] --body-file F`,
  `approve <id> [--title ..] [--body-file ..] [--reason ..]`, `reject <id> --reason ..`,
  `supersede <id> --replacement <id>`, `evaluate [--session <id>] [--limit N] [--dry-run]`.
- API (`crates/memory-server/src/api.rs`): `GET /api/subjects/{s}/lessons` menerima
  `status`, `kind`, `q`; baru `POST /api/subjects/{s}/lessons`,
  `POST /api/subjects/{s}/lessons/{id}/{approve|reject|supersede}`,
  `POST /api/subjects/{s}/lessons/evaluate`.
- UI: tab "Kandidat" di halaman pelajaran, dengan tombol setujui/tolak dan tautan ke
  sesi sumber.

### Tempat yang harus menyaring status

Hanya `active` yang boleh sampai ke agent atau tim. Periksa dan beri tes di:

- `crates/memory-retrieve/src/inject.rs` (bagian "Konvensi & jebakan proyek"),
- `crates/memory-retrieve/src/context.rs` (`project_context`),
- `crates/memory-jobs/src/repo_bundle.rs:573` `collect` (kandidat tidak boleh terdorong ke hub),
- `crates/memory-extract/src/distill.rs:115` `promote_lessons` (sudah memakai `Some("active")`).

### Tes
- Mode `always`: sesi diproses → pelajaran `candidate`, tidak muncul di `inject_context`;
  setelah `lesson_approve` muncul.
- Mode `auto` dengan mock LLM: skor 0,9 → `active`; 0,4 → `rejected`; 0,65 → `ReviewItem`
  terbuka; `task_success` 0,3 dengan dua nilai lain 1,0 → tidak aktif.
- `lesson_supersede` ke pengganti yang bukan `active` ditolak.
- `collect` tidak menyertakan `candidate`/`rejected`.
- Proyeksi evaluator tidak memuat rahasia (masukkan token palsu ke spool, periksa hasil).

---

## B3. Tool MCP aktivitas sesi

### Tujuan
Agent di client mana pun bisa menjawab "bagaimana ini diperbaiki minggu lalu di Cursor?"
dari sesi mentah, bukan hanya dari episode hasil ringkasan.

### Desain
Satu tool baru, bukan empat seperti beacon, supaya anggaran deskripsi tool tetap kecil.
Didaftarkan di `crates/memory-retrieve/src/tools.rs` mengikuti pola `recall`
(definisi di sekitar baris 168, dispatch di sekitar baris 570):

```
session_activity(mode, ...)
  mode="search"  : query?, project?, client?, from?, to?, kinds?, failed_only?, limit?
                   → indeks satu baris per event: id | waktu | client | jenis | ringkasan
  mode="summary" : session_id → hitungan per jenis, berkas diubah, perintah gagal,
                   token, prompt pertama dan terakhir
  mode="event"   : ids=[...] → isi penuh event (teks dipotong sesuai budget)
  mode="filters" : → daftar client, proyek, dan rentang tanggal yang tersedia
```

Pencarian: saring sesi dulu lewat tabel `session` (proyek, client, rentang waktu, urut
`last_activity_at`, paling banyak 200 sesi), lalu pindai berkas spool sesi yang lolos.
Tanpa indeks teks baru. Bila kelak terlalu lambat, tambahkan indeks di luar SurrealDB.

Keluaran mematuhi `retrieval.tool_budget_tokens` dan memakai pola indeks-lalu-ambil yang
sudah dipakai `recall` + `get_episodes`.

Anotasi: `readOnlyHint = true`, `idempotentHint = true`; tambahkan ke tes anotasi yang ada
(`tools.rs` sekitar baris 976). Tool **tidak** masuk `CODING_TOOLS` bawaan; agent
mengaksesnya lewat skill `engram-distill` dan `engram-handoff` (B4).

Aksi pelajaran B2 (`lesson_create`, `lesson_approve`, `lesson_reject`, `lesson_supersede`)
ditambahkan ke tool `curate` yang ada (`tools.rs` sekitar baris 370 dan 728), bukan tool
baru.

CLI padanannya: `engram sessions list [--here] [--client C] [--since ISO] [-q TEKS]`,
`engram sessions show <id> [--kind K,...] [--failed] [--json] [--limit N]`.

### Tes
- `search` dengan `failed_only` hanya mengembalikan event gagal.
- `event` dengan ID dari `search` mengembalikan event yang sama.
- Keluaran tidak melebihi budget; subjek lain tidak bisa membaca sesi subjek ini.

---

## B4. Agent Skills dan promosi pelajaran menjadi skill

### B4a. Skill bawaan engram

Folder baru di akar repo:

```
agent-skills/
  .claude-plugin/plugin.json
  .mcp.json                      # server "engram" → http://127.0.0.1:7878/mcp
  README.md
  skills/
    engram-recall/SKILL.md       # sebelum tugas: project_context / recall; kutip ID
    engram-distill/SKILL.md      # sesi → kandidat → review; berhenti dan tanya sebelum menyetujui
    engram-promote/SKILL.md      # pelajaran disetujui → SKILL.md proyek
    engram-handoff/SKILL.md      # B5
.claude-plugin/marketplace.json  # agar `/plugin marketplace add <repo>` bekerja
```

Isi tiap skill: kapan dipakai, perintah `engram ...` atau tool MCP yang dijalankan, dan
kapan harus berhenti meminta persetujuan. Aturan yang wajib tertulis di `engram-distill`:
jangan menyetujui kandidat tanpa konfirmasi pengguna; jangan memasukkan rahasia, hostname
internal, atau data pribadi ke judul/isi; lewati sesi yang `last_activity_at`-nya baru
beberapa menit (masih ditulis).

Blok aturan CLAUDE.md yang dipasang `sync_client_rules` (`install.rs:521`) dipendekkan
menjadi penunjuk ke skill bila skill terpasang, supaya instruksi tidak ganda.

### B4b. Pemasangan

Berkas baru `crates/memory-server/src/skills.rs`; isi skill ditanam dengan `include_str!`
(seperti aset UI di `lib.rs`).

- `engram skills install [--dir PATH]`: tulis ke `~/.agents/skills/engram-*/SKILL.md`, dan
  ke `~/.claude/skills/` bila Claude Code terdeteksi (pakai `find_cli`, `install.rs:423`).
- `engram skills uninstall`: hapus **hanya** berkas yang ditulis engram. Kenali lewat
  frontmatter `metadata.engram_managed: true`; berkas yang diubah tangan (hash berbeda dari
  yang ditanam) tidak dihapus tanpa `--force`.
- `engram skills status`.
- API `GET /api/skills`, `POST /api/skills/install|uninstall`, dan tombol di halaman
  pengaturan di samping pemasangan MCP/hook.

### B4c. Promosi pelajaran → skill proyek

`engram lessons promote <id> [--preview] [--force] [--project PATH]`:

1. Syarat: status `active`. Kandidat ditolak dengan pesan yang menjelaskan.
2. Render:

   ```markdown
   ---
   name: <slug dari title_key, maks 64 karakter, [a-z0-9-]>
   description: <title>. Gunakan <applicability>.
   metadata:
     engram_lesson_id: <id>
     engram_kind: <kind>
     engram_tags: [...]
     engram_source_session: <id sesi>
   ---
   <detail>

   ## Bukti
   - <kutipan evidence>
   ```
3. Bila `applicability` kosong, tolak: deskripsi skill menentukan kapan harness memuatnya,
   jadi harus menyebut pemicu (perintah, path, atau pesan error).
4. Bila `privacy::redact` menemukan sesuatu di isi, tolak dan tampilkan pola yang kena.
   Berkas ini kemungkinan besar akan di-commit.
5. Tulis `<akar proyek>/.agents/skills/<slug>/SKILL.md`. Menolak menimpa tanpa `--force`.
   Tawarkan salinan ke `.claude/skills/<slug>/` (salin, bukan symlink, agar bekerja di
   Windows).
6. Simpan `skill_path` di pelajaran lewat `curate` (aksi `lesson_set_skill`).

Juga tersedia sebagai aksi MCP `curate.lesson_skill` yang **mengembalikan** isi dan path
tanpa menulis; agent yang menulis berkasnya setelah pengguna setuju.

### Tes
- Render deterministik (snapshot) untuk satu pelajaran contoh.
- Menolak: status bukan `active`, `applicability` kosong, isi mengandung token.
- Tidak menimpa berkas yang ada; `--force` menimpa.
- `skills uninstall` tidak menghapus berkas yang diubah tangan.

---

## B5. Session handoff

### Tujuan
Melanjutkan sesi di client yang sama atau client lain (misalnya dari Claude Code ke Codex
saat kena batas pemakaian) tanpa menjelaskan ulang.

### Desain

Berkas baru `crates/memory-extract/src/handoff.rs` dan `apps/memory-cli/src/handoff.rs`.

**`engram handoff list [--here] [--client C]`**: sesi dari tabel `session`, terbaru dulu.

**`engram handoff export <session_id> [--out PATH]`**: menulis brief Markdown dari
`session_events` (B1):

- client sumber, ID sesi, direktori, cabang git, aktivitas terakhir;
- permintaan pertama dan terakhir, pesan terakhir agent;
- berkas yang diubah; perintah terakhir dengan exit code;
- 30 langkah terakhir, tiap langkah dipotong 1.200 karakter;
- tanpa penalaran agent dan tanpa isi berkas yang hanya dibaca;
- paling besar 48 KiB, langkah tertua dibuang lebih dulu.

Keamanan brief:

- semua teks lewat `privacy::redact`;
- disimpan di `<data_dir>/handoffs/` (direktori `0700`), berkas `0600`. Pakai ulang
  `write_private` (`install.rs:393`, pindahkan ke `memory-core::paths` agar bisa dipakai
  dua crate). Brief yang ada tidak ditimpa;
- kutipan dari sesi ditaruh di pagar kode yang **lebih panjang** dari deretan backtick
  terpanjang di dalamnya, supaya teks sesi tidak bisa menutup blok dan menyamar sebagai
  bagian brief.

**`engram handoff resume <session_id> [--agent C] [--new] [--yes]`**:

- Client sama dan sesi bisa dibuka ulang → perintah bawaan client (mis.
  `claude --resume <id>`). Tabel perintah per client disimpan di satu `const` dan
  **harus diverifikasi terhadap `--help` client terpasang** saat implementasi.
- Selain itu → sesi baru dengan prompt pertama yang menyebut **path** brief dan meminta
  agent mengonfirmasi tugas sebelum mengubah apa pun. Isi brief tidak pernah ditaruh di
  baris perintah (terlihat di tabel proses).
- Menampilkan rencana lalu minta konfirmasi; `--yes` untuk tanpa terminal. Berhenti bila
  direktori sesi sudah tidak ada.
- Peluncuran memakai `std::process::Command` dengan argumen terpisah, tidak pernah
  menyusun string shell dari isi prompt.
- v1 cukup mencetak perintah siap salin bila dipanggil tanpa TTY; peluncuran ke terminal
  baru/tmux ditunda.

**Penanda**: prompt pertama sesi baru diakhiri
`[engram-handoff from=<client> session=<id>]`. `session_init` (`session.rs:245`) mengenali
penanda, menulis `SpoolLine::Handoff`, dan mengisi `Session.handoff_from`. Penanda hanyalah
teks dan bisa diketik siapa saja, jadi tampilkan sebagai "teramati", bukan identitas
terverifikasi. UI detail sesi menautkan sesi asal dan lanjutannya.

### Tes
- Brief ≤ 48 KiB untuk sesi 2.000 langkah; langkah terbaru tetap ada.
- Sesi berisi ```` ``` ```` tidak memecah struktur brief.
- Token palsu di spool tidak muncul di brief.
- Izin berkas `0600` (Unix).
- `session_init` dengan penanda mengisi `handoff_from`.

---

## B6. Lensa sesi di dashboard

### Tujuan
Satu sesi dilihat dari satu sudut, tanpa menggulir seluruh event.

### Desain
Halaman detail sesi di `crates/memory-server/ui/app.js` mendapat deretan tab. Tab terpilih
disimpan di hash URL (`#sesi/<id>/<lensa>`) agar tautan langsung membukanya. Semua data
dari satu endpoint baru `GET /api/sessions/{id}/events?kinds=&failed=` (dibangun di atas
`session_events`), dihitung di sisi klien.

| Lensa | Isi |
|---|---|
| Sesi penuh | tampilan sekarang |
| Berkas berubah | pohon berkas dari `files_modified`, jumlah suntingan, urutan suntingan per berkas; berkas yang hanya dibaca dihitung saja |
| Token | total dan per giliran dari event `Usage`, per model; tulis jelas bila client tidak melaporkan pemakaian |
| Kegagalan | perintah exit non-nol dan tool gagal, berurutan, beserta apa yang terjadi pada panggilan identik berikutnya: berhasil, gagal lagi, atau tidak pernah diulang |
| MCP | panggilan dikelompokkan per server lalu per tool, jumlah dan yang gagal |
| Prompt | tiap giliran dengan perintah, perubahan berkas, dan kegagalannya |

Lensa "Kegagalan" adalah bahan utama pelajaran: tombol "Buat kandidat pelajaran dari sini"
membuka formulir B2 dengan `session_id` dan `evidence_events` terisi.

Ikon tab ditambahkan ke registri `ICONS` sebagai path SVG. Jalankan
`scripts/ui-graph-smoke.mjs` dan periksa di browser bahwa setiap ikon terender.

### Tes
- Tes server untuk endpoint event (filter jenis dan `failed`).
- Tes logika "panggilan identik berikutnya" sebagai fungsi murni di Rust bila perhitungan
  dipindah ke server; bila tetap di klien, tambahkan ke smoke test UI.

---

## B8. Ekspor JSONL

`engram sessions export [--since ISO] [--until ISO] [--project P] [--client C] [--out PATH]`
menulis satu `SessionEvent` per baris (skema B1, ditambah `schema: "engram.session_event.v1"`),
sudah diredaksi. Tanpa `--out` ke stdout. Ini menggantikan seluruh daftar tujuan beacon:
siapa pun yang butuh Vector, Filebeat, atau S3 cukup membaca berkas ini.

Skema didokumentasikan di `docs/PANDUAN.md`. Tes: setiap baris JSON valid dan dapat
di-deserialize kembali menjadi `SessionEvent`.

---

## B7. Cakupan harness lebih luas

### Tujuan
Sesi dari client yang tidak punya hook engram tetap masuk, termasuk sesi lama (backfill).

### Desain
Beacon menggabungkan tiga jalur: hook, OTLP, dan polling session store milik client.
Engram sudah punya jalur hook. Yang ditambahkan adalah **polling session store**, karena
bekerja tanpa mengubah konfigurasi client dan bisa mengisi mundur.

Modul baru `crates/memory-import/src/adapters/agent/` (di samping adaptor yang ada):

```rust
pub trait SessionStoreReader {
    fn client(&self) -> &'static str;
    fn discover(&self, since: Option<SystemTime>) -> Vec<StoredSession>;      // id, path, cwd, mtime
    fn read(&self, s: &StoredSession, from_offset: u64) -> Result<ReadChunk>; // giliran + offset baru
}
```

Tiap pembaca mengubah format client menjadi `SessionInit` / `ToolUseIn` / `TurnEnd` yang
sudah ada (`session.rs:32-74`), lalu memanggil `session_init`, `record_tool_use`,
`summarize_turn`. Tidak ada jalur ingest kedua.

Urutan pembaca: **Codex CLI → Cursor → OpenCode**, lalu Cline dan Copilot CLI bila
diminta. `claude_transcript` dan `antigravity_transcript` di `hook.rs` dipindah ke modul
ini agar parser transkrip hanya ada di satu tempat.

> Lokasi dan format session store tiap client **tidak diverifikasi dalam plan ini** dan
> berubah antarversi. Langkah pertama tiap pembaca: periksa berkas nyata di mesin, simpan
> contoh yang sudah dibersihkan sebagai fixture di `crates/memory-import/tests/fixtures/<client>/`,
> baru tulis parser terhadap fixture itu. Parser yang gagal mengurai harus melewati sesi
> dengan `tracing::warn!`, bukan menggagalkan job.

**Job sinkron** di `crates/memory-jobs` (pola `watch.rs`, interval baru
`schedule.session_sync_secs`, bawaan 0 = mati):

- status per berkas (offset terakhir, mtime) di `vault/session_sync.json`, bukan di
  database (aturan 1);
- **hindari ganda dengan hook**: `Session` mendapat `capture: "hook" | "poll"`. Bila
  giliran N sesi itu sudah ada di spool dari hook, pembaca melewatinya. Hook menang karena
  lebih lengkap;
- sesi yang berubah dalam 2 menit terakhir ditunda.

CLI: `engram sessions sync [--client C] [--since ISO] [--dry-run]`. `--dry-run` wajib
dijalankan dulu saat backfill: tampilkan jumlah sesi dan perkiraan panggilan LLM, karena
setiap giliran yang diimpor memicu ekstraksi.

`Client` di `install.rs:27` ditambah seperlunya (mis. OpenCode) untuk pemasangan MCP.

### Tes
- Per pembaca: fixture → urutan `SessionInit`/`ToolUseIn`/`TurnEnd` yang diharapkan.
- Membaca ulang berkas yang sama tidak menambah giliran (idempoten lewat offset).
- Sesi yang sudah ditangkap hook tidak digandakan.
- Berkas rusak dilewati tanpa menggagalkan job.

---

## Validasi

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p memory-core -p memory-extract -p memory-retrieve
cargo test -p memory-server -p memory-jobs -p memory-import
cargo test -p memory-cli
node scripts/ui-graph-smoke.mjs        # setelah perubahan UI (B2, B4, B6)
```

Sebelum build: pastikan ruang disk cukup (build engram butuh banyak ruang). Uji manual
pada salinan vault (`engram backup` dulu), bukan vault utama.

Uji ujung ke ujung setelah B4: satu sesi Claude Code yang memperbaiki kegagalan nyata →
`engram lessons evaluate --dry-run` → `evaluate` → `lessons list --status candidate` →
`approve` → pelajaran muncul di konteks awal sesi berikutnya → `lessons promote` →
`.agents/skills/<slug>/SKILL.md` ada dan dimuat client lain.

## Risiko

| Risiko | Kemungkinan | Mitigasi |
|---|---|---|
| Gerbang review membuat agent kehilangan pelajaran baru yang benar | sedang | Mode `auto` menyetujui otomatis skor tinggi; pelajaran lama tetap aktif; `review_gate = "off"` mengembalikan perilaku lama |
| Evaluator LLM lokal memberi skor tidak stabil | sedang | Ambang di konfigurasi; `task_success` sebagai prasyarat; zona tengah selalu ke manusia; simpan `eval` untuk audit |
| Kandidat bocor ke hub tim | rendah, dampak tinggi | Saring status di `collect`, dengan tes khusus |
| Format session store client berubah (B7) | tinggi | Fixture per versi, parser toleran, fitur mati secara bawaan |
| Backfill memicu ribuan panggilan LLM | sedang | `--dry-run` wajib, `--since`, batas per putaran |
| Sesi tertangkap ganda (hook + poll) | sedang | Field `capture`, hook menang, tes idempotensi |
| Skill hasil promosi memuat rahasia lalu ter-commit | rendah, dampak tinggi | Tolak bila `redact` menemukan sesuatu; pratinjau wajib di skill `engram-promote` |
| Pencarian aktivitas lambat pada ribuan sesi | sedang | Saring lewat tabel `session` dulu, batas 200 sesi; indeks di luar SurrealDB bila perlu |
| Field baru terlewat di initializer | sedang | `cargo check --workspace --tests` setelah tiap perubahan struct (aturan 3) |
| Deskripsi tool MCP membengkak | rendah | Satu tool baru saja; tidak masuk `CODING_TOOLS` bawaan |

## Status pelaksanaan (2026-12-09)

Semua butir B1–B8 sudah dikerjakan. Keputusan yang diambil dan penyimpangan dari rencana di atas:

- **`lessons.review_gate` bawaan `auto`**; B7 ikut dikerjakan.
- **`task_success` rendah tidak menolak otomatis.** Skor < `min_score` ditolak; skor >= `auto_accept_score`
  disetujui hanya bila `task_success >= min_task_success`; selain itu masuk review manusia. Sesi yang gagal
  tetap bisa memuat jebakan yang benar, jadi keputusannya diserahkan ke orang.
- **B4.** Aturan CLAUDE.md yang dipasang `sync_client_rules` tidak dipendekkan; skill dan aturan itu
  berjalan berdampingan. Promosi tersedia di MCP sebagai `curate_lesson` aksi `skill` (mengembalikan draf,
  tidak menulis), bukan `curate.lesson_skill`. Skill terpasang dikenali lewat berkas `.engram-hash` di
  samping `SKILL.md`, bukan lewat hash di frontmatter.
- **B5.** Perintah CLI berbicara ke API; bila server tidak berjalan, vault dibuka di proses CLI dan API
  yang sama dilayani di port sementara. Argumen peluncuran yang sudah dicek: `claude --resume <id>`,
  `agy --conversation <id>` / `--prompt-interactive`, `gemini --prompt-interactive` (Gemini tidak bisa
  membuka sesi menurut ID). Codex, Cursor, OpenCode ditandai belum diverifikasi.
- **B7.** Hanya pembaca **Codex CLI** yang ditulis, terhadap berkas nyata di `~/.codex/sessions`
  (fixture sintetis berbentuk sama di `crates/memory-import/tests/fixtures/codex/`). Pembaca Cursor dan
  OpenCode **tidak** ditulis: session store keduanya tidak ada di mesin pengembangan, dan rencana ini
  melarang menulis parser tanpa berkas nyata. Status impor dicatat sebagai jumlah giliran per sesi (bukan
  offset byte) di `vault/session_sync.json`. `claude_transcript`/`antigravity_transcript` belum dipindah
  dari `hook.rs`. Event hasil impor bercap waktu impor, bukan waktu asli.
- **Skema DB.** `SCHEMA_VERSION` tetap 3: semua field baru `#[serde(default)]`, tidak ada indeks baru.

## Keputusan yang perlu dikonfirmasi

1. **Bawaan `lessons.review_gate`**: `auto` (rekomendasi), `always` (persis beacon), atau
   `off` (tidak mengubah perilaku sampai diaktifkan).
2. **Cakupan**: apakah B7 (harness tambahan) ikut dikerjakan sekarang, dan client mana
   yang didahulukan.
3. **Bukan sasaran**: apakah ada butir di daftar "Bukan sasaran" yang ternyata diinginkan
   (misalnya threat rules atau share trace lewat hub).

## Kriteria selesai

- [ ] B1: event ternormalisasi, spool lama tetap terbaca, token tercatat untuk Claude Code
- [ ] B2: kandidat → evaluasi → review bekerja di CLI, API, MCP, dan UI; hanya `active` yang sampai ke agent dan hub
- [ ] B3: `session_activity` tersedia dengan anotasi read-only dan dalam budget
- [ ] B4: `engram skills install` dan `engram lessons promote` bekerja; plugin terpasang lewat marketplace
- [ ] B5: brief handoff aman (redaksi, izin berkas, pagar kode) dan sesi tertaut
- [ ] B6: lima lensa bawaan, ikon terender, teks ada di `i18n.js`
- [ ] B8: ekspor JSONL sesuai skema terdokumentasi
- [ ] B7: minimal satu pembaca session store dengan fixture dan tanpa penangkapan ganda
- [ ] Semua perintah validasi lolos; CHANGELOG, README, dan `docs/PANDUAN.md` diperbarui
