# Plan pelaksanaan: menuntaskan `project_context` dan plan kualitas memori

Status: usulan, 9 Desember 2026, menunggu persetujuan. Belum ada kode yang diubah.
Pembaca: engineer atau model AI yang mengerjakan repo ENGRAM. Semua path relatif
terhadap akar repo. Komentar kode, pesan commit, dan CHANGELOG berbahasa Indonesia.

Dokumen ini adalah **plan pelaksanaan**. Spesifikasi desain F1–F5 tetap di
`docs/PLAN-kualitas-memori-agent.md` (disebut "plan kualitas") dan tidak diulang di
sini; yang ada di sini: (a) temuan baru pada `project_context` yang belum tercakup
plan kualitas, (b) koreksi atas plan kualitas setelah dicek ke kode, (c) urutan kerja,
tugas per berkas, tes, dan kriteria selesai untuk semuanya.

## 1. Ruang lingkup

| Bagian | Isi | Sumber spesifikasi |
|---|---|---|
| A | Perbaikan isi keluaran tool `project_context` (PC1–PC9) | dokumen ini, §3 |
| B | Lima fitur kualitas F1–F5 | `docs/PLAN-kualitas-memori-agent.md` |
| C | Pembersihan data vault pengguna dan dokumentasi | dokumen ini, §6 fase 7 |

Di luar lingkup: fitur agent-beacon (`docs/PLAN-fitur-agent-beacon.md`), UI desktop
untuk pelajaran (F3 butir 5, PR terpisah), perubahan model atau dimensi embedding.

## 2. Bukti: keluaran `project_context` hari ini

Panggilan MCP `project_context(project="ENGRAM", task=..., budget=5000)` pada vault
pengguna, 9 Des 2026 (v0.8.0). Yang sampai ke agent:

| Gejala | Contoh nyata dari keluaran |
|---|---|
| Yang tampil JSON `structuredContent`, bukan teks `context` | Tidak ada judul bagian, tidak ada urutan "konvensi dulu"; ±9.000 token padahal `budget=5000` |
| Keputusan proyek lain ikut masuk | 420 celah SQL injection (VOLTUNES), metrik biaya pakan (`api-ml-analisapakan`), obfuscation iOS, BLoC `chick-mobile-app`, ID stock opname |
| Fakta milik entitas lain | "Tabular terintegrasi dengan Engram" dalam 4 varian; "Pamungkas Jayuda memeriksa server engram" |
| Fakta keadaan sesaat yang sudah basi | "dideploy ke versi v0.3.0", "memiliki bug episode project kosong", "memiliki patch pada working tree", "macet konteks ~75 dtk" |
| Kategori di luar daftar | `kelemahan`, `keunggulan`, `latensi_konteks`, `masalah_operasional`, `fitur` |
| Pelajaran tidak terkait | "Bedakan atribut versi Android", "Bedakan atribut versi iOS" |
| Prinsip tidak relevan dan kembar | komisi agen, WCAG AA; dua prinsip `updated_at` yang hampir sama |
| Indeks episode hanya satu tanggal | 13 dari 15 baris bertanggal 06-12; tidak ada sesi 09-12 (perbaikan latensi v0.8.0) |
| Alias entitas tercemar | `src/engram.rs`, `aplikasi desktop di 127.0.0.1:7878`, `/Applications/engram.app` |
| Stack anggota grup ngawur | LLM-MEMORY: `repo_bundle::known_roots`, `quick_share_state` |

## 3. Bagian A: temuan `project_context` dan akar masalahnya

Fungsi utama: `Retriever::project_context_with`
(`crates/memory-retrieve/src/tools.rs:561`), dipanggil dari MCP
(`crates/memory-server/src/mcp.rs:595`) dan API (`crates/memory-server/src/api.rs:599`).

### PC1. Anggaran dan urutan hanya berlaku pada teks, bukan pada `structuredContent`
- Kode: `text_result` (`mcp.rs:529`) mengirim teks dan `structuredContent`;
  `call_tool` (`mcp.rs:544`) hanya memotong `content[0].text`. Objek `slim`
  (`mcp.rs:602-620`) memuat sampai 40 fakta, 15 keputusan, 8 prinsip teks penuh,
  tanpa batas.
- Akibat: klien yang menampilkan `structuredContent` (teramati di Claude Code pada
  sesi ini) tidak pernah melihat teks yang sudah diurutkan dan dipangkas.
- Perbaikan: `structuredContent` untuk `project_context` menjadi
  `{project, found, context, refs}`; `context` adalah teks yang sama, `refs` hanya
  berisi ID butir **yang lolos render** (`facts`, `lessons`, `episodes`,
  `principles`, `entity_id`). Pagar anggaran di `call_tool` juga mengukur
  `structuredContent` terserialisasi. Hal yang sama diterapkan pada `recall`
  (sudah punya `context`; pangkas daftar ke butir yang dirender).
- Yang belum diverifikasi: perilaku klien lain (Antigravity, Cursor, Gemini CLI).
  Rancangan di atas aman untuk kedua kemungkinan.

### PC2. Keputusan bocor dari proyek lain
- Kode: `tools.rs:616` menambahkan `episodes_mentioning(ent.id, 20)` ke `ep_list`
  tanpa memeriksa proyek episode, dan query itu `ORDER BY time_start ASC`
  (`crates/memory-store/src/repo.rs:435`), jadi 20 episode **tertua**. Lalu
  `tools.rs:682-688` mengambil `decisions` dari semua isi `ep_list`.
- Perbaikan: pisahkan `own_eps` (episode yang `project`-nya cocok, atau tanpa proyek
  tetapi lolos uji `belongs` di `tools.rs:641`) dari `mention_eps` (proyek lain yang
  menyebut entitas). Keputusan, bukti fakta (`proj_ep_ids`), dan berkas basi hanya
  dari `own_eps`. `mention_eps` boleh masuk indeks episode maksimal 3 baris, dengan
  label proyek asalnya. Tambah `episodes_mentioning_recent` (urut terbaru) di store.

### PC3. Fakta: pelaku lain, kembar, dan keadaan sesaat
- Kode: `facts_for_entity` (`repo.rs`, "pelaku atau objek") dipakai `who_is_entity`
  (`tools.rs:239`), hasilnya dipakai mentah di `tools.rs:657-662`.
- Perbaikan di lapis render (tanpa mengubah data):
  1. Fakta dengan pelaku = entitas proyek lebih dulu; fakta di mana proyek hanya
     objek dibatasi 5 dan ditaruh di sub-bagian "Disebut oleh proyek/entitas lain".
  2. Buang kembar: dua pernyataan dengan
     `memory_core::text::semantic_text_similarity >= 0,9` disatukan, yang terbaru
     dipertahankan.
  3. Urutan: prioritas kategori (`arsitektur`, `tech_stack`, `konvensi_kode`,
     `aturan_bisnis`, `infrastruktur`, `workflow`, lalu sisanya), di dalamnya
     `valid_from` terbaru dulu. Kategori `bug_fix` lebih tua dari 30 hari turun ke
     akhir.
  4. Baris fakta memuat `f:<id>` agar agent bisa menolaknya lewat
     `compact(fact_rejections)`.
- Akar di ekstraksi (keadaan sesaat tercatat sebagai fakta berlaku, kategori liar)
  ditangani F2; lihat tambahan F2 di §4.

### PC4. Pelajaran tidak terkait (akar belum pasti, diagnosis dulu)
- Dugaan 1: `Store::project_names` (`repo.rs:558`) memasukkan **semua alias**
  entitas `Project` **atau `Org`**, lalu `project_variants` menambah segmen terakhir;
  alias tercemar memperluas filter `project IN [...]`.
- Dugaan 2: pelajaran memang tersimpan dengan `project` yang salah saat dibuat.
- Langkah: di salinan vault, ambil lesson `dd98ffaf49c137af0f91f6848a`,
  `c2338f056e98c691e8019de3d9`, `05f0ae4f66888cece342abeb90`; catat `project` dan
  `evidence`. Dugaan 1 benar → cukup PC7. Dugaan 2 benar → akar di F1/F4, jalan
  keluar manual lewat F3.

### PC5. Prinsip tanpa ambang relevansi dan tanpa dedup
- Kode: `tools.rs:608` dan `tools.rs:708` (`take(8)`), render `take(5)`
  (`tools.rs:888`); `inject.rs:215` (`take(3)`). Tidak ada ambang.
- Perbaikan: satu fungsi `Retriever::relevant_principles(subject, situation, max)`
  dengan ambang `retrieval.principle_min_relevance` (bawaan 0,45, serde default) dan
  dedup kosinus ≥ 0,92. Dipakai `project_context` dan `inject_context` (menggantikan
  F5 butir 4). Bila embedding gagal: `project_context` menghilangkan bagian prinsip;
  `inject_context` mempertahankan fallback urutan keyakinan yang ada, dibatasi 2.

### PC6. Indeks episode hanya yang terbaru
- Kode: `tools.rs:707` `ep_list.iter().take(15)` dari daftar yang 25 pertamanya
  terbaru. Masalah yang sama dengan F5 pada `inject.rs:186`.
- Perbaikan: modul baru `crates/memory-retrieve/src/select.rs` berisi pemilih
  berkeranjang (terbaru / keputusan-aturan / sering dirujuk) yang dipakai F5 dan
  `project_context`. Bila `task` diisi, keranjang pertama diurut skor recall.
- Diagnosis terpisah: mengapa sesi 9 Des tentang ENGRAM tidak muncul. Periksa nilai
  `project` pada episode hari itu (mungkin tersimpan dengan nama lain).

### PC7. Alias tercemar memperluas nama proyek
- Perbaikan baca: fungsi `memory_core::project::is_project_like_alias` (menolak path
  berkas, path absolut, URL/host:port, frasa lebih dari 3 kata); `project_names`
  hanya memakai alias yang lolos, dan hanya entitas `Project` (bukan `Org`, kecuali
  nama persis sama).
- Perbaikan tulis: resolver tidak menambahkan alias seperti itu ke entitas
  `Project` (dikerjakan bersama penjaga F1).
- Alias yang sudah ada dibersihkan pengguna lewat `curate` (fase 7).

### PC8. Bagian grup: stack dan pelajaran
- Kode: `crates/memory-retrieve/src/group.rs:208-216` (`short_stack`).
- Perbaikan: tolak nilai stack yang memuat `::`, `(`, `_` di dalam satu kata tanpa
  spasi dan huruf kecil semua (pengenal kode), atau lebih dari 3 kata. Pelajaran
  grup hanya yang `occurrences >= 2` atau relevan dengan `task`.

### PC9. Tes anggaran menyeluruh
- Tes server: `project_context` dengan `budget=800` → panjang teks **dan** panjang
  `structuredContent` terserialisasi ≤ `800*4 + 400` karakter.

## 4. Koreksi terhadap plan kualitas (hasil pengecekan kode)

| Butir plan kualitas | Temuan | Keputusan untuk pelaksanaan |
|---|---|---|
| F1: "`ProjectMeta` sudah punya `project_key`; samakan definisinya" | Benar ada (`crates/memory-core/src/model.rs:1057`), tetapi artinya kunci **nama** dan menjadi dasar `project_meta_id`. Fungsi `project::project_key(name)` dipakai luas | Jangan ubah arti. Field baru bernama **`root_key`** (kunci path) di `ProjectId`, `Session`, `Episode`, `Lesson`, `ProjectMeta`. Semua sebutan `project_key` di F1 dibaca sebagai `root_key` |
| F1: migrasi skema | `SCHEMA_VERSION = 3` (`crates/memory-core/src/lib.rs:25`) | Naik ke 4, hanya `DEFINE ... IF NOT EXISTS` |
| F1: `ensure_project_alias` | Terkonfirmasi di `crates/memory-extract/src/session.rs:284`, tidak memeriksa path | Sesuai plan |
| F1: auto-merge | Terkonfirmasi di `crates/memory-extract/src/resolve.rs:282` | Penjaga dipasang di sini |
| F1: CLI | `project_fields` (`apps/memory-cli/src/hook.rs:280`) hanya mengembalikan nama dan worktree | Tambah `root_key` |
| F3: "`distill.rs:161` membuat lesson" | Baris itu jalur **promosi** ke prinsip | Cari pembuat lesson lewat pemanggil `lesson_by_key` (`repo.rs:399`) sebelum memasang aturan "jangan hidupkan lagi" |
| F3: route | Terkonfirmasi hanya `get` (`api.rs:38`); `Repo::get_lesson` sudah ada (`repo.rs:395`) | Tinggal `update_lesson_status` |
| F2: daftar kategori | Vault memuat `fitur`, `kelemahan`, `keunggulan`, `latensi_konteks`, `masalah_operasional` | Tambah sinonim: `fitur`→`komponen`; tiga berikutnya→`lainnya`. Tambah aturan: predikat keadaan sesaat ("memiliki bug", "mengalami", "dideploy ke versi", "memiliki patch") diberi kategori `bug_fix`/`peristiwa` sehingga tersaring `is_event_fact` atau turun di PC3 |
| F5 butir 4 | Tumpang tindih dengan PC5 | Dikerjakan sekali di fase 1 |
| Urutan F1 → F3 → F2 → F5 → F4 | F1 butuh kategori yang sudah tervalidasi (desain F1 butir 2 merutekan fakta berdasarkan kategori) dan satu-satunya yang mengubah skema | Urutan baru di §5 |

## 5. Urutan kerja dan alasannya

`Fase 0 → A (PC) → F3 → F5 → F2 → F1 → F4 → pembersihan`

1. Bagian A, F3, F5 tidak menyentuh skema dan tidak bergantung pada LLM; hasilnya
   langsung terasa di setiap sesi. A dan F5 berbagi modul `select.rs`.
2. F2 sebelum F1 karena F1 merutekan fakta menurut kategori.
3. F1 paling besar dan satu-satunya dengan migrasi; dikerjakan setelah ada jaring tes
   dari fase sebelumnya.
4. F4 paling bergantung pada prompt, tetap terakhir.

Setiap fase = satu PR/commit tersendiri, bisa dirilis sendiri.

## 6. Fase dan tugas

Pola tes yang diikuti: `crates/memory-retrieve/src/tests.rs` (`setup()`, `IngestDoc`,
LLM palsu, mis. `project_context_and_project_scoped_recall` baris 173);
`crates/memory-server/src/tests.rs` (`spawn(None)`); `crates/memory-extract/src/pipeline_tests.rs`.
Setiap tes baru harus gagal sebelum perubahan dan lolos sesudahnya.

### Fase 0. Baseline dan diagnosis (kecil, tanpa perubahan kode produk)
| # | Tugas | Keluaran |
|---|---|---|
| 0.1 | Salin vault: `cp -R <vault>/db-skv <tmp>/db-skv`; jalankan `engram serve --config <toml uji> --no-worker` di port lain, tanpa `sync*.json` | Server uji |
| 0.2 | `scripts/eval-project-context.sh` (baru): memanggil `project_context` untuk daftar proyek (ENGRAM, VOLTUNES/BACKEND, TABULAR, DUCAD) dan mencetak metrik: jumlah keputusan dari proyek lain, fakta dengan pelaku bukan entitas proyek, kategori di luar daftar, prinsip di bawah ambang, jumlah tanggal berbeda di indeks, ukuran teks dan `structuredContent` | Angka baseline, dilampirkan di PR fase 1 |
| 0.3 | Jawab pertanyaan terbuka PC4 (project lesson Android/iOS) dan PC6 (project episode 9 Des) | Catatan singkat di PR |
| 0.4 | Verifikasi dugaan akar F1 dengan tes dua repo `backend` (plan kualitas F1 "Langkah verifikasi"); tes ditandai `#[ignore]` sampai fase 5 | Tes regresi F1 |

### Fase 1. Bagian A: `project_context` (sedang)
| # | Tugas | Berkas |
|---|---|---|
| 1.1 | Modul `select.rs`: `pick_index(eps, quotas, scores)` dengan keranjang terbaru/keputusan/sering dirujuk; tes unit | `crates/memory-retrieve/src/select.rs`, `lib.rs` |
| 1.2 | `episodes_mentioning_recent` (urut `time_start DESC`) | `crates/memory-store/src/repo.rs` |
| 1.3 | Pisahkan `own_eps` dan `mention_eps`; keputusan dan `proj_ep_ids` hanya dari `own_eps`; keputusan urut terbaru, dengan `task` urut kemiripan (PC2) | `crates/memory-retrieve/src/tools.rs` |
| 1.4 | Penyusunan fakta: pelaku dulu, objek maks. 5, dedup, prioritas kategori, `f:<id>` (PC3) | `tools.rs` |
| 1.5 | `relevant_principles` + `retrieval.principle_min_relevance` (PC5) | `tools.rs`, `crates/memory-core/src/config.rs`, `memory.toml.example` |
| 1.6 | Indeks episode memakai `pick_index` (PC6) | `tools.rs` |
| 1.7 | `is_project_like_alias`; `project_names` memakainya dan hanya `Project` (PC7) | `crates/memory-core/src/project.rs`, `repo.rs` |
| 1.8 | Saringan `short_stack` dan pelajaran grup (PC8) | `crates/memory-retrieve/src/group.rs` |
| 1.9 | `structuredContent` = `{project, found, context, refs}`; pagar anggaran mencakup structured; sesuaikan `recall` (PC1) | `crates/memory-server/src/mcp.rs` |
| 1.10 | `ProjectContext` menyimpan daftar ID yang dirender agar MCP dan API konsisten | `tools.rs` |

Tes (nama usulan):
- `project_context_excludes_decisions_of_other_projects`: dua proyek; episode proyek
  B menyebut entitas proyek A dan punya keputusan → tidak muncul di konteks A.
- `project_context_facts_actor_first_and_deduped`.
- `project_context_drops_irrelevant_principles`.
- `project_context_index_mixes_recent_and_older_decisions`.
- `project_names_ignores_file_like_aliases` (store) dan tes unit `is_project_like_alias`.
- `group_stack_rejects_code_identifiers`.
- Server: `project_context_structured_content_respects_budget`; perbarui tes yang
  membaca field `slim` lama (`crates/memory-server/src/tests.rs:216-219`).

Kriteria selesai: tes di atas hijau; `scripts/eval-project-context.sh` pada salinan
vault menunjukkan keputusan proyek lain = 0 untuk ENGRAM dan ukuran keluaran ≤
anggaran; tidak ada regresi latensi (`project_context` ENGRAM tidak lebih lambat dari
baseline + 10%).

Kompatibilitas: bentuk `structuredContent` berubah. Periksa pemakai: UI
(`crates/memory-server/ui/`), Tabular (`engram.rs`), OPERON (profil `OPERON_TOOLS`).
API HTTP `project-context` **tidak** diubah bentuknya (tetap `ProjectContext` penuh).
Catat di CHANGELOG sebagai perubahan keluaran MCP.

### Fase 2. F3: pelajaran bisa diarsipkan dan dikoreksi (kecil)
| # | Tugas | Berkas |
|---|---|---|
| 2.1 | `Lesson` + `archived_reason`, `curated_at` (`#[serde(default)]`) | `crates/memory-core/src/model.rs` |
| 2.2 | `update_lesson_status(id, status, reason)` | `crates/memory-store/src/repo.rs` |
| 2.3 | `PATCH` dan `DELETE /api/subjects/{s}/lessons/{id}`; lewat `curate.rs` dan `subject_lock`, tercatat di audit log kurasi | `crates/memory-server/src/api.rs`, `crates/memory-extract/src/curate.rs` |
| 2.4 | Temukan pembuat lesson (pemanggil `lesson_by_key`); `title_key` yang diarsipkan dengan alasan berawalan `salah:` tidak dihidupkan lagi, hanya `occurrences` bertambah | `crates/memory-extract/src/` (lokasi dipastikan saat mengerjakan) |
| 2.5 | Tool MCP `curate_lesson(id, action, reason?, title?, detail?)`, profil `full` dan `coding` (`CODING_TOOLS`, `mcp.rs:58`), dengan anotasi `destructiveHint=false`, `idempotentHint=true` | `crates/memory-server/src/mcp.rs` |
| 2.6 | Baris pelajaran memuat `ls:<id>` di `project_context` dan `inject_context` | `tools.rs:863`, `crates/memory-retrieve/src/inject.rs:92` |
| 2.7 | Instruksi agent bawaan menyebut `curate_lesson` | `crates/memory-server/src/install.rs` |

Tes: kriteria selesai F3 di plan kualitas (PATCH → hilang dari GET aktif dan dari
hook `context`; distill tidak menghidupkan lagi; tool tercantum di `tools/list`).

### Fase 3. F5: indeks observasi konteks awal (kecil)
| # | Tugas | Berkas |
|---|---|---|
| 3.1 | `InjectConfig` + kuota keranjang (`recent_pct=50`, `decisions_pct=30`, `frequent_pct=20`, `decisions_window_days=90`), serde default | `crates/memory-core/src/config.rs`, `memory.toml.example` |
| 3.2 | Query keranjang keputusan (`obs_type` keputusan/pelajaran/konvensi, 90 hari) dan sering dirujuk (`retell_count`) | `crates/memory-store/src/repo.rs` |
| 3.3 | `inject_context` memakai `pick_index`; render tiga sub-bagian; `reduce()` memangkas terbaru → sering dirujuk → keputusan | `crates/memory-retrieve/src/inject.rs` |
| 3.4 | Prinsip lewat `relevant_principles` (dari 1.5), tetap dalam batas waktu 1.200 ms yang ada | `inject.rs:207` |

Batasan: hook konteks awal sesi harus tetap ≤ ±1,6 dtk (angka v0.8.0). Query
tambahan dijalankan di dalam `try_join!` yang sama; ukur sebelum dan sesudah.
Tes: tiga kriteria selesai F5 di plan kualitas + perbarui
`hook_session_lifecycle_inject_and_file_context`.

### Fase 4. F2: validasi kategori fakta (kecil–sedang)
| # | Tugas | Berkas |
|---|---|---|
| 4.1 | `enum FactCategory` + `FromStr` toleran + sinonim (termasuk tambahan di §4) | `crates/memory-core/src/model.rs` |
| 4.2 | Normalisasi sebelum `put_fact`; aturan pelaku–kategori; konstanta penalti keyakinan 0,8 | `crates/memory-extract/src/process.rs` / `reconcile.rs` |
| 4.3 | `enum` kategori di skema JSON keluaran LLM | `crates/memory-extract/src/llm_types.rs`, `prompts.rs:52` |
| 4.4 | Aturan keadaan sesaat (lihat §4) di prompt + normalisasi | `prompts.rs`, pipeline |
| 4.5 | Job `recategorize` (dry-run bawaan) di `engram maintenance` | `crates/memory-jobs/`, `apps/memory-cli/src/main.rs` |

Tes: kriteria selesai F2 di plan kualitas + tes sinonim baru. Dry-run pada salinan
vault dilampirkan di PR.

### Fase 5. F1: entitas proyek per path (sedang–besar, satu-satunya migrasi)
| # | Tugas | Berkas |
|---|---|---|
| 5.1 | `ProjectId.root_key` + fungsi normalisasi path (`~`, huruf kecil, `/`) + tes unit | `crates/memory-core/src/project.rs` |
| 5.2 | Field `root_key: Option<String>` di `Session`, `Episode`, `Lesson`; `ProjectMeta` + `root_key`, `entity_id` | `crates/memory-core/src/model.rs` |
| 5.3 | Skema v4: index `project_meta` (`subject, entity_id`) dan (`subject, root_key`), `IF NOT EXISTS`; `SCHEMA_VERSION = 4` | `crates/memory-store/src/migrations.rs`, `crates/memory-core/src/lib.rs` |
| 5.4 | CLI mengirim `root_key`; `HookIn` menerimanya; server menurunkan dari `cwd` bila kosong | `apps/memory-cli/src/hook.rs:280`, `crates/memory-server/src/hooks.rs` |
| 5.5 | Resolusi entitas proyek lewat `project_meta[root_key].entity_id`; penamaan anti-tabrakan (1, 2, lalu 3 segmen path) | `crates/memory-extract/src/session.rs`, `resolve.rs` |
| 5.6 | Penjaga auto-merge dan alias antar entitas `Project` dengan `root_key` berbeda; tolak alias mirip berkas (PC7 sisi tulis) | `resolve.rs:282`, `session.rs:284` |
| 5.7 | Filter baca: `root_key` dulu, nama sebagai fallback untuk data lama | `repo.rs`, `inject.rs`, `tools.rs` |
| 5.8 | Aksi kurasi `split_project_entity(entity_id, root_key)` (API + MCP `curate`) | `crates/memory-extract/src/curate.rs`, `api.rs`, `mcp.rs` |
| 5.9 | Job `backfill_root_key` di `engram maintenance` (eksplisit, dry-run bawaan) | `crates/memory-jobs/` |
| 5.10 | Sinkronisasi: field baru ikut `memory-hub`/`repo_bundle` tanpa memutus klien lama; `root_key` berisi path lokal, jadi **tidak dikirim** ke hub tim (privasi, dan path berbeda per mesin) | `crates/memory-jobs/src/sync.rs`, `repo_hub.rs`, `crates/memory-hub/src/types.rs` |

Tes: aktifkan tes 0.4; kriteria selesai F1 di plan kualitas; tes migrasi v3 → v4 pada
vault buatan; tes sinkronisasi dua perangkat dengan path berbeda tetap menyatu lewat
nama.

Catatan 5.10 adalah hal baru yang tidak ada di plan kualitas: dua komputer pengguna
(sinkron lewat Google Drive/hub) punya path berbeda untuk repo yang sama. `root_key`
bersifat lokal per perangkat; pemetaan lintas perangkat tetap lewat nama entitas dan
remote git (`ProjectMeta.repo`). Bila remote git sama, dua `root_key` dipetakan ke
satu `entity_id`.

### Fase 6. F4: pelajaran hanya dari keputusan (sedang, berisiko prompt)
| # | Tugas | Berkas |
|---|---|---|
| 6.1 | Pastikan prefiks `PENGGUNA:` / `ASISTEN:` sampai ke prompt | `apps/memory-cli/src/hook.rs`, `crates/memory-extract/src/session.rs` |
| 6.2 | `decided_by` + `evidence_quote` pada keluaran keputusan; `proposal` tidak menjadi lesson/fakta konvensi | `llm_types.rs`, `prompts.rs`, pipeline |
| 6.3 | Pembatalan usulan oleh keputusan pengguna bertopik sama (kemiripan ≥ 0,85) | `session.rs` / `reconcile.rs` |
| 6.4 | Dua contoh few-shot sebagai fixture | `prompts.rs`, `pipeline_tests.rs` |
| 6.5 | `scripts/eval-lessons.sh` dry-run 20 sesi terakhir | `scripts/` |

Tes: kriteria selesai F4 di plan kualitas.

### Fase 7. Pembersihan data dan dokumentasi (dijalankan pengguna)
| # | Tugas |
|---|---|
| 7.1 | `engram backup`, lalu pada vault asli: `recategorize`, `backfill_root_key`, `split_project_entity` untuk `BACKEND/` (ADEMBRO vs VOLTUNES) |
| 7.2 | Kurasi alias entitas Engram (buang `src/engram.rs`, `/Applications/engram.app`, dst.); arsipkan pelajaran salah dengan `curate_lesson` |
| 7.3 | `compact(mode=candidates)` untuk fakta kembar Tabular–Engram dan fakta keadaan sesaat |
| 7.4 | `docs/PANDUAN.md`: bagian `root_key`, `curate_lesson`, bentuk baru keluaran `project_context`; `CHANGELOG.md` per fase |
| 7.5 | Jalankan ulang `scripts/eval-project-context.sh`; bandingkan dengan baseline 0.2 |

## 7. Validasi

Per fase (sama dengan CI, `.github/workflows/ci.yml`):

```bash
cargo fmt --all --check
cargo clippy --workspace --exclude memory-desktop --all-targets --locked
cargo test --workspace --exclude memory-desktop --locked
```

Cepat selama mengerjakan:

```bash
cargo test -p memory-retrieve            # fase 1, 3
cargo test -p memory-server              # fase 1, 2, 3, 5
cargo test -p memory-extract             # fase 2, 4, 5, 6
cargo test -p memory-core -p memory-store
```

Uji nyata hanya pada salinan vault (fase 0.1). Jangan jalankan `build.sh`, migrasi,
atau job maintenance pada vault pengguna; itu langkah pengguna di fase 7.

## 8. Risiko

| Risiko | Tingkat | Mitigasi |
|---|---|---|
| Bentuk baru `structuredContent` memutus pemakai (Tabular, OPERON, UI) | sedang | Cari pemakai sebelum fase 1.9; API HTTP tidak berubah; catat di CHANGELOG |
| F1 memecah entitas yang seharusnya satu (repo sama, path beda antar perangkat) | tinggi | 5.10: satukan lewat remote git; `root_key` tidak disinkronkan; merge manual tetap mengikuti aturan nama |
| Migrasi v4 pada vault besar memicu penulisan ulang (riwayat vlog bengkak 38 GB) | tinggi | Hanya `DEFINE INDEX IF NOT EXISTS`; backfill terpisah, eksplisit, berkelompok kecil, dry-run bawaan; jangan tulis ulang episode yang nilainya tidak berubah |
| Tambahan query membuat hook konteks melewati batas waktu klien (~2,5 dtk) | sedang | Query dalam `try_join!`; ukur di fase 3; kuota bisa dimatikan lewat config |
| Ambang prinsip 0,45 terlalu ketat/longgar untuk bge-m3 | sedang | Nilai di config; kalibrasi dengan skrip 0.2 pada 4 proyek |
| Dedup fakta 0,9 membuang fakta yang berbeda tipis | rendah | Hanya di lapis render; data tidak diubah |
| Perubahan prompt F4/F2 menurunkan kualitas ekstraksi lain | sedang | Fixture few-shot, `pipeline_tests.rs`, evaluasi dry-run sebelum rilis |
| Akar PC4 ternyata bukan dua dugaan di atas | rendah | Fase 0.3 mendahului perbaikan |

## 9. Perkiraan ukuran

| Fase | Ukuran | Perkiraan |
|---|---|---|
| 0 Baseline | kecil | 0,5 hari |
| 1 Bagian A | sedang | 2 hari |
| 2 F3 | kecil | 1 hari |
| 3 F5 | kecil | 1 hari |
| 4 F2 | kecil–sedang | 1–1,5 hari |
| 5 F1 | sedang–besar | 3–4 hari |
| 6 F4 | sedang | 2 hari |
| 7 Pembersihan + dokumen | kecil | 0,5 hari |
| Total | | ±11–13 hari kerja |

## 10. Kriteria selesai keseluruhan

- [ ] `project_context(ENGRAM)` pada salinan vault: 0 keputusan dari proyek lain, 0
      prinsip di bawah ambang, indeks memuat lebih dari satu tanggal, keluaran (teks
      dan structured) dalam anggaran.
- [ ] `who_is("BACKEND")` tidak lagi mencampur ADEMBRO dan VOLTUNES setelah fase 5 + 7.
- [ ] Agent bisa mengarsipkan pelajaran salah lewat MCP dan pelajaran itu tidak
      muncul lagi.
- [ ] Tidak ada kategori fakta di luar `FactCategory` pada ekstraksi baru.
- [ ] Konteks awal sesi memuat keputusan lama yang masih berlaku; latensi hook tidak
      naik lebih dari 10% dari v0.8.0.
- [ ] Usulan asisten yang ditolak pengguna tidak menjadi pelajaran.
- [ ] CI hijau di setiap fase; CHANGELOG dan `docs/PANDUAN.md` diperbarui.

## 11. Keputusan yang perlu dari pengguna

1. **Urutan**: plan kualitas meminta F1 dulu; dokumen ini mengusulkan A → F3 → F5 →
   F2 → F1 → F4 (alasan di §5). Setuju, atau tetap F1 dulu?
2. **Bentuk `structuredContent`** (PC1): ganti menjadi `{project, found, context,
   refs}` (usulan), atau pertahankan field lama dan hanya diberi batas?
3. **Nama field**: `root_key` untuk kunci path (usulan) agar tidak bertabrakan dengan
   `ProjectMeta.project_key` yang sudah ada.
