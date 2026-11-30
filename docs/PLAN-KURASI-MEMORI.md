# Plan: Kurasi Memori Manual (merge, edit, hapus, koreksi)

Status: P0 selesai (2026-11-30) · CRUD entitas (nama = identitas) selesai (2026-11-30) · sisa P1/P2 usulan

> **CRUD entitas, nama sebagai identitas** (keputusan pengguna 2026-11-30): nama + alias unik per subjek.
> Rename ke nama bebas = ID tetap, nama lama jadi alias. Rename/tambah alias ke nama milik entitas lain =
> merge menjadi satu ID (pemilik nama bertahan; entitas diri subjek selalu bertahan), dengan pratinjau.
> Terpasang: `update_entity`/`create_entity`/`duplicate_entities`/`merge_duplicate_group` di `curate.rs`;
> merge transaksional di bawah `subject_lock` (juga jalur review); kin kembar/ke-diri `retracted`; fakta
> rujukan-diri ditolak; review `entity_merge` yang menggantung dialihkan/ditutup; resolver memakai ulang
> entitas bernama sama lintas jenis dan tidak menempel alias milik entitas lain; sync: `merged` lengket,
> field kurasi dari `curated_at` terbaru, `removed_aliases`, `retracted` lengket, rujukan basi dialihkan
> setelah impor. Ini menyelesaikan 1.1, 1.2, 1.3, dan sebagian 2.5/2.6 di bawah.
> Belum: unmerge (1.4), edit/tolak fakta (1.5–1.6), forget (1.7), audit log (1.9), hapus/arsip entitas.

> P0 terpasang: `updated_at` + aturan sync, `Pipeline::merge_entities_manual`
> (`crates/memory-extract/src/curate.rs`), `POST /api/subjects/{s}/entities/merge`,
> `GET …/entities?q=`, tool MCP `curate`, tombol "Gabungkan ke…" di UI, dan CLI
> `engram entities find|merge [--apply]`. Kasus FOX sudah diterapkan: 10 entitas duplikat
> FOX/FOXLOGGER digabung ke `01m6n2hb3a32qketf33p01ym9q` (FOX).

## Latar belakang

Kasus pemicu: entitas proyek **FOX** (`01m6n2hb3a32qketf33p01ym9q`, alias `PROJECT/FOX`)
dan **`https://foxlogger.com`** (`01m6n2bthkd4v27jkf0htsadfw`, alias `FoxLogger`,
`API Foxlogger`, …) adalah hal yang sama, tetapi tersimpan sebagai dua entitas. Akibatnya
`project_context("FOXLOGGER")` dan `project_context("FOX")` memberi konteks yang berbeda,
dan fakta `Pamungkas Jayuda memiliki proyek FOXLOGGER` tercatat ganda di keduanya.

Saat ini engram **tidak punya jalur kurasi manual**. Semua penulisan dilakukan oleh
pipeline (ekstraksi LLM, consolidate, compact, dan auto-review). Pengguna hanya bisa:

- menyetujui atau menolak item review yang **dibuat sistem** (`POST /api/reviews/{id}`),
- menjalankan `compact` (merge, tutup, atau tolak **fakta**, serta rollup **episode**),
- menyimpan memori baru lewat `remember`.

`Pipeline::merge_entities` (`crates/memory-extract/src/review.rs:112`) sudah ada, tetapi
hanya bisa dipanggil lewat approve review `EntityMerge`. Kalau resolver tidak pernah membuat
review untuk sepasang entitas, keduanya tidak bisa digabung.

## Temuan teknis yang memengaruhi desain

1. **`Entity` dan `Fact` tidak punya `updated_at`.** Aturan sync
   (`crates/memory-jobs/src/sync.rs`) menyatakan: kalau tidak ada `updated_at`, *versi
   tarikan yang menang*. Akibatnya, merge, rename, atau edit yang dilakukan di laptop
   **bisa tertimpa balik** oleh snapshot perangkat lain atau server sync. Ini harus
   diperbaiki sebelum atau bersamaan dengan fitur kurasi. Kalau tidak, hasil kurasi tidak
   bertahan.
2. **Penghapusan tidak ikut tersinkron.** Fitur hapus atau lupakan perlu *tombstone*
   (status `deleted` dan `updated_at`), bukan `DELETE` fisik.
3. **`repoint_entity` hanya memindahkan** `fact.entity_id`, `fact.object_entity`, `kin`,
   dan `episode.entity_ids`. Yang belum ikut dipindahkan:
   - **`ProjectMeta`** (repo, tag, catatan), `lesson.project`, dan `episode.project`, yang
     memakai *string nama proyek*, bukan id entitas;
   - fakta duplikat setelah merge, misalnya dua fakta "memiliki proyek FOXLOGGER", tidak
     dideduplikasi.
4. Tidak ada **unmerge**, padahal `merged_into` tersimpan. Merge yang salah tidak bisa
   dibatalkan.
5. Nama kanonik bisa jelek (`https://foxlogger.com`), dan tidak ada cara untuk rename.

## Fitur yang diusulkan

Prioritas: **P0** = membuka kasus FOX, **P1** = kurasi dasar, **P2** = kenyamanan dan
kualitas.

### P0: Fondasi dan merge entitas

| # | Fitur | API | MCP | UI |
|---|-------|-----|-----|----|
| 0.1 | `updated_at` pada `Entity` & `Fact` (diisi tiap `put_*`, `patch`, dan `repoint`), dengan migrasi untuk record lama | — | — | — |
| 0.2 | **Merge entitas manual** `from → into` memakai `merge_entities` yang ada | `POST /api/subjects/{s}/entities/merge` | `curate` action `merge_entities` | tombol "Gabungkan ke…" di detail entitas |
| 0.3 | Merge juga menggabung **ProjectMeta** (`tags`, `notes`, `repo`) dan menambah alias proyek (`ensure_project_alias`) agar `project_context("FOXLOGGER")` dan `project_context("FOX")` mengarah ke entitas yang sama | (bagian dari 0.2) | | |
| 0.4 | Dedup fakta pasca-merge: fakta dengan `(predicate, object)` sama digabung memakai `merge_evidence` | (bagian dari 0.2) | | |
| 0.5 | Cari entitas by nama atau alias untuk memilih target merge | `GET /api/subjects/{s}/entities?q=fox` | `curate` action `find_entities` | kotak cari |

### P1: Kurasi entitas dan fakta

| # | Fitur | Catatan |
|---|-------|---------|
| 1.1 | **Rename entitas** dan atur nama kanonik | nama lama otomatis masuk alias; hitung ulang embedding |
| 1.2 | **Edit alias** (tambah/hapus) | lewat `alias_keys`; kalau bentrok dengan entitas lain, tawarkan merge |
| 1.3 | **Ubah jenis entitas** (Person/Project/Component/…) | sekarang hanya otomatis via `sanitize_technical_entities` |
| 1.4 | **Unmerge** | simpan `merge_log {from, into, fact_ids, kin_ids, episode_ids, at}` saat merge, lalu balikkan dari log itu |
| 1.5 | **Edit fakta** (statement, kategori, `valid_from`/`valid_to`) | versi lama di-*supersede*, bukan ditimpa, supaya audit tetap ada |
| 1.6 | **Tolak fakta** satu per satu | sudah bisa lewat compact; buka juga sebagai endpoint langsung |
| 1.7 | **Lupakan episode / sumber** (forget) | tombstone episode dan tolak fakta yang *hanya* didukung episode itu; sumber asli opsional ikut dihapus |
| 1.8 | **Buat review manual** | `POST /api/subjects/{s}/reviews` agar pengguna atau agent bisa mengajukan merge/konflik untuk diputuskan nanti |
| 1.9 | **Audit log kurasi** | setiap aksi manual tercatat (asal: UI atau klien MCP, waktu, sebelum/sesudah); tampil di detail entitas |

### P1: Proyek

| # | Fitur | Catatan |
|---|-------|---------|
| 1.10 | **Alias / rename proyek** pada level string (`episode.project`, `lesson.project`, `ProjectMeta`) | tabel `project_alias` yang dibaca saat resolusi, sehingga episode tidak perlu ditulis ulang |
| 1.11 | **Atur grup proyek** (tag, umbrella) dari UI | `project_meta_put` sudah ada; tinggal UI dan validasi |
| 1.12 | **Gabung dua proyek** | 0.2 (entitas) dan 1.10 (string) dalam satu aksi |

### P2: Kualitas dan kenyamanan

| # | Fitur | Catatan |
|---|-------|---------|
| 2.1 | **Deteksi duplikat proaktif**: pasangan entitas mirip (alias overlap, embedding dekat, menunjuk path yang sama) | masuk `compact candidates` sebagai `entity_merge_candidates`; `compact apply` menerima `entity_merges` |
| 2.2 | **Bulk action** di UI (pilih banyak fakta → tolak/tutup) | |
| 2.3 | **Kunci** entitas/fakta agar tidak diubah pipeline otomatis | flag `locked` dihormati oleh resolve/compact |
| 2.4 | **Ekspor/impor** satu entitas beserta fakta dan episodenya (JSON) | untuk migrasi antar-subjek |
| 2.5 | **Preview dampak** sebelum merge/forget | parameter `dry_run=true` |
| 2.6 | Tes regresi sync: merge di perangkat A, sync dengan B (versi lama), hasil merge harus menang | bergantung pada 0.1 |

## Desain ringkas P0

```text
POST /api/subjects/{s}/entities/merge
{ "from": "<id>", "into": "<id>", "canonical_name": "FOX", "dry_run": false }
→ { "into": Entity, "moved": {facts, kin, episodes}, "deduped_facts": n }
```

Langkah di `Pipeline::merge_entities` (diperluas):

1. Validasi: subjek sama, `from` bukan `is_self`, belum `Merged`, jenis sama (atau paksa
   dengan `force`).
2. Catat `merge_log` untuk keperluan unmerge.
3. Gabung alias, episode, dan mention (logika sekarang), lalu set `canonical_name` bila
   diberikan; nama lama masuk alias.
4. `repoint_entity`, kemudian dedup fakta (`merge_evidence`).
5. Gabung `ProjectMeta` dan daftarkan alias proyek.
6. Set `updated_at = now` pada semua record yang disentuh agar menang saat sync.
7. Hitung ulang embedding entitas target.

MCP: satu tool baru `curate` dengan parameter `action` (`find_entities`, `merge_entities`,
`rename_entity`, `set_aliases`, `edit_fact`, `reject_fact`, `forget_episode`). Satu tool
dipakai agar daftar tool klien tidak membengkak. Aksi destruktif wajib `confirm: true`.

Keamanan: endpoint kurasi menghormati `BoundSubject` (token per subjek) seperti
`resolve_review`.

## Urutan kerja

1. 0.1 `updated_at` dan migrasi, plus tes sync (2.6)
2. 0.2–0.5 merge entitas (API, MCP, UI) → **jalankan untuk FOX ⇐ foxlogger.com**
3. 1.4 merge_log dan unmerge
4. 1.1–1.3, 1.5–1.9
5. 1.10–1.12 proyek
6. P2

## Tindakan untuk kasus FOX (setelah P0 rilis)

```text
merge_entities(from = 01m6n2bthkd4v27jkf0htsadfw  "https://foxlogger.com",
               into = 01m6n2hb3a32qketf33p01ym9q  "FOX",
               canonical_name = "FOX")
→ alias FOX: PROJECT/FOX, FOXLOGGER, FoxLogger, https://foxlogger.com, API Foxlogger, …
```

Setelah itu, cek `project_context("FOXLOGGER")`: hasilnya harus entitas FOX beserta grup
FOX.
