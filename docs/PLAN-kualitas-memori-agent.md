# Plan: kualitas memori engram untuk agent koding

Status: usulan, 9 Desember 2026. Ditulis dari sudut pandang agent (Claude Code) yang
memakai engram tiap sesi di VOLTUNES/BACKEND, setelah perbaikan latensi v0.8.0.
Pembaca: engineer atau model AI yang akan mengimplementasikan di repo ENGRAM. Semua
nama berkas relatif terhadap akar repo. Komentar kode dan pesan commit berbahasa
Indonesia (konvensi repo).

## 0. Ringkasan masalah dan urutan kerja

Hubungan dengan `docs/PLAN-KURASI-MEMORI.md` (kurasi manual): plan ini melengkapinya,
bukan menggantikan. Keputusan pengguna di sana **tetap berlaku**: *nama + alias unik per
subjek adalah identitas entitas; rename ke nama milik entitas lain = merge*. F1 di bawah
dirancang di dalam aturan itu (lihat catatan di F1). F3 beririsan dengan butir P1 1.5–1.6
(edit/tolak fakta) dan 1.9 (audit log) plan lama; implementasikan dengan mekanisme
`curate.rs` dan `subject_lock` yang sudah ada, jangan buat jalur kurasi kedua.

Setelah v0.8.0, hook konteks awal sesi dan file-context sudah berjalan (1,6 dtk dan
0,7 dtk). Yang tersisa adalah masalah **isi**: konteks yang disuntikkan memuat fakta
salah alamat, pelajaran yang keliru tanpa jalan koreksi, kategori fakta ngawur, dan
indeks observasi yang hanya berisi hari ini. Lima fitur di bawah menyelesaikan itu.

| # | Fitur | Dampak bagi agent | Ukuran |
|---|---|---|---|
| F1 | Entitas proyek dibedakan per path, bukan per nama folder | Hilangkan fakta ADEMBRO di konteks VOLTUNES | sedang |
| F2 | Validasi kategori fakta saat ekstraksi | Hilangkan `afiliasi_politik` untuk "dikelola oleh" | kecil |
| F3 | Pelajaran bisa diarsipkan/dikoreksi lewat API & MCP | Agent bisa membuang konvensi yang salah | kecil |
| F4 | Pelajaran hanya dari keputusan, bukan dari usulan | Cegah "usulan A" tercatat sebagai aturan padahal diputuskan B | sedang |
| F5 | Indeks observasi di konteks awal: campuran terbaru + penting | Aturan lama yang masih berlaku ikut tampil | kecil |

Kerjakan berurutan F1 → F3 → F2 → F5 → F4. F1 paling berdampak dan menyentuh skema;
F3 cepat dan langsung terpakai agent; F4 paling bergantung pada prompt LLM sehingga
paling berisiko, dikerjakan terakhir.

Setiap fitur wajib: tes otomatis yang **gagal tanpa perubahan dan lolos dengan
perubahan** (pola yang dipakai untuk bug `array::any(NONE)` di
`crates/memory-server/src/tests.rs::hook_session_lifecycle_inject_and_file_context`),
dan tidak boleh menjalankan migrasi destruktif pada vault pengguna tanpa backup
(`engram backup`).

---

## F1. Entitas proyek per path, bukan per nama folder

### Gejala yang diamati
`who_is(name="BACKEND")` pada subjek `pamungkas-jayuda` mengembalikan entitas
`BACKEND/` (id `01m6nm75vkn38jnb00nd0v3d61`, alias `area BACKEND/`) dengan fakta:

- "BACKEND/ tech_stack berbasis Rust, Axum 0.7, Tokio, SQLx 0.7, MySQL"
- "BACKEND/ tech_stack menggunakan Argon2, JWT, Redis (deadpool-redis)"
- "BACKEND/ berjalan di porta 8080"
- "BACKEND/ menggunakan kontainer produksi rust:1.88-bookworm ke debian:bookworm-slim"
- "BACKEND/ tersambung ke frontend/src/lib/api.ts, filter-utils.ts, TransactionFilterBar.tsx"

Diverifikasi ke disk: semua itu milik `/Users/jayuda/Documents/PROJECT/ADEMBRO/backend`
(Cargo.toml: axum 0.7, sqlx 0.7, argon2, deadpool-redis; Dockerfile: rust:1.88-bookworm,
EXPOSE 8080; frontend ADEMBRO punya TransactionFilterBar.tsx). Repo di
`/Users/jayuda/Documents/PROJECT/VOLTUNES/BACKEND` adalah kumpulan repo Go `api-*` dan
Rust `api-ml-*` dengan axum 0.8. Delapan fakta ini sudah ditolak manual lewat
`compact(mode=apply, fact_rejections=[...])`, tetapi akan muncul lagi pada ekstraksi
berikutnya selama akar masalahnya ada.

### Dugaan akar masalah (wajib diverifikasi dulu)
1. `memory_core::project::detect_project` (`crates/memory-core/src/project.rs`)
   memberi `ProjectId.name` = basename folder git. Dua repo berbeda dengan basename
   sama (`backend`, `BACKEND`, `frontend`, `api`) mendapat nama proyek yang sama.
2. Entitas dicari dan digabung lewat `alias_keys` yang dinormalisasi
   (`memory_store::alias_keys` → `memory_core::text::normalize`). Periksa apakah
   `normalize("BACKEND/")`, `normalize("backend")`, dan `normalize("area BACKEND/")`
   bertemu di kunci yang sama. Lihat juga `entity_auto_merge = 0.9` di `[pipeline]`
   (`memory.toml`) dan jalur auto-merge entitas di `crates/memory-extract`
   (cari `entity_auto_merge`): embedding "BACKEND/" vs "backend" hampir pasti ≥ 0,9.
3. `ensure_project_alias` di `crates/memory-extract/src/session.rs` menempelkan alias
   worktree ke entitas proyek pertama yang cocok nama, tanpa memeriksa path.

Langkah verifikasi: tulis tes unit yang membuat dua `Session` dengan `cwd`
`/tmp/a/backend` dan `/tmp/b/backend`, jalankan `summarize` berisi fakta tech stack
berbeda, lalu pastikan saat ini keduanya jatuh ke satu entitas (tes harus **gagal**
sebelum fix). Tes ini menjadi tes regresi F1.

### Batasan desain (keputusan pengguna 30 Nov 2026, PLAN-KURASI-MEMORI.md)
Nama tetap identitas entitas. Jadi solusinya BUKAN mengganti identitas dengan path,
melainkan: (a) memastikan dua repo berbeda tidak pernah mendapat **nama** yang sama,
dan (b) memakai `project_key` hanya sebagai petunjuk resolver dan penjaga auto-merge.
Merge manual oleh pengguna (`curate`, UI) tetap mengikuti aturan nama.

### Desain
1. **Nama proyek unik per path; `project_key` sebagai petunjuk, bukan identitas.**
   - Tambahkan ke `ProjectId` field `key: String` = path akar yang dinormalisasi
     (huruf kecil, pemisah `/`, tanpa trailing slash, `$HOME` diganti `~`), mis.
     `~/documents/project/voltunes/backend`. Untuk cwd di luar git tetap pakai cwd.
   - `Session`, `Episode`, `Lesson`, `ProjectMeta` mendapat field baru
     `project_key: Option<String>` (serde default None agar data lama tetap terbaca).
     `ProjectMeta` sudah punya `project_key`; samakan definisinya dengan kunci path ini
     dan catat di komentar bila semantiknya berubah.
   - Hook `context`, `session-init`, `observation`, `summarize`, `file-context`
     (`crates/memory-server/src/hooks.rs`, `HookIn`) menerima `project_key` dari CLI.
     CLI (`apps/memory-cli/src/hook.rs::project_fields`) mengisi dari `detect_project`.
     Bila client lama tidak mengirim `project_key`, server menurunkannya dari `cwd`.
2. **Entitas proyek disambung lewat `ProjectMeta`, bukan lewat nama.**
   - Tabel `project_meta` menjadi sumber kebenaran pemetaan `project_key → entity_id`.
     Tambahkan field `entity_id: Option<String>` ke `ProjectMeta` dan index
     `DEFINE INDEX project_meta_entity ON project_meta FIELDS subject, entity_id`
     di `crates/memory-store/src/migrations.rs` (versi skema baru, `IF NOT EXISTS`).
   - Saat ekstraksi episode dari sesi yang punya `project_key`, entitas pelaku untuk
     fakta berkategori `tech_stack`, `arsitektur`, `infrastruktur`, `komponen`
     ditautkan ke entitas yang ditunjuk `project_meta[project_key].entity_id`. Bila
     belum ada, buat entitas baru dengan `name` = nama yang terbaca manusia dan
     **tidak bertabrakan**: basename bila belum dipakai entitas proyek lain dengan
     `project_key` berbeda; bila bertabrakan, pakai dua segmen terakhir path
     (`VOLTUNES/BACKEND`, `ADEMBRO/backend`); bila masih bertabrakan, tiga segmen.
     Nama basename yang sudah terpakai entitas lain **tidak** ditambahkan sebagai alias
     (alias unik per subjek, aturan plan kurasi). Simpan pemetaan `project_key →
     entity_id` di `project_meta`.
   - Auto-merge entitas (`entity_auto_merge`, embedding ≥ 0,9) dan resolver alias
     **tidak boleh** menggabungkan atau menyamakan dua entitas `kind == Project` yang
     dipetakan ke `project_key` berbeda, walau namanya mirip (`BACKEND/` vs `backend`).
     Tambahkan penjaga eksplisit di jalur merge dengan komentar alasan. Merge manual
     lewat `entities/merge`/`curate` tetap diizinkan dan mengikuti aturan nama: setelah
     merge manual, kedua `project_key` menunjuk satu `entity_id`.
   - Entitas proyek yang **sudah ada** dan ternyata campuran (kasus `BACKEND/`):
     sediakan aksi kurasi `split_project_entity(entity_id, project_key)` yang membuat
     entitas baru untuk satu `project_key` dan memindahkan episode/fakta yang
     `project_key`-nya cocok. Ini irisan dengan butir *unmerge* (1.4) plan kurasi;
     cukup implementasikan varian khusus proyek ini dulu.
3. **Pencarian tetap ramah nama.** `project_names` (`crates/memory-store/src/repo.rs`)
   dan `InjectOpts.project` tetap menerima nama (`BACKEND`), tetapi bila `project_key`
   ikut dikirim, filter episode memakai `project_key` dulu dan nama hanya sebagai
   fallback untuk episode lama yang `project_key`-nya NULL.
4. **Migrasi data lama (opsional, job terpisah).** Job `backfill_project_key`:
   untuk episode dengan `project_key` NULL, isi dari `session.cwd` bila sesi masih
   ada. Yang tidak bisa dipetakan dibiarkan NULL. Jalankan hanya lewat
   `engram maintenance` eksplisit, bukan otomatis saat upgrade.

### Kriteria selesai
- Tes regresi dua repo `backend` menghasilkan dua entitas proyek berbeda dengan
  fakta tech stack masing-masing.
- Tes: `ensure_project_alias` tidak menempelkan alias ke entitas yang `project_key`-nya
  berbeda.
- Tes: `context` hook untuk `project_key` A tidak memuat fakta entitas B.
- `cargo test -p memory-core -p memory-store -p memory-extract -p memory-server` hijau.
- Dokumentasi di `docs/` menjelaskan `project_key` dan cara memperbaiki pemetaan
  manual lewat API `projects/meta`.

---

## F2. Validasi kategori fakta saat ekstraksi

### Gejala
Fakta "BACKEND/ dikelola oleh Pamungkas Jayuda" berkategori `afiliasi_politik`.
Fakta "berkolaborasi dengan tim bisnis" dan "mempertahankan YouTube/Facebook/LinkedIn"
untuk entitas diri juga `afiliasi_politik`. Kategori ini masuk kelompok
"saling-eksklusif" (`crates/memory-core/src/model.rs:646`, `reconcile.rs:275`),
sehingga fakta ngawur bisa **menutup** fakta lain yang benar saat rekonsiliasi.

### Akar masalah
`FactOut.category` (`crates/memory-extract/src/llm_types.rs`) adalah `String` bebas.
Prompt (`crates/memory-extract/src/prompts.rs` baris ~52–54) mendaftar kategori, tetapi
tidak ada validasi setelah LLM menjawab, dan skema JSON tidak membatasi nilainya.

### Desain
1. Buat `enum FactCategory` di `memory-core` dengan varian sesuai daftar prompt
   (teknis: `arsitektur, tech_stack, konvensi_kode, aturan_bisnis, bug_fix,
   infrastruktur, workflow, preferensi_tool, proyek, komponen`; personal:
   `afiliasi_politik, tempat_tinggal, pekerjaan, pendidikan, status_pernikahan, agama,
   usaha, kesehatan, hobi, kepemilikan, peristiwa`) plus `lainnya`. Implementasikan
   `FromStr` yang toleran (huruf kecil, spasi→`_`, sinonim umum seperti `teknologi`→
   `tech_stack`). Simpan di DB tetap sebagai string snake_case agar data lama kompatibel.
2. Di `FactOut`, biarkan `category: String` untuk parsing longgar, tetapi tambahkan
   langkah normalisasi di pipeline sebelum `put_fact`: nilai yang tidak dikenal →
   `lainnya` dan `confidence` dikalikan 0,8 (konstanta bernama, dengan komentar).
3. **Aturan konsistensi pelaku–kategori**: bila entitas pelaku `kind` adalah
   `Project`/`Component`/`Org`/`Tool`, kategori personal (`afiliasi_politik`,
   `status_pernikahan`, `agama`, `kesehatan`, `tempat_tinggal`, `pendidikan`,
   `hobi`) **tidak valid** → petakan ke `lainnya` (atau `workflow` untuk predikat
   "dikelola oleh", "dikerjakan oleh"). Sebaliknya untuk pelaku `Person`, kategori
   `tech_stack`/`komponen` dipetakan ke `preferensi_tool`.
4. Tambahkan `enum` kategori ke `json_schema` yang dikirim ke LLM (`json_mode =
   "json_schema"` sudah aktif di memory.toml) agar LLM dipaksa memilih dari daftar.
5. Tambah skrip/job `recategorize` (maintenance, dry-run default) yang menerapkan
   aturan 3 ke fakta yang sudah ada dan mencetak berapa yang berubah.

### Kriteria selesai
- Tes unit: `("BACKEND/", Project, "dikelola oleh", "afiliasi_politik")` →
  `workflow`; `("Pamungkas", Person, "menggunakan", "tech_stack")` → `preferensi_tool`;
  kategori asing → `lainnya` dengan confidence turun.
- Tes pipeline (`pipeline_tests.rs`) dengan jawaban LLM palsu berkategori salah
  menghasilkan fakta tersimpan dengan kategori yang sudah dinormalisasi.
- Dry-run `recategorize` pada vault pengguna dilaporkan di PR (jumlah fakta terdampak).

---

## F3. Pelajaran (lesson) bisa diarsipkan dan dikoreksi

### Gejala
Konteks awal sesi memuat `[konvensi] Engram sebagai sumber utama, MEMORY.md sebagai
indeks`. Itu usulan awal agent yang **tidak diterapkan**; keputusan akhirnya
sebaliknya. Tidak ada cara memperbaikinya: route `/api/subjects/{s}/lessons` hanya
`get` (`crates/memory-server/src/api.rs:38`), MCP tidak punya tool untuk lesson, dan
`compact` hanya menyentuh episode/fakta. Agent terpaksa menyimpan koreksi lewat
`remember`, yang tidak menghapus pelajaran lama dari konteks.

### Desain
1. **API**: tambah `PATCH /api/subjects/{s}/lessons/{id}` dengan body
   `{status?: "active"|"archived", title?, detail?, kind?, note?}` dan
   `DELETE /api/subjects/{s}/lessons/{id}` (= set `archived`, non-destruktif; `Lesson`
   sudah punya `status` dengan nilai `active|archived|promoted`). Tambah field
   `archived_reason: Option<String>` dan `curated_at` ke `Lesson` (serde default).
2. **Store**: `Repo::update_lesson_status(id, status, reason)` dan
   `Repo::get_lesson(id)`. Pelajaran `archived` tidak ikut `list_lessons(status=
   Some("active"))`, jadi otomatis hilang dari `inject_context` dan `project_context`.
3. **Dedup setelah arsip**: `distill` (`crates/memory-extract/src/distill.rs:161`)
   membuat lesson baru lewat `put_lesson` dengan dedup `title_key`. Bila sebuah
   `title_key` pernah diarsipkan dengan `archived_reason` berawalan `salah:`,
   `distill` **tidak boleh** menghidupkannya kembali; cukup tambah `occurrences` pada
   record arsip. Tes: arsipkan, jalankan distill dengan evidence serupa, pastikan
   status tetap `archived`.
4. **MCP**: tool baru `curate_lesson(id, action: "archive"|"restore"|"edit",
   reason?, title?, detail?)` di `crates/memory-server/src/mcp.rs`, profil `full` dan
   `coding`. Tool `recall`/`project_context` menampilkan `lesson_id` di setiap baris
   pelajaran (format `ls:<id>`), sejajar dengan `ep:<id>` untuk episode, agar agent bisa
   merujuknya.
5. **UI desktop**: daftar pelajaran per proyek dengan tombol arsip (opsional, bisa PR
   terpisah).

### Kriteria selesai
- Tes server: PATCH → `archived` → `GET lessons?project=X` tidak memuatnya → hook
  `context` tidak memuatnya.
- Tes distill tidak menghidupkan kembali pelajaran yang diarsipkan sebagai `salah:`.
- Tool MCP `curate_lesson` tercantum di `tools/list` dan tes MCP memanggilnya.

---

## F4. Pelajaran hanya dari keputusan, bukan dari usulan

### Gejala
Lihat F3. Dalam transkrip, agent menulis "Pilihan saya: engram sebagai sumber,
MEMORY.md hanya indeks pendek" sebagai **usulan**, pengguna lalu memutuskan lain.
Ekstraktor mengangkatnya menjadi `[konvensi]`.

### Desain
1. **Prompt ekstraksi sesi** (`crates/memory-extract/src/prompts.rs`, bagian
   `decisions` nomor 9 dan tempat lesson diturunkan): tambahkan instruksi eksplisit:
   - Usulan, opsi, rekomendasi, atau pertanyaan dari **asisten** bukan keputusan.
     Keputusan hanya bila (a) pengguna menyetujui/menginstruksikan, atau (b) asisten
     melaporkan sudah **melakukannya** dan tidak dibatalkan di giliran berikutnya.
   - Tambahkan field `decided_by: "user" | "assistant_executed" | "proposal"` dan
     `evidence_quote` pada keluaran `decisions`. `proposal` tidak menjadi lesson dan
     tidak menjadi fakta `konvensi_kode`/`aturan_bisnis`; boleh tetap menjadi episode
     `obs_type = "usulan"` berbobot rendah.
2. **Pelabelan peran dalam transkrip**: pastikan `claude_transcript` di
   `apps/memory-cli/src/hook.rs` dan `TurnEnd` membedakan `user_text` dan
   `assistant_text` sampai ke prompt LLM (prefiks `PENGGUNA:` / `ASISTEN:`), bukan
   digabung. Verifikasi dengan membaca `summarize_turn` di `session.rs`.
3. **Sinyal pembatalan**: bila giliran berikutnya dalam sesi yang sama berisi
   keputusan dengan topik sama (kemiripan embedding judul ≥ 0,85) dan `decided_by =
   user`, keputusan `proposal` sebelumnya diberi `status = superseded`. Pakai
   mekanisme `superseded_by` yang sudah ada di fakta.
4. **Few-shot**: tambahkan satu contoh negatif ke `few_shot_examples` (usulan asisten
   yang ditolak pengguna) dan satu contoh positif (asisten melaporkan "sudah saya
   terapkan"). Simpan sebagai fixture tes.

### Kriteria selesai
- Tes pipeline dengan transkrip buatan: asisten mengusulkan A, pengguna memilih B →
  hanya B menjadi lesson/fakta; A menjadi episode `usulan` atau tidak ada.
- Tes: asisten "sudah menerapkan C" tanpa bantahan → C menjadi keputusan.
- Evaluasi manual pada 20 sesi terakhir vault pengguna (skrip `scripts/eval-lessons.sh`,
  dry-run): laporkan berapa lesson yang akan berubah status. Lampirkan di PR.

---

## F5. Indeks observasi konteks awal: campuran terbaru dan penting

### Gejala
Konteks awal sesi memuat 30 observasi dan **semuanya** dari hari yang sama
(2026-12-09), karena `inject_context` (`crates/memory-retrieve/src/inject.rs`)
mengambil `list_episodes(newest_first, limit=(n_obs+n_sess)*2+10)` lalu memotong.
Keputusan penting minggu lalu (mis. aturan harga ekspedisi, konvensi umur ayam) tidak
pernah muncul kecuali agent memanggil `recall`.

### Desain
1. Bagi kuota `observations` (default 30) menjadi tiga keranjang dengan konstanta
   bernama di `InjectConfig` (serde default agar memory.toml lama tetap valid):
   - `recent` 50%: observasi terbaru apa pun jenisnya (perilaku sekarang).
   - `decisions` 30%: episode `obs_type IN (keputusan, pelajaran, konvensi)` terbaru
     dalam 90 hari, **di luar** yang sudah masuk `recent`, urut terbaru.
   - `frequent` 20%: episode dengan `retelling`/`mention_count` tertinggi dalam proyek
     (yang sering dirujuk = penting). Butuh kolom agregat; bila belum ada, hitung dari
     `episode.entity_ids`/`retellings` yang sudah ada di store.
2. Render tiap keranjang sebagai sub-bagian (`### Terbaru`, `### Keputusan & aturan`,
   `### Sering dirujuk`) dengan format baris `index_line` yang sama. `reduce()` memangkas
   `recent` dulu, lalu `frequent`, dan `decisions` terakhir.
3. Pelajaran (`## Konvensi & jebakan proyek`) saat ini maksimal 10 tanpa urutan yang
   jelas; urutkan `occurrences DESC, updated_at DESC` dan tampilkan `ls:<id>` (F3).
4. Prinsip kerja (`## Prinsip kerja`): filter yang relevansinya < 0,45 terhadap nama
   proyek dibuang (saat ini tiga teratas tampil walau tidak relevan, mis. prinsip egui
   di proyek backend). Bila tidak ada yang lolos, bagian ini dihilangkan.

### Kriteria selesai
- Tes `inject_context` dengan 60 episode: 40 hari ini + 20 keputusan lama → keluaran
  memuat keputusan lama di bagian `Keputusan & aturan`.
- Tes `max_chars` kecil (600) tetap lolos (`reductions > 0`, bagian keputusan dipangkas
  terakhir).
- Tes prinsip tidak relevan (relevansi < 0,45) tidak dirender.

---

## Catatan untuk implementer

- **Jangan** mengubah dimensi embedding atau model; vault pengguna memakai bge-m3
  1024 dimensi dari llama-server lokal `127.0.0.1:8091`.
- **Jangan** menjalankan `build.sh` (commit, tag, notarisasi) atau migrasi pada vault
  pengguna; itu dilakukan pengguna. Uji pada salinan vault:
  `cp -R <vault>/db-skv <tmp>/db-skv` lalu `engram serve --config <toml uji> --no-worker`
  dengan `bind` port lain dan tanpa berkas `sync*.json`.
- Semua tes baru ikut pola `tests.rs` yang ada: server in-memory (`spawn(None)`),
  LLM palsu, tanpa jaringan.
- Perubahan skema lewat `migrations.rs` dengan `DEFINE ... IF NOT EXISTS`; field
  struct baru selalu `#[serde(default)]`.
- Cantumkan di CHANGELOG.md di bawah versi berikutnya, berbahasa Indonesia.
