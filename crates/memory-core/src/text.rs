//! Utilitas teks: normalisasi, deteksi bahasa campur (Indonesia/Jawa/Sunda/
//! Inggris), verifikasi kutipan terhadap sumber, dan leksikon sinyal.

use unicode_normalization::UnicodeNormalization;

/// Huruf kecil, NFKC, tanda baca jadi spasi, spasi dirapatkan.
pub fn normalize(s: &str) -> String {
    let lowered: String = s.nfkc().collect::<String>().to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_space = true;
    for c in lowered.chars() {
        if c.is_alphanumeric() {
            out.push(c);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim_end().to_string()
}

pub fn tokens(s: &str) -> Vec<String> {
    normalize(s).split_whitespace().map(str::to_string).collect()
}

/// Kata fungsi & kata tanya (Indonesia/Inggris) yang tidak membawa topik. Dipakai saat
/// mencocokkan query secara leksikal: tanpa ini, "dan" atau "cara" di query cocok dengan
/// hampir semua teks.
pub const STOPWORDS: &[&str] = &[
    "yang",
    "dan",
    "di",
    "ke",
    "dari",
    "untuk",
    "dengan",
    "pada",
    "adalah",
    "ini",
    "itu",
    "atau",
    "juga",
    "dalam",
    "akan",
    "bisa",
    "ada",
    "tidak",
    "sudah",
    "belum",
    "saya",
    "aku",
    "kami",
    "kita",
    "dia",
    "mereka",
    "karena",
    "kalau",
    "tapi",
    "jadi",
    "agar",
    "supaya",
    "oleh",
    "seperti",
    "serta",
    "secara",
    "lebih",
    "sangat",
    "masih",
    "harus",
    "perlu",
    "saat",
    "ketika",
    "setelah",
    "sebelum",
    "antara",
    "tentang",
    "terhadap",
    "hanya",
    "pun",
    "lah",
    "kah",
    "nya",
    "apa",
    "apakah",
    "kenapa",
    "mengapa",
    "bagaimana",
    "gimana",
    "kapan",
    "dimana",
    "mana",
    "siapa",
    "berapa",
    "cara",
    "soal",
    "hal",
    "the",
    "and",
    "for",
    "with",
    "from",
    "that",
    "this",
    "are",
    "was",
    "were",
    "have",
    "has",
    "had",
    "how",
    "why",
    "what",
    "when",
    "where",
    "who",
    "which",
    "into",
    "about",
    "not",
    "but",
    "can",
    "does",
    "did",
    "its",
    "you",
    "your",
];

/// Token bermakna untuk pencocokan leksikal: > 2 karakter, bukan stopword, unik.
pub fn content_tokens(s: &str) -> std::collections::HashSet<String> {
    tokens(s).into_iter().filter(|w| w.chars().count() > 2 && !STOPWORDS.contains(&w.as_str())).collect()
}

/// Frasa ketiadaan ("tidak memiliki jalur kurasi manual"): keadaan yang berakhir begitu
/// fiturnya ditambahkan, sehingga cepat usang bila tidak ada yang menutupnya.
pub const ABSENCE_PHRASES: &[&str] = &[
    "tidak ada",
    "tidak memiliki",
    "belum memiliki",
    "belum ada",
    "tidak punya",
    "belum punya",
    "tidak mendukung",
    "belum mendukung",
    "does not have",
    "has no",
    "lacks",
];

/// Apakah `s` menyatakan ketiadaan sesuatu (lihat [`ABSENCE_PHRASES`]); dicocokkan per kata utuh.
pub fn is_absence_claim(s: &str) -> bool {
    let padded = format!(" {} ", normalize(s));
    ABSENCE_PHRASES.iter().any(|p| padded.contains(&format!(" {p} ")))
}

/// Kutipan dianggap didukung sumber bila (setelah normalisasi) merupakan
/// substring sumber, atau ada jendela di sumber dengan overlap token >= 80%
/// (toleransi kesalahan transkripsi kecil).
pub fn quote_supported(quote: &str, source: &str) -> bool {
    let q = normalize(quote);
    if q.is_empty() {
        return false;
    }
    let s = normalize(source);
    if s.contains(&q) {
        return true;
    }
    let qt: Vec<&str> = q.split_whitespace().collect();
    let st: Vec<&str> = s.split_whitespace().collect();
    if qt.len() < 3 || st.len() < qt.len() {
        return false;
    }
    let need = (qt.len() as f32 * 0.8).ceil() as usize;
    let window = qt.len() + 2;
    let qset: std::collections::HashSet<&str> = qt.iter().copied().collect();
    let mut i = 0;
    while i + qt.len() <= st.len() {
        let end = (i + window).min(st.len());
        let hit = st[i..end].iter().filter(|t| qset.contains(*t)).collect::<std::collections::HashSet<_>>().len();
        if hit >= need {
            return true;
        }
        i += 1;
    }
    false
}

const JV: &[&str] = &[
    "ora",
    "kowe",
    "piye",
    "ngene",
    "ngono",
    "wong",
    "mangan",
    "turu",
    "ning",
    "nek",
    "sopo",
    "sampeyan",
    "njenengan",
    "mboten",
    "inggih",
    "matur",
    "nuwun",
    "wis",
    "durung",
    "isih",
    "tenan",
    "wae",
    "karo",
    "kuwi",
    "iki",
    "kae",
    "opo",
    "ngopo",
    "aku",
    "awakdewe",
    "bapake",
    "simbok",
    "mbah",
    "lan",
    "ojo",
    "arep",
    "teko",
    "lunga",
    "neng",
    "sing",
    "dadi",
    "ngerti",
    "akeh",
    "sithik",
    "gedhe",
    "cilik",
    "omah",
];
const SU: &[&str] = &[
    "abdi", "anjeun", "teu", "naon", "kumaha", "mah", "atuh", "euy", "sok", "urang", "aya", "teh", "sareng", "hatur", "nuhun", "punten",
    "mangga", "kitu", "kieu", "pisan", "henteu", "acan", "geus", "bade", "badé", "ambu", "abah", "imah", "dahar", "sakola", "lain", "ieu",
    "eta", "kudu",
];
const ID: &[&str] = &[
    "yang", "dan", "di", "tidak", "saya", "itu", "ini", "dengan", "untuk", "ke", "dari", "ada", "sudah", "belum", "karena", "waktu",
    "kami", "kita", "mereka", "dia", "akan", "bisa", "juga", "tapi", "kalau", "nggak", "gak", "enggak", "banget", "sekali", "rumah",
    "bapak", "ibu", "sekolah", "kerja",
];
const EN: &[&str] = &[
    "the", "and", "is", "are", "was", "were", "i", "you", "he", "she", "they", "with", "for", "of", "to", "in", "that", "this", "it", "my",
    "have", "has", "not", "but",
];

/// Bahasa yang terdeteksi dengan pangsa >= 10%, diurutkan dari terbesar.
/// Kode: id, jv, su, en, atau kode ISO 639-3 dari whatlang untuk lainnya.
pub fn detect_languages(text: &str) -> Vec<String> {
    let toks = tokens(text);
    if toks.is_empty() {
        return vec![];
    }
    let mut counts = [("id", 0usize), ("jv", 0), ("su", 0), ("en", 0)];
    for t in &toks {
        let t = t.as_str();
        if JV.contains(&t) {
            counts[1].1 += 1;
        }
        if SU.contains(&t) {
            counts[2].1 += 1;
        }
        if ID.contains(&t) {
            counts[0].1 += 1;
        }
        if EN.contains(&t) {
            counts[3].1 += 1;
        }
    }
    let total: usize = counts.iter().map(|c| c.1).sum();
    if total == 0 {
        return whatlang::detect(text).filter(|i| i.is_reliable()).map(|i| vec![i.lang().code().to_string()]).unwrap_or_default();
    }
    let mut v: Vec<(&str, usize)> = counts.into_iter().filter(|(_, c)| *c * 10 >= total).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v.into_iter().map(|(l, _)| l.to_string()).collect()
}

const DECISION: &[&str] = &[
    "memutuskan",
    "keputusan",
    "memilih",
    "pilih",
    "akhirnya",
    "nekat",
    "berani",
    "mengalah",
    "prinsip",
    "selalu",
    "harus",
    "jangan",
    "pantang",
    "milih",
    "mutuske",
    "nekad",
    "rela",
    "mengorbankan",
    "berjanji",
    "janji",
    "bertekad",
    "menolak",
    "mundur",
    "bertahan",
    "memaafkan",
    "decided",
    "chose",
    // Sinyal keputusan teknis, arsitektur, dan kerja profesional:
    "arsitektur",
    "architecture",
    "refactor",
    "migrasi",
    "migration",
    "konvensi",
    "convention",
    "standar",
    "standard",
    "solusi",
    "solution",
    "workaround",
    "root",
    "cause",
    "bug",
    "fix",
    "optimasi",
    "skema",
    "schema",
    "endpoint",
    "implementasi",
    "aturan",
    "rule",
    "validasi",
    "formulasi",
    "menggunakan",
    "memakai",
    "pakai",
    "diganti",
    "mengganti",
    "deprecated",
    "pattern",
];
const EMOTION: &[&str] = &[
    "sedih",
    "senang",
    "bahagia",
    "marah",
    "kecewa",
    "takut",
    "bangga",
    "malu",
    "menangis",
    "nangis",
    "rindu",
    "kangen",
    "terharu",
    "susah",
    "berat",
    "syukur",
    "bersyukur",
    "trauma",
    "hancur",
    "gembira",
    "seneng",
    "isin",
    "wedi",
    "nesu",
    "sedhih",
    "bungah",
    "lega",
    "menyesal",
    "nyesel",
    "cinta",
    "sayang",
];
const NOISE: &[&str] = &[
    "oke", "ok", "okey", "sip", "wkwk", "wkwkwk", "haha", "hahaha", "hehe", "test", "tes", "halo", "hai", "siap", "noted", "otw", "ya",
    "iya", "yoi", "oh", "ohh", "hmm", "mantap", "thanks", "makasih", "lol", "pagi", "siang", "malam", "selamat",
];

/// Leksikon fakta operasional bisnis (outlet, omzet, target, laporan, stok, pemasok,
/// harga, jadwal, periode & satuan waktu). Dipakai [`business_signal`] agar fakta
/// bisnis pendek tanpa sinyal emosi/keputusan tidak dibuang sebagai basa-basi.
const BUSINESS: &[&str] = &[
    // Tempat & unit usaha
    "outlet",
    "cabang",
    "toko",
    "gerai",
    "warung",
    "gudang",
    "kantor",
    "pabrik",
    "kasir",
    "franchise",
    "mitra",
    // Uang, harga, kinerja
    "omzet",
    "omset",
    "revenue",
    "penjualan",
    "pendapatan",
    "laba",
    "rugi",
    "profit",
    "margin",
    "biaya",
    "harga",
    "diskon",
    "promo",
    "tarif",
    "invoice",
    "faktur",
    "tagihan",
    "pembayaran",
    "bayar",
    "tempo",
    "piutang",
    "hutang",
    "utang",
    "pajak",
    "ppn",
    "rupiah",
    "rp",
    "idr",
    "usd",
    "dolar",
    "persen",
    "target",
    "kpi",
    "kuota",
    "budget",
    "anggaran",
    "modal",
    "cashflow",
    "kas",
    // Laporan & operasi
    "laporan",
    "report",
    "rekap",
    "stok",
    "stock",
    "inventaris",
    "persediaan",
    "supplier",
    "pemasok",
    "vendor",
    "distributor",
    "pelanggan",
    "customer",
    "klien",
    "member",
    "reseller",
    "agen",
    "karyawan",
    "pegawai",
    "staf",
    "staff",
    "shift",
    "jadwal",
    "sop",
    "prosedur",
    "kebijakan",
    "kontrak",
    "order",
    "pesanan",
    "po",
    "pengiriman",
    "ongkir",
    "retur",
    "komplain",
    "tutup",
    "buka",
    "beroperasi",
    "operasional",
    "produk",
    "menu",
    "layanan",
    "jasa",
    "tender",
    "proposal",
    "deadline",
    "tenggat",
    "naik",
    "turun",
    "unit",
    "pcs",
    // Periode & waktu
    "q1",
    "q2",
    "q3",
    "q4",
    "kuartal",
    "triwulan",
    "semester",
    "harian",
    "mingguan",
    "bulanan",
    "tahunan",
    "januari",
    "februari",
    "maret",
    "april",
    "mei",
    "juni",
    "juli",
    "agustus",
    "september",
    "oktober",
    "november",
    "desember",
    "senin",
    "selasa",
    "rabu",
    "kamis",
    "jumat",
    "sabtu",
    "minggu",
];

pub fn count_lexicon(toks: &[String], lex: &[&str]) -> usize {
    toks.iter().filter(|t| lex.contains(&t.as_str())).count()
}

pub fn decision_signal(toks: &[String]) -> usize {
    count_lexicon(toks, DECISION)
}

pub fn emotion_signal(toks: &[String]) -> usize {
    count_lexicon(toks, EMOTION)
}

/// Jumlah token dari leksikon bisnis (lihat `BUSINESS`).
pub fn business_signal(toks: &[String]) -> usize {
    count_lexicon(toks, BUSINESS)
}

/// Apakah ada token angka (jumlah, harga, persen, tahun). `normalize` sudah membuang
/// `%`, `.` dan `,`, jadi `15%`, `Rp 18.000`, `2026` semuanya menjadi token digit.
pub fn has_number(toks: &[String]) -> bool {
    toks.iter().any(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
}

/// Pangsa token noise di antara token non-angka.
pub fn noise_ratio(toks: &[String]) -> f32 {
    let words: Vec<String> = toks.iter().filter(|t| !t.chars().all(|c| c.is_ascii_digit())).cloned().collect();
    if words.is_empty() {
        return 1.0;
    }
    count_lexicon(&words, NOISE) as f32 / words.len() as f32
}

/// Jumlah kata berhuruf kapital yang bukan awal kalimat (perkiraan nama diri)
/// ditambah identifier teknis (path `a/b`, `snake_case`, `kebab-case`, ekstensi kode).
pub fn proper_noun_count(text: &str) -> usize {
    let mut count = 0;
    let mut sentence_start = true;
    for w in text.split_whitespace() {
        let clean = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '_' && c != '-' && c != '.');
        let first = clean.chars().next();
        if (!sentence_start && first.is_some_and(char::is_uppercase) && clean.chars().count() > 1) || is_technical_token(clean) {
            count += 1;
        }
        sentence_start = w.ends_with(['.', '!', '?', ':']);
    }
    count
}

/// Apakah satu token tampak seperti identifier teknis (path, berkas kode, snake_case, kebab-case).
pub fn is_technical_token(tok: &str) -> bool {
    let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '_' && c != '-' && c != '.');
    if t.chars().count() < 3 || t.contains(' ') {
        return false;
    }
    let has_alpha = t.chars().any(char::is_alphabetic);
    if !has_alpha {
        return false;
    }
    if t.contains('/') && !t.starts_with("http") && t.split('/').all(|s| !s.is_empty()) {
        return true;
    }
    if t.contains('_') {
        return true;
    }
    if t.contains('-') && t.split('-').count() >= 2 && t.chars().any(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return true;
    }
    const EXTS: &[&str] = &[
        ".rs", ".go", ".py", ".ts", ".tsx", ".js", ".jsx", ".json", ".toml", ".yaml", ".yml", ".sql", ".sh", ".md", ".html", ".css",
        ".vue", ".java", ".kt", ".swift", ".c", ".cpp", ".proto",
    ];
    let low = t.to_lowercase();
    EXTS.iter().any(|ext| low.ends_with(ext))
}

fn strip_entity_prefix(s: &str) -> &str {
    const PREFIXES: &[&str] = &[
        "berkas ",
        "file ",
        "modul ",
        "module ",
        "proyek ",
        "project ",
        "repo ",
        "repositori ",
        "repository ",
        "service ",
        "microservice ",
        "layanan ",
        "aplikasi ",
        "komponen ",
        "tabel ",
        "table ",
        "endpoint ",
        "fungsi ",
        "function ",
    ];
    let mut cur = s.trim();
    for p in PREFIXES {
        if let Some(rest) = cur.strip_prefix(p) {
            cur = rest.trim();
            break;
        }
    }
    cur
}

fn split_scoped_mention(s: &str) -> Option<(&str, &str)> {
    for sep in [" pada ", " di dalam ", " di repo ", " di proyek ", " di service ", " di folder ", " in ", " of "] {
        if let Some((left, right)) = s.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    None
}

/// Deteksi apakah dua nama entitas secara struktural adalah identifier teknis,
/// microservice, berkas, atau komponen yang BERBEDA (sehingga tidak boleh digabung
/// atau diajukan ke antrean review `EntityMerge`).
pub fn are_distinct_technical_names(a: &str, b: &str) -> bool {
    let al = a.trim().to_lowercase();
    let bl = b.trim().to_lowercase();
    if al.is_empty() || bl.is_empty() || normalize(&al) == normalize(&bl) {
        return false;
    }

    // 1. Relasi bagian-dari ("X pada Y" vs "Y", atau "X pada Y" vs "Z pada Y" dengan X != Z).
    let sa = split_scoped_mention(&al);
    let sb = split_scoped_mention(&bl);
    match (sa, sb) {
        (Some((la, ra)), None) => {
            let clean_b = strip_entity_prefix(&bl);
            if normalize(ra) == normalize(clean_b) || is_technical_token(ra) || is_technical_token(clean_b) {
                return normalize(la) != normalize(clean_b);
            }
        }
        (None, Some((lb, rb))) => {
            let clean_a = strip_entity_prefix(&al);
            if normalize(rb) == normalize(clean_a) || is_technical_token(rb) || is_technical_token(clean_a) {
                return normalize(lb) != normalize(clean_a);
            }
        }
        (Some((la, ra)), Some((lb, rb))) => {
            if normalize(la) != normalize(lb) || normalize(ra) != normalize(rb) {
                return true;
            }
        }
        (None, None) => {}
    }

    let ca = strip_entity_prefix(&al);
    let cb = strip_entity_prefix(&bl);
    let tech_a = is_technical_token(ca) || crate::model::EntityKind::infer_from_name(a).is_some_and(|k| k.is_technical());
    let tech_b = is_technical_token(cb) || crate::model::EntityKind::infer_from_name(b).is_some_and(|k| k.is_technical());

    if tech_a && tech_b {
        // Bandingkan segmen terakhir (basename) bila ada path `/`.
        let base_a = ca.rsplit('/').next().unwrap_or(ca).trim();
        let base_b = cb.rsplit('/').next().unwrap_or(cb).trim();
        if base_a != base_b {
            return true;
        }
        // Bila basename sama tapi prefix induknya eksplisit dan berbeda (mis. "FRONTEND/app" vs "BACKEND/app")
        if ca.contains('/') && cb.contains('/') && ca != cb {
            return true;
        }
    }

    false
}

/// Inti kalimat prinsip untuk embedding. Prinsip hasil distilasi berpola sama
/// ("Dalam pengembangan sistem X, ia menerapkan ..."); awalan itu mendominasi vektor sehingga
/// cosine antar-prinsip menumpuk di 0,30-0,55 dan prinsip "stok & pengadaan" lolos untuk query ENGRAM.
/// Awalan sebelum ", ia " / ", dia " (dalam 200 karakter pertama) dibuang; sisanya apa adanya.
pub fn principle_core(statement: &str) -> &str {
    let head_end = statement.char_indices().nth(200).map_or(statement.len(), |(i, _)| i);
    let head = &statement[..head_end];
    let starts_with_frame = {
        let n = normalize(head);
        n.starts_with("dalam ") || n.starts_with("saat ") || n.starts_with("ketika ") || n.starts_with("di ")
    };
    if !starts_with_frame {
        return statement;
    }
    for marker in [", ia ", ", dia ", ", beliau "] {
        if let Some(i) = head.find(marker) {
            let rest = statement[i + marker.len()..].trim_start();
            if rest.chars().count() >= 20 {
                return rest;
            }
        }
    }
    statement
}

/// Nama "entitas" yang sebenarnya frasa deskriptif ("Fakta usang", "ambang 0,45",
/// "enam berkas di BACKEND/x", "pagar budget di call_tool"), bukan nama diri.
/// Hanya untuk jenis non-manusia (proyek, komponen, tool, konsep, benda, peristiwa); nama orang,
/// organisasi, dan tempat boleh huruf kecil ("mbah kakung") atau memuat kata sambung ("Bank of X").
pub fn is_descriptive_phrase(name: &str) -> bool {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() <= 1 {
        return false;
    }
    if words.len() >= 5 {
        return true;
    }
    const CONNECTORS: &[&str] = &["di", "pada", "dari", "untuk", "dengan", "yang", "dan", "of", "in", "on", "for", "with"];
    if words.len() >= 3 && words.iter().any(|w| CONNECTORS.contains(&w.to_lowercase().as_str())) {
        return true;
    }
    // Nama diri/kode punya huruf kapital di luar huruf pertama ("Claude Code", "SurrealDB")
    // atau karakter kode ("api-v2", "memory_core::text", "lib.rs").
    let code_like = name.chars().any(|c| matches!(c, '/' | '.' | '_' | '-' | ':' | '@' | '#' | '`' | '(' | '['));
    let inner_caps = name.chars().skip(1).any(char::is_uppercase);
    !code_like && !inner_caps
}

/// Potong teks pada batas karakter agar aman untuk UTF-8.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Stemmer ringan dwibahasa (Indonesia + Inggris) untuk pencocokan fakta & pelajaran
/// tanpa bergantung pada kamus berat: mengupas imbuhan umum (`me-`/`pe-`/`ber-`/`di-`/`ter-`,
/// `-kan`/`-an`/`-nya`/`-ing`/`-tion`/`-ed`) selama akar kata tersisa >= 4 karakter.
pub fn stem_word(w: &str) -> String {
    let mut s = w.trim().to_lowercase();
    if s.chars().count() <= 4 {
        return s;
    }
    // 1. Kupas partikel & kata ganti milik (-lah, -kah, -nya).
    for part in ["lah", "kah", "nya"] {
        if let Some(rest) = s.strip_suffix(part)
            && rest.chars().count() >= 4
        {
            s = rest.to_string();
            break;
        }
    }
    // 2. Kupas awalan lebih dulu agar kata dasar berakhiran "-an" (seperti "simpan") tidak terpotong menjadi "simp".
    if s.chars().count() > 5 {
        for (pre, rep) in [
            ("meny", "s"),
            ("peny", "s"),
            ("penge", ""),
            ("meng", ""),
            ("peng", ""),
            ("mem", ""),
            ("pem", ""),
            ("men", ""),
            ("pen", ""),
            ("ber", ""),
            ("ter", ""),
            ("per", ""),
            ("me", ""),
            ("pe", ""),
            ("di", ""),
            ("ke", ""),
        ] {
            if let Some(rest) = s.strip_prefix(pre) {
                let candidate = format!("{rep}{rest}");
                if candidate.chars().count() >= 4 {
                    s = candidate;
                    break;
                }
            }
        }
    }
    // 3. Kupas akhiran derivasional (-kan, -ing, -tion, -ions, -ed, -es) bila sisa >= 4 karakter,
    //    dan "-an" hanya bila sisa >= 5 karakter (supaya kata dasar 6 huruf seperti "simpan" tetap utuh).
    for (suf, min_rest) in [("kan", 4usize), ("tion", 4), ("ions", 4), ("ing", 4), ("ed", 4), ("es", 4), ("an", 5)] {
        if let Some(rest) = s.strip_suffix(suf)
            && rest.chars().count() >= min_rest
        {
            s = rest.to_string();
            break;
        }
    }
    s
}

/// Kemiripan teks hibrida (0..1) untuk pencarian fakta, pelajaran, dan reranking:
/// menggabungkan kecocokan kata persis, kecocokan akar kata (`stem_word`),
/// kecocokan prefix/substring simbol kode, dan Jaccard karakter 3-gram.
pub fn semantic_text_similarity(query: &str, text: &str) -> f32 {
    let q_toks: Vec<String> = tokens(query).into_iter().filter(|w| w.chars().count() > 2).collect();
    if q_toks.is_empty() {
        return 0.0;
    }
    let t_toks: Vec<String> = tokens(text).into_iter().filter(|w| w.chars().count() > 2).collect();
    if t_toks.is_empty() {
        return 0.0;
    }
    let t_set: std::collections::HashSet<&str> = t_toks.iter().map(String::as_str).collect();
    let t_stems: std::collections::HashSet<String> = t_toks.iter().map(|w| stem_word(w)).collect();

    let mut matched = 0.0f32;
    for q in &q_toks {
        if t_set.contains(q.as_str()) {
            matched += 1.0;
        } else {
            let qs = stem_word(q);
            if t_stems.contains(&qs) {
                matched += 0.85;
            } else if q.chars().count() >= 4
                && t_toks
                    .iter()
                    .any(|t| t.chars().count() >= 4 && (t.starts_with(q.as_str()) || q.starts_with(t.as_str()) || t.contains(q.as_str())))
            {
                matched += 0.65;
            }
        }
    }
    let token_score = (matched / q_toks.len() as f32).clamp(0.0, 1.0);

    // Bonus frasa berurutan atau simbol teknis persis
    let nq = normalize(query);
    let nt = normalize(text);
    let phrase_bonus = if nq.chars().count() >= 5 && nt.contains(&nq) { 0.2 } else { 0.0 };

    (token_score + phrase_bonus).clamp(0.0, 1.0)
}

/// Bonus kecocokan simbol kode / nama berkas / identifier teknis antara query dan kandidat.
/// Sangat membantu coding agent ketika mencari nama fungsi, struct, path berkas, atau crate.
pub fn code_symbol_bonus(query: &str, title: &str, text: &str, files: &[String]) -> f32 {
    let mut bonus = 0.0f32;
    let t_low = text.to_lowercase();
    let title_low = title.to_lowercase();
    for raw in query.split_whitespace() {
        let clean = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '_' && c != '-' && c != '.' && c != ':');
        if clean.len() < 3 {
            continue;
        }
        let cl = clean.to_lowercase();
        let is_sym = is_technical_token(clean) || clean.contains("::");
        if is_sym {
            if files.iter().any(|f| {
                let fl = f.to_lowercase();
                fl == cl || fl.ends_with(&format!("/{cl}")) || cl.ends_with(&fl)
            }) {
                bonus += 0.35;
            } else if title_low.contains(&cl) {
                bonus += 0.25;
            } else if t_low.contains(&cl) {
                bonus += 0.15;
            }
        }
    }
    bonus.min(0.6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_punctuation_and_case() {
        assert_eq!(normalize("  Pak-Dhe  KARNO, bilang: \"Ojo!\" "), "pak dhe karno bilang ojo");
    }

    #[test]
    fn quote_exact_and_fuzzy() {
        let src = "Waktu itu bapak bilang, kalau usaha rugi, karyawan tetap harus digaji dulu.";
        assert!(quote_supported("karyawan tetap harus digaji dulu", src));
        // Satu kata salah transkripsi tetap diterima.
        assert!(quote_supported("kalau usaha rugi karyawan tetep harus digaji dulu", src));
        assert!(!quote_supported("saya tidak pernah menggaji karyawan", src));
        assert!(!quote_supported("", src));
    }

    #[test]
    fn detects_mixed_javanese_indonesian() {
        let langs = detect_languages("Saya dulu tinggal di rumah mbah, wong ora duwe duit, tapi aku ora sedih.");
        assert!(langs.contains(&"jv".to_string()), "{langs:?}");
        assert!(langs.contains(&"id".to_string()), "{langs:?}");
    }

    #[test]
    fn detects_sundanese() {
        let langs = detect_languages("Abdi teh teu acan dahar, kumaha atuh");
        assert_eq!(langs.first().map(String::as_str), Some("su"));
    }

    #[test]
    fn noise_detection() {
        assert!(noise_ratio(&tokens("oke sip wkwk")) > 0.9);
        assert!(noise_ratio(&tokens("Bapak memutuskan pindah ke Jogja tahun 2015")) < 0.1);
    }

    #[test]
    fn truncate_is_utf8_safe() {
        assert_eq!(truncate_chars("héllo", 2), "hé…");
    }

    #[test]
    fn distinct_technical_names_blocks_false_merges() {
        assert!(are_distinct_technical_names("BACKEND/api-master-sensor", "BACKEND/api-trans-project"));
        assert!(are_distinct_technical_names("BACKEND/api-data-warehouse", "BACKEND/api-master-sensor"));
        assert!(are_distinct_technical_names("BACKEND/api-master-product", "BACKEND/api-master-sensor"));
        assert!(are_distinct_technical_names("berkas autentikasi pada BACKEND/api-trans-stock-company", "BACKEND/api-trans-stock-company"));
        assert!(are_distinct_technical_names(
            "total_value_formulation_test.go pada BACKEND/api-data-warehouse",
            "BACKEND/api-data-warehouse"
        ));
        // Short alias of the same service is NOT blocked:
        assert!(!are_distinct_technical_names("BACKEND/api-master-sensor", "api-master-sensor"));
        // Human names are NOT blocked by technical filter:
        assert!(!are_distinct_technical_names("Pakde Karno", "Soekarno"));
    }

    #[test]
    fn stem_and_semantic_similarity() {
        assert_eq!(stem_word("menyimpan"), "simpan");
        assert_eq!(stem_word("penyimpanan"), "simpan");
        assert!(semantic_text_similarity("menyimpan konfigurasi", "penyimpanan konfigurasi lokal") >= 0.8);
        assert!(
            code_symbol_bonus(
                "cek bug di spawn_blocking dan watch.rs",
                "Optimasi",
                "memakai tokio::task::spawn_blocking",
                &["crates/memory-jobs/src/watch.rs".into()]
            ) >= 0.4
        );
    }
}

#[cfg(test)]
mod descriptive_phrase_tests {
    use super::{is_descriptive_phrase, principle_core};

    #[test]
    fn principle_core_strips_frame() {
        let s = "Dalam pengembangan sistem stok dan pengadaan, ia menerapkan prinsip satu aturan satu penulis terakhir.";
        assert_eq!(principle_core(s), "menerapkan prinsip satu aturan satu penulis terakhir.");
        let plain = "Selalu backup sebelum migrasi skema, ia bilang.";
        assert_eq!(principle_core(plain), plain);
    }

    #[test]
    fn phrases_vs_names() {
        for junk in
            ["Fakta usang", "ambang 0,45", "kalimat prinsip", "enam berkas di BACKEND/api-report-recording", "relevansi embedding prinsip"]
        {
            assert!(is_descriptive_phrase(junk), "{junk}");
        }
        for name in
            ["Rust", "Claude Code", "SurrealDB", "BACKEND/api-master-sensor", "memory_core::text", "lib.rs", "Liquid Glass", "call_tool"]
        {
            assert!(!is_descriptive_phrase(name), "{name}");
        }
    }
}
