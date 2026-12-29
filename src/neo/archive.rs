// フォルダと zip の中身を一覧にし、パスの名前変更を適用する（GUI なし）。tar / tar.gz / gz の一覧は `tarlist`（読み取り専用）。
// 依存は encoding_rs（Shift_JIS の名前を読むため。すでに本体が使っている）だけ。zip は目録だけを自前で読み書きする。
//
// 名前変更の考え方: 「パス一覧」を 1 行 1 パスの文字にして編集し、同じ行数で戻す（`to_edit_text` → `parse_edit_text`）。
// 行を足す・消すことはできない（名前の変更だけ）。zip は中身（圧縮データ）に一切触れず、名前と目録だけを書き換える。
use std::collections::HashSet;
use crate::neo::{extfs, isofs, tarlist};
use std::path::{Path, PathBuf};

/// 一覧にする項目の上限。WizTree のように数百万件のフォルダも開けるようにする（1 件あたり 100 バイト前後なので、上限でも数百 MB）。
/// 木（`build_tree`）・面積図（`treemap::build`）は件数に比例する時間で作り、一覧の木は開いたフォルダだけを並べる。
pub const MAX_ENTRIES: usize = 5_000_000;
/// Preview（HelpView の HTML）に出す行の上限。HelpView は全行を一度に組むので、これを超えた分は省く（木・面積図では全て見られる）。
pub const MAX_HTML_ROWS: usize = 5_000;
pub const MAX_ZIP: u64 = 1 << 30; // 1 GiB。丸ごとメモリに載せるので上限を置く

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `/` 区切りの相対パス。フォルダは末尾が `/`。
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// zip の圧縮後サイズ（フォルダ・zip 以外は None）。
    pub packed: Option<u64>,
}

/// 一覧を 1 件ずつ読む口。`Vec<Entry>`（作ったばかりの一覧）と `List`（文書が持つ、詰めた一覧）の両方で、木づくりや検索を同じに書く。
pub trait Listing {
    /// 項目を順に `f(パス, フォルダか, 大きさ, 圧縮後の大きさ)` へ渡す。`f` が false を返したら止める。
    fn visit(&self, f: &mut dyn FnMut(&str, bool, u64, Option<u64>) -> bool);
    fn count(&self) -> usize;
    /// フォルダでない項目の数。
    fn file_count(&self) -> usize {
        let mut n = 0;
        self.visit(&mut |_, d, _, _| {
            n += usize::from(!d);
            true
        });
        n
    }
    /// パスが昇順で重ならず、`//` や先頭の `/` も無いか（走査の結果はそう。木づくりを速くできる）。
    fn sorted_unique(&self) -> bool {
        let mut prev = String::new();
        let mut first = true;
        let mut ok = true;
        self.visit(&mut |p, _, _, _| {
            if p.contains("//") || p.starts_with('/') || (!first && p <= prev.as_str()) {
                ok = false;
                return false;
            }
            first = false;
            prev.clear();
            prev.push_str(p);
            true
        });
        ok
    }
}

impl Listing for [Entry] {
    fn visit(&self, f: &mut dyn FnMut(&str, bool, u64, Option<u64>) -> bool) {
        for e in self {
            if !f(&e.path, e.is_dir, e.size, e.packed) {
                break;
            }
        }
    }
    fn count(&self) -> usize {
        self.len()
    }
}

impl<const N: usize> Listing for [Entry; N] {
    fn visit(&self, f: &mut dyn FnMut(&str, bool, u64, Option<u64>) -> bool) {
        self.as_slice().visit(f)
    }
    fn count(&self) -> usize {
        N
    }
}

impl Listing for Vec<Entry> {
    fn visit(&self, f: &mut dyn FnMut(&str, bool, u64, Option<u64>) -> bool) {
        self.as_slice().visit(f)
    }
    fn count(&self) -> usize {
        self.len()
    }
}

/// 詰めた一覧（文書が持つ形）。パスは「前の行と同じ先頭の長さ + 違う所」だけを 1 本のバイト列に並べる（前方一致の圧縮）。
/// ドライブ全体のように、隣り合うパスの先頭がほとんど同じ一覧では、`Vec<Entry>` の 1/4 ほどのメモリで済む。
/// 16 件ごとに先頭から全部を書いた行を置き、何件目でもすぐ取り出せる（`get`）。
pub struct List {
    blob: Vec<u8>,
    /// 16 件ごとの、`blob` の中の位置。
    restarts: Vec<usize>,
    sizes: Vec<u64>,
    /// フォルダかの印（1 ビットずつ）。
    dirs: Vec<u64>,
    /// 圧縮後の大きさ（zip だけ。無い項目は u64::MAX）。どの項目にも無ければ None。
    packed: Option<Vec<u64>>,
    files: usize,
    sorted_unique: bool,
    id: u64,
}

const RESTART: usize = 16;

fn put_varint(out: &mut Vec<u8>, mut v: usize) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// `get_varint` の、範囲を確かめる版（保存した物を読む時）。
fn try_varint(b: &[u8], i: &mut usize) -> Option<usize> {
    let mut v = 0usize;
    let mut shift = 0;
    loop {
        let x = *b.get(*i)?;
        *i += 1;
        if shift > 56 {
            return None;
        }
        v |= ((x & 0x7F) as usize) << shift;
        if x & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
    }
}

fn get_varint(b: &[u8], i: &mut usize) -> usize {
    let mut v = 0usize;
    let mut shift = 0;
    loop {
        let x = b[*i];
        *i += 1;
        v |= ((x & 0x7F) as usize) << shift;
        if x & 0x80 == 0 {
            return v;
        }
        shift += 7;
    }
}

impl List {
    pub fn from_vec(v: Vec<Entry>) -> List {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let sorted_unique = v.sorted_unique();
        let mut blob = Vec::new();
        let mut restarts = Vec::with_capacity(v.len() / RESTART + 1);
        let mut sizes = Vec::with_capacity(v.len());
        let mut dirs = vec![0u64; v.len().div_ceil(64)];
        let any_packed = v.iter().any(|e| e.packed.is_some());
        let mut packed = any_packed.then(|| Vec::with_capacity(v.len()));
        let mut files = 0;
        let mut prev: &str = "";
        for (i, e) in v.iter().enumerate() {
            let shared = if i % RESTART == 0 {
                restarts.push(blob.len());
                0
            } else {
                // 同じ先頭の長さ（文字の途中で切らない）
                let mut n = prev.bytes().zip(e.path.bytes()).take_while(|(a, b)| a == b).count();
                while !e.path.is_char_boundary(n) {
                    n -= 1;
                }
                n
            };
            put_varint(&mut blob, shared);
            put_varint(&mut blob, e.path.len() - shared);
            blob.extend_from_slice(&e.path.as_bytes()[shared..]);
            sizes.push(e.size);
            if e.is_dir {
                dirs[i / 64] |= 1 << (i % 64);
            } else {
                files += 1;
            }
            if let Some(p) = packed.as_mut() {
                p.push(e.packed.unwrap_or(u64::MAX));
            }
            prev = &e.path;
        }
        blob.shrink_to_fit();
        List { blob, restarts, sizes, dirs, packed, files, sorted_unique, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }

    /// 一覧ごとに違う番号（作り直したら変わる）。木を作り直すかの判断に使う。
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn len(&self) -> usize {
        self.sizes.len()
    }
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }
    #[cfg(test)]
    pub fn has_packed(&self) -> bool {
        self.packed.is_some()
    }
    /// 詰めた中身のバイト数（おおよそのメモリ）。
    pub fn heap_bytes(&self) -> usize {
        self.blob.capacity() + self.restarts.capacity() * 8 + self.sizes.capacity() * 8 + self.dirs.capacity() * 8 + self.packed.as_ref().map_or(0, |p| p.capacity() * 8)
    }

    fn is_dir_at(&self, i: usize) -> bool {
        self.dirs[i / 64] >> (i % 64) & 1 != 0
    }
    fn packed_at(&self, i: usize) -> Option<u64> {
        self.packed.as_ref().and_then(|p| (p[i] != u64::MAX).then_some(p[i]))
    }

    /// `from` 件目から順に読む（`from` は 16 の倍数）。
    fn visit_from(&self, from: usize, f: &mut dyn FnMut(usize, &str) -> bool) {
        let mut buf = String::new();
        let Some(&start) = self.restarts.get(from / RESTART) else { return };
        let mut pos = start;
        for i in from..self.len() {
            let shared = get_varint(&self.blob, &mut pos);
            let n = get_varint(&self.blob, &mut pos);
            buf.truncate(shared);
            // 書いた時に文字の切れ目で分けているので、ここは必ず UTF-8
            buf.push_str(std::str::from_utf8(&self.blob[pos..pos + n]).unwrap_or(""));
            pos += n;
            if !f(i, &buf) {
                return;
            }
        }
    }

    /// `i` 件目（16 件ごとの区切りから読むので、何件目でもすぐ）。
    #[cfg(test)]
    pub fn get(&self, i: usize) -> Option<Entry> {
        if i >= self.len() {
            return None;
        }
        let mut out = None;
        self.visit_from(i / RESTART * RESTART, &mut |k, p| {
            if k == i {
                out = Some(Entry { path: p.to_string(), is_dir: self.is_dir_at(k), size: self.sizes[k], packed: self.packed_at(k) });
                false
            } else {
                true
            }
        });
        out
    }

    /// 保存の形（`read_from` で戻す）。数字は全て little-endian。
    pub fn write_to(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        let u64s = |w: &mut dyn std::io::Write, v: &[u64]| -> std::io::Result<()> {
            w.write_all(&(v.len() as u64).to_le_bytes())?;
            for x in v {
                w.write_all(&x.to_le_bytes())?;
            }
            Ok(())
        };
        w.write_all(&(self.blob.len() as u64).to_le_bytes())?;
        w.write_all(&self.blob)?;
        u64s(w, &self.restarts.iter().map(|&x| x as u64).collect::<Vec<_>>())?;
        u64s(w, &self.sizes)?;
        u64s(w, &self.dirs)?;
        match &self.packed {
            Some(p) => {
                w.write_all(&[1])?;
                u64s(w, p)?;
            }
            None => w.write_all(&[0])?,
        }
        w.write_all(&(self.files as u64).to_le_bytes())?;
        w.write_all(&[self.sorted_unique as u8])
    }

    /// `write_to` で書いた物を読む。壊れていれば None（中身の整合も確かめる）。
    pub fn read_from(r: &mut dyn std::io::Read) -> Option<List> {
        fn u64_(r: &mut dyn std::io::Read) -> Option<u64> {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).ok()?;
            Some(u64::from_le_bytes(b))
        }
        fn u64s(r: &mut dyn std::io::Read) -> Option<Vec<u64>> {
            let n = u64_(r)? as usize;
            if n > MAX_ENTRIES * 2 {
                return None;
            }
            // 長さは控えに書かれた値なので、確保は実際に読めた分だけにする（壊れた控えで巨大な確保をしない）
            let mut raw = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(&mut *r, (n * 8) as u64), &mut raw).ok()?;
            if raw.len() != n * 8 {
                return None;
            }
            Some(raw.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect())
        }
        let n = u64_(r)? as usize;
        if n > (MAX_ENTRIES << 12) {
            return None;
        }
        let mut blob = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(&mut *r, n as u64), &mut blob).ok()?;
        if blob.len() != n {
            return None;
        }
        let restarts: Vec<usize> = u64s(r)?.into_iter().map(|x| x as usize).collect();
        let sizes = u64s(r)?;
        let dirs = u64s(r)?;
        let mut flag = [0u8; 1];
        r.read_exact(&mut flag).ok()?;
        let packed = if flag[0] == 1 { Some(u64s(r)?) } else { None };
        let files = u64_(r)? as usize;
        r.read_exact(&mut flag).ok()?;
        let len = sizes.len();
        if restarts.len() != len.div_ceil(RESTART) || dirs.len() != len.div_ceil(64) || packed.as_ref().is_some_and(|p| p.len() != len) || restarts.iter().any(|&x| x > blob.len()) {
            return None;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);
        let l = List { blob, restarts, sizes, dirs, packed, files, sorted_unique: flag[0] == 1, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) };
        // 中身を一度たどって、壊れていない（数字が範囲の中・共通の長さが文字の切れ目・UTF-8）ことを確かめる。
        // 壊れた物をそのまま使うと、読む時に文字の途中で切ってしまう
        let mut ok = true;
        let mut pos = 0usize;
        let mut buf = String::new();
        for i in 0..len {
            if i % RESTART == 0 && l.restarts[i / RESTART] != pos {
                ok = false;
                break;
            }
            let Some(shared) = try_varint(&l.blob, &mut pos) else {
                ok = false;
                break;
            };
            let Some(n) = try_varint(&l.blob, &mut pos) else {
                ok = false;
                break;
            };
            if (i % RESTART == 0 && shared != 0) || shared > buf.len() || !buf.is_char_boundary(shared) || pos + n > l.blob.len() {
                ok = false;
                break;
            }
            let Ok(tail) = std::str::from_utf8(&l.blob[pos..pos + n]) else {
                ok = false;
                break;
            };
            buf.truncate(shared);
            buf.push_str(tail);
            pos += n;
        }
        (ok && pos == l.blob.len()).then_some(l)
    }

    /// ふつうの `Vec<Entry>` に戻す（名前の変更など、全部を手元に置いて書き換える時）。
    pub fn to_vec(&self) -> Vec<Entry> {
        let mut v = Vec::with_capacity(self.len());
        self.visit(&mut |p, d, s, pk| {
            v.push(Entry { path: p.to_string(), is_dir: d, size: s, packed: pk });
            true
        });
        v
    }
}

impl Listing for List {
    fn visit(&self, f: &mut dyn FnMut(&str, bool, u64, Option<u64>) -> bool) {
        self.visit_from(0, &mut |i, p| f(p, self.is_dir_at(i), self.sizes[i], self.packed_at(i)));
    }
    fn count(&self) -> usize {
        self.len()
    }
    fn file_count(&self) -> usize {
        self.files
    }
    fn sorted_unique(&self) -> bool {
        self.sorted_unique
    }
}

/// zip として一覧で開くか。拡張子が zip か、中身が zip（jar・skill・mcpack・apk など、拡張子の違う zip）。
/// docx・xlsx・epub なども中身は zip だが、それぞれの Preview があるので除く。
pub fn is_zip_path(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext == "zip" {
        return true;
    }
    if matches!(ext.as_str(), "xlsx" | "xlsm" | "ods" | "docx" | "docm" | "odt" | "pptx" | "pptm" | "odp" | "epub") {
        return false;
    }
    has_zip_magic(p)
}

/// 先頭が zip の印（`PK`、空の zip は `PK`）か。
fn has_zip_magic(p: &Path) -> bool {
    use std::io::Read;
    if !p.is_file() {
        return false;
    }
    let mut head = [0u8; 4];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)).is_ok() && (head == *b"PK" || head == *b"PK")
}

/// 一覧（階層ツリーの Preview）で開く対象か。フォルダ・zip・tar・tar.gz・tgz・gz。
/// 拡張子だけで決めるので、中身が違えば（一覧を読めなければ）ふつうのファイルとして開き直される。
pub fn is_archive_path(p: &Path) -> bool {
    p.is_dir() || is_zip_path(p) || tarlist::kind_of(p).is_some() || image_kind(p).is_some()
}

/// 中を読み取り専用で見るディスクイメージの種類（ext2/3/4・ISO 9660）と、Windows のサムネイルのキャッシュ（thumbcache_*.db）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Ext,
    /// NTFS のディスクイメージ（MFT を読む。圧縮・暗号化されたファイルの中身は読めない）。
    Ntfs,
    Iso,
    ThumbCache,
    /// アイコン（.ico・.cur・.icns）。大きさごとの画像を並べる。
    Icon,
    /// SQLite のデータベース。表ごとの CSV と schema.sql を並べる。
    Sqlite,
    /// 実行ファイル（.exe・.dll）の資源。アイコン・版の情報・マニフェストを並べる。
    Pe,
    /// Windows の cab。
    Cab,
}

/// `p` がディスクイメージなら、その種類（先頭の中身で見分ける。.img はどちらもあり得る）。
pub fn image_kind(p: &Path) -> Option<ImageKind> {
    if extfs::is_ext_path(p) {
        Some(ImageKind::Ext)
    } else if super::ntfs::is_ntfs_path(p) {
        Some(ImageKind::Ntfs)
    } else if isofs::is_iso_path(p) {
        Some(ImageKind::Iso)
    } else if super::thumbcache::is_thumbcache_path(p) {
        Some(ImageKind::ThumbCache)
    } else if super::iconfile::is_icon_path(p) {
        Some(ImageKind::Icon)
    } else if super::sqlite::is_sqlite_path(p) {
        Some(ImageKind::Sqlite)
    } else if super::pefile::is_pe_path(p) {
        Some(ImageKind::Pe)
    } else if super::cabfile::is_cab_path(p) {
        Some(ImageKind::Cab)
    } else {
        None
    }
}

/// ディスクイメージの中のファイル 1 つの中身。
pub fn image_read(p: &Path, kind: ImageKind, path: &str, max: u64) -> Result<Vec<u8>, String> {
    match kind {
        ImageKind::Ext => extfs::read_path(p, path, max),
        ImageKind::Ntfs => super::ntfs::read_path(p, path, max),
        ImageKind::Iso => isofs::read_path(p, path, max),
        ImageKind::ThumbCache => super::thumbcache::read_path(p, path, max),
        ImageKind::Icon => super::iconfile::read_path(p, path, max),
        ImageKind::Sqlite => super::sqlite::read_path(p, path, max),
        ImageKind::Pe => super::pefile::read_path(p, path, max),
        ImageKind::Cab => super::cabfile::read_path(p, path, max),
    }
}

/// ディスクイメージの中のファイルを一時フォルダへ取り出す（開くため）。
pub fn image_extract(p: &Path, kind: ImageKind, path: &str) -> Result<PathBuf, String> {
    match kind {
        ImageKind::Ext => extfs::extract_to_temp(p, path),
        ImageKind::Ntfs => super::ntfs::extract_to_temp(p, path),
        ImageKind::Iso => isofs::extract_to_temp(p, path),
        ImageKind::ThumbCache => super::thumbcache::extract_to_temp(p, path),
        ImageKind::Icon => super::iconfile::extract_to_temp(p, path),
        ImageKind::Sqlite => super::sqlite::extract_to_temp(p, path),
        ImageKind::Pe => super::pefile::extract_to_temp(p, path),
        ImageKind::Cab => super::cabfile::extract_to_temp(p, path),
    }
}

/// zip の中のファイルを一時フォルダへ取り出す（開くため。読み取り専用で、zip には書き戻さない）。
pub fn zip_extract(p: &Path, path: &str) -> Result<PathBuf, String> {
    extfs::write_temp(p, path, &read_entry_file(p, path, extfs::EXTRACT_MAX as usize)?)
}

/// 名前の変更（`Rename (text)`）ができる対象か。フォルダと zip だけ（tar 系は一覧を見るだけ）。
pub fn can_rename(p: &Path) -> bool {
    p.is_dir() || is_zip_path(p)
}

/// 中のファイルの本文を探せるか（search_contents が読む形式: フォルダ・zip・ext・NTFS・ISO・サムネイルのキャッシュなど）。
pub fn can_search_contents(p: &Path) -> bool {
    can_rename(p) || image_kind(p).is_some()
}

// ------------------------------------------------------------------ フォルダ

/// 1 回の走査の数と中止の合図（走査ごとに作る。いくつかのタブが同時に走査しても混ざらない）。
#[derive(Default)]
pub struct ScanCtl {
    /// 見つけた項目の数（読込中の表示と、項目数の上限に使う）。
    pub count: std::sync::atomic::AtomicUsize,
    /// 読めずに飛ばしたフォルダ・項目の数。
    pub skipped: std::sync::atomic::AtomicUsize,
    /// 立てると、走査をやめて Err を返す（読込中のタブを閉じたとき）。
    pub cancel: std::sync::atomic::AtomicBool,
}

fn cancelled() -> String {
    crate::lang::tr("走査を中止しました", "Scan cancelled").into()
}

/// フォルダを一覧にする（フォルダの ID・ディスク上の大きさつき）。
/// Windows でドライブ全体（`C:\\`）を開いたときは、NTFS の MFT を直接読む（WizTree と同じ。管理者の権限が要る）。
/// 読めなければ（権限が無い・NTFS でない）、ふつうの走査に戻る。
pub fn scan_path(p: &Path, ctl: &ScanCtl) -> Result<Scan, String> {
    #[cfg(target_os = "windows")]
    if let Some(letter) = super::ntfs::drive_root(p) {
        let t = std::time::Instant::now();
        match super::ntfs::list_drive(letter, &ctl.count) {
            Ok(v) => {
                crate::log::info("archive", &format!("MFT {letter}: {} entries in {} ms", v.entries.len(), t.elapsed().as_millis()));
                return Ok(v);
            }
            Err(e) => crate::log::info("archive", &format!("MFT {letter}: not used ({}), scanning folders", e.replace('\n', " / "))),
        }
    }
    scan_dir_with(p, true, ctl)
}

/// フォルダの走査の結果。
pub struct Scan {
    pub entries: Vec<Entry>,
    /// フォルダの (相対パス `a/b/`, ID)。根は `""`。変更ジャーナルで「どのフォルダが変わったか」を引くのに使う。
    pub dir_ids: Vec<(String, u64)>,
}

/// フォルダの中を再帰で一覧にする（`scan_dir` の一覧だけ。ディスク上の大きさは入れない）。
#[cfg(test)]
pub fn list_dir(root: &Path) -> Result<Vec<Entry>, String> {
    Ok(scan_dir(root, false)?.entries)
}

/// フォルダの中を再帰で一覧にする。シンボリックリンク・ジャンクションはたどらず、一覧にも出さない。
/// フォルダごとに仕事を分け、数本のスレッドで同時に読む（SSD・ネットワークの待ち時間を重ねる。
/// WizTree も、MFT を使えない走査ではスレッドを増やして速くしている）。結果は並べ替えるので、順序は 1 本で読んだときと同じ。
/// HDD（シークのあるディスク）では 1 本・低い優先度で読む（何本も同時に読むと、ヘッドが行き来して遅くうるさい）。
/// ドライブ全体（`C:\`）のように、権限の無いフォルダ・UTF-8 にできない名前が混ざっていても止めず、
/// それらは飛ばして数える（`ScanCtl::skipped`）。読めないのが根のフォルダそのものなら失敗にする。
/// `on_disk` なら、ファイルの `packed` にディスク上の大きさを入れる（一覧の「ディスク上」の列）。
pub fn scan_dir(root: &Path, on_disk: bool) -> Result<Scan, String> {
    scan_dir_with(root, on_disk, &ScanCtl::default())
}

/// `scan_dir` の、数と中止の合図を外から渡す形。
pub fn scan_dir_with(root: &Path, on_disk: bool, ctl: &ScanCtl) -> Result<Scan, String> {
    use super::fastscan;
    use std::sync::atomic::Ordering;
    use std::sync::{Condvar, Mutex};

    struct Queue {
        jobs: Vec<(PathBuf, String)>,
        /// 読んでいる最中のスレッド数。キューが空でこれも 0 なら、全て終わり。
        active: usize,
        error: Option<String>,
    }
    // 根が読めなければ、すぐに失敗を返す（中のフォルダの失敗は飛ばす）
    std::fs::read_dir(root).map_err(|e| format!("{}\n{e}", root.display()))?;
    let q = Mutex::new(Queue { jobs: vec![(root.to_path_buf(), String::new())], active: 0, error: None });
    let cv = Condvar::new();
    let (count, skipped) = (&ctl.count, &ctl.skipped);
    let spinning = fastscan::seek_penalty(root) == Some(true);
    // SSD・ネットワークは、待ちを重ねるためコア数より多めに。HDD は 1 本
    let threads = if spinning { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get() * 2).clamp(4, 16) };
    crate::log::info("archive", &format!("scan {}: {} thread(s){}", root.display(), threads, if spinning { ", spinning disk" } else { "" }));

    // 1 つのフォルダを読む。読んだ項目は `out` へ、中のフォルダは `subs` へ、フォルダの ID は `ids` へ
    let scan = |dir: &Path, prefix: &str, out: &mut Vec<Entry>, ids: &mut Vec<(String, u64)>, subs: &mut Vec<(PathBuf, String)>| -> Result<(), String> {
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let mut items = Vec::new();
        match fastscan::list_one(dir, &mut items) {
            Ok(n) => {
                skipped.fetch_add(n, Ordering::Relaxed);
            }
            Err(()) => {
                skipped.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
        }
        for it in items {
            if count.fetch_add(1, Ordering::Relaxed) >= MAX_ENTRIES {
                return Err(if crate::lang::is_en() { format!("Too many entries (up to {MAX_ENTRIES})") } else { format!("項目が多すぎます（{MAX_ENTRIES} 件まで）") });
            }
            if it.dir {
                let rel = format!("{prefix}{}/", it.name);
                out.push(Entry { path: rel.clone(), is_dir: true, size: 0, packed: None });
                ids.push((rel.clone(), it.id));
                subs.push((dir.join(&it.name), rel));
            } else {
                out.push(Entry { path: format!("{prefix}{}", it.name), is_dir: false, size: it.size, packed: on_disk.then_some(it.alloc) });
            }
        }
        Ok(())
    };

    let parts: Vec<(Vec<Entry>, Vec<(String, u64)>)> = std::thread::scope(|sc| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    fastscan::lower_priority(spinning);
                    let mut mine: Vec<Entry> = Vec::new();
                    let mut ids: Vec<(String, u64)> = Vec::new();
                    let mut g = q.lock().unwrap();
                    loop {
                        if g.error.is_some() {
                            break;
                        }
                        if let Some((dir, prefix)) = g.jobs.pop() {
                            g.active += 1;
                            drop(g);
                            let mut subs = Vec::new();
                            let r = scan(&dir, &prefix, &mut mine, &mut ids, &mut subs);
                            g = q.lock().unwrap();
                            g.active -= 1;
                            match r {
                                Ok(()) => g.jobs.extend(subs),
                                Err(e) => {
                                    g.error.get_or_insert(e);
                                }
                            }
                            cv.notify_all();
                        } else if g.active == 0 {
                            cv.notify_all();
                            break;
                        } else {
                            g = cv.wait(g).unwrap();
                        }
                    }
                    (mine, ids)
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap_or_default()).collect()
    });
    if let Some(e) = q.into_inner().unwrap().error {
        return Err(e);
    }
    let mut entries = Vec::new();
    let mut dir_ids = vec![(String::new(), fastscan::dir_id(root))];
    for (e, i) in parts {
        entries.extend(e);
        dir_ids.extend(i);
    }
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path)); // パスは重ならないので、不安定ソートでも順序は決まる
    dir_ids.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(Scan { entries, dir_ids })
}

// ------------------------------------------------------------------ zip の読み取り

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

struct Eocd {
    pos: usize,
    count: usize,
    cd_size: usize,
    cd_off: usize,
    comment: Vec<u8>,
}

#[derive(Clone)]
struct Cd {
    /// 目録の 1 件分（固定部 46 バイト + 名前 + extra + コメント）が bytes のどこにあるか。
    start: usize,
    name_len: usize,
    extra_len: usize,
    comment_len: usize,
    flags: u16,
    lh_off: usize,
    csize: u64,
    usize_: u64,
}

/// `b` はファイルの全体、または末尾の一部。`base` は b の先頭がファイルの何バイト目か。
fn find_eocd(b: &[u8], base: usize) -> Result<Eocd, String> {
    if b.len() < 22 {
        return Err(crate::lang::tr("zip ではありません", "Not a zip file").into());
    }
    let lowest = b.len().saturating_sub(22 + 65_535);
    let mut i = b.len() - 22;
    loop {
        if u32le(b, i) == 0x0605_4b50 && i + 22 + u16le(b, i + 20) as usize == b.len() {
            let (disk, cd_disk) = (u16le(b, i + 4), u16le(b, i + 6));
            let (n_here, n_all) = (u16le(b, i + 8), u16le(b, i + 10));
            let (cd_size, cd_off) = (u32le(b, i + 12), u32le(b, i + 16));
            if n_all == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF || (i >= 20 && u32le(b, i - 20) == 0x0706_4b50) {
                return Err(crate::lang::tr("ZIP64 の zip には対応していません", "ZIP64 zip files are not supported").into());
            }
            if disk != 0 || cd_disk != 0 || n_here != n_all {
                return Err(crate::lang::tr("分割された zip には対応していません", "Split zip files are not supported").into());
            }
            return Ok(Eocd {
                pos: base + i,
                count: n_all as usize,
                cd_size: cd_size as usize,
                cd_off: cd_off as usize,
                comment: b[i + 22..].to_vec(),
            });
        }
        if i == lowest {
            return Err(crate::lang::tr("zip ではありません（目録の終端が見つかりません）", "Not a zip file (end of central directory not found)").into());
        }
        i -= 1;
    }
}

/// 目録の範囲（ファイル全体から切り出す）。
fn cd_slice<'a>(b: &'a [u8], e: &Eocd) -> Result<&'a [u8], String> {
    match e.cd_off.checked_add(e.cd_size) {
        Some(end) if end <= e.pos && end <= b.len() => Ok(&b[e.cd_off..end]),
        _ => Err(crate::lang::tr("zip が壊れています（目録の位置が不正です）", "Broken zip (invalid central directory position)").into()),
    }
}

/// 目録（`cd_slice` の結果）を読む。`Cd::start` は目録の先頭からの位置。
fn read_cd(b: &[u8], e: &Eocd) -> Result<Vec<Cd>, String> {
    let mut v = Vec::with_capacity(e.count.min(MAX_ENTRIES));
    let mut p = 0;
    for _ in 0..e.count {
        if p + 46 > b.len() || u32le(b, p) != 0x0201_4b50 {
            return Err(crate::lang::tr("zip が壊れています（目録が途中で切れています）", "Broken zip (central directory is truncated)").into());
        }
        let flags = u16le(b, p + 8);
        if flags & 0x2000 != 0 {
            return Err(crate::lang::tr("目録が暗号化された zip には対応していません", "Zip files with an encrypted central directory are not supported").into());
        }
        let (csize, usize_, lho) = (u32le(b, p + 20), u32le(b, p + 24), u32le(b, p + 42));
        if csize == 0xFFFF_FFFF || usize_ == 0xFFFF_FFFF || lho == 0xFFFF_FFFF {
            return Err(crate::lang::tr("ZIP64 の zip には対応していません", "ZIP64 zip files are not supported").into());
        }
        let (n, x, c) = (u16le(b, p + 28) as usize, u16le(b, p + 30) as usize, u16le(b, p + 32) as usize);
        if p + 46 + n + x + c > b.len() {
            return Err(crate::lang::tr("zip が壊れています（目録の項目がはみ出しています）", "Broken zip (central directory entry overruns)").into());
        }
        v.push(Cd { start: p, name_len: n, extra_len: x, comment_len: c, flags, lh_off: lho as usize, csize: csize as u64, usize_: usize_ as u64 });
        if v.len() > MAX_ENTRIES {
            return Err(if crate::lang::is_en() { format!("Too many entries (up to {MAX_ENTRIES})") } else { format!("項目が多すぎます（{MAX_ENTRIES} 件まで）") });
        }
        p += 46 + n + x + c;
    }
    Ok(v)
}

/// zip の名前を文字にする。UTF-8 フラグ付き・UTF-8 として正しいものは UTF-8、
/// そうでなければ Shift_JIS として読めれば Shift_JIS、だめなら Latin-1。`\` は `/` にそろえる。
fn decode_name(raw: &[u8], flags: u16) -> String {
    let s = if flags & 0x800 != 0 {
        String::from_utf8_lossy(raw).into_owned()
    } else if let Ok(s) = std::str::from_utf8(raw) {
        s.to_string()
    } else if let Some(s) = encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(raw) {
        s.into_owned()
    } else {
        raw.iter().map(|&c| c as char).collect()
    };
    s.replace('\\', "/")
}

fn entries_of(b: &[u8], cds: &[Cd]) -> Vec<Entry> {
    cds.iter()
        .map(|c| {
            let path = decode_name(&b[c.start + 46..c.start + 46 + c.name_len], c.flags);
            Entry { is_dir: path.ends_with('/'), path, size: c.usize_, packed: Some(c.csize) }
        })
        .collect()
}

/// zip の目録を読む（中身は展開しない）。テストが使う。実際の読み込みは `list_zip_file`。
#[cfg(test)]
pub fn list_zip(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let e = find_eocd(bytes, 0)?;
    let cd = cd_slice(bytes, &e)?;
    let cds = read_cd(cd, &e)?;
    Ok(entries_of(cd, &cds))
}

/// ファイルの末尾と目録だけを読んで一覧にする（大きな zip でも全体は読まない）。
pub fn list_zip_file(path: &Path) -> Result<Vec<Entry>, String> {
    let (_, cd, cds, _) = zip_cd_of_file(path)?;
    Ok(entries_of(&cd, &cds))
}

/// zip のファイルから、名前が `name` の項目 1 つだけを読む（目録とその項目の所だけを読み、全体は読まない）。
pub fn read_entry_file(path: &Path, name: &str, max: usize) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let ctx = |e: std::io::Error| format!("{}\n{e}", path.display());
    let (mut f, cd, cds, len) = zip_cd_of_file(path)?;
    let c = cds
        .iter()
        .find(|c| decode_name(&cd[c.start + 46..c.start + 46 + c.name_len], c.flags) == name)
        .ok_or_else(|| if crate::lang::is_en() { format!("No {name} in the zip") } else { format!("zip の中に {name} がありません") })?;
    let broken = || -> String { crate::lang::tr("zip が壊れています（項目がはみ出しています）", "Broken zip (entry overruns)").into() };
    // 項目の頭（30 バイト）を読み、名前と拡張の長さから中身の位置を出す
    if (c.lh_off as u64).saturating_add(30) > len {
        return Err(broken());
    }
    let mut lh = [0u8; 30];
    f.seek(SeekFrom::Start(c.lh_off as u64)).map_err(ctx)?;
    f.read_exact(&mut lh).map_err(ctx)?;
    let head = 30 + u16le(&lh, 26) as u64 + u16le(&lh, 28) as u64;
    let end = (c.lh_off as u64).checked_add(head).and_then(|s| s.checked_add(c.csize));
    if end.is_none_or(|e| e > len) || c.csize > max as u64 * 2 + (1 << 20) {
        return Err(broken());
    }
    // 頭と中身だけを並べたバイト列にして、全体を読んだ時と同じ取り出し方を使う（項目の位置は 0 にずらす）
    let mut part = lh.to_vec();
    part.resize(head as usize + c.csize as usize, 0);
    f.read_exact(&mut part[30..]).map_err(ctx)?;
    let moved = Cd { lh_off: 0, ..c.clone() };
    extract(&part, &cd, &moved, name, max)
}

/// zip のファイルの目録を読む。(開いたファイル, 目録のバイト列, 目録の項目, ファイルの長さ)。
fn zip_cd_of_file(path: &Path) -> Result<(std::fs::File, Vec<u8>, Vec<Cd>, u64), String> {
    use std::io::{Read, Seek, SeekFrom};
    let ctx = |e: std::io::Error| format!("{}\n{e}", path.display());
    let mut f = std::fs::File::open(path).map_err(ctx)?;
    let len = f.metadata().map_err(ctx)?.len();
    let tail_len = len.min(22 + 65_535);
    let mut tail = vec![0u8; tail_len as usize];
    f.seek(SeekFrom::Start(len - tail_len)).map_err(ctx)?;
    f.read_exact(&mut tail).map_err(ctx)?;
    let e = find_eocd(&tail, (len - tail_len) as usize)?;
    if e.cd_off as u64 + e.cd_size as u64 > e.pos as u64 || e.cd_size > 64 << 20 {
        return Err(crate::lang::tr("zip が壊れています（目録の位置が不正です）", "Broken zip (invalid central directory position)").into());
    }
    let mut cd = vec![0u8; e.cd_size];
    f.seek(SeekFrom::Start(e.cd_off as u64)).map_err(ctx)?;
    f.read_exact(&mut cd).map_err(ctx)?;
    let cds = read_cd(&cd, &e)?;
    Ok((f, cd, cds, len))
}

/// フォルダなら中を、tar 系ならその一覧を、そうでなければ zip の目録を一覧にする。
pub fn list_path(p: &Path) -> Result<Vec<Entry>, String> {
    if p.is_dir() {
        Ok(scan_path(p, &ScanCtl::default())?.entries)
    } else if let Some(k) = tarlist::kind_of(p) {
        tarlist::list_file(p, k)
    } else if let Some(k) = image_kind(p) {
        match k {
            ImageKind::Ext => extfs::list_file(p),
            ImageKind::Ntfs => super::ntfs::list_file(p),
            ImageKind::Iso => isofs::list_file(p),
            ImageKind::ThumbCache => super::thumbcache::list_file(p),
            ImageKind::Icon => super::iconfile::list_file(p),
            ImageKind::Sqlite => super::sqlite::list_file(p),
            ImageKind::Pe => super::pefile::list_file(p),
            ImageKind::Cab => super::cabfile::list_file(p),
        }
    } else {
        list_zip_file(p)
    }
}

/// zip（ファイル全体のバイト列）から、名前が `name` の項目 1 つの中身を取り出す。`max` は展開後の上限（超えたらエラー）。
/// 無圧縮（0）と deflate（8）だけ読む。暗号化・ZIP64・その他の圧縮方式はエラー。名前は `/` 区切り・大文字小文字を区別して比べる。
pub fn read_entry(bytes: &[u8], name: &str, max: usize) -> Result<Vec<u8>, String> {
    let e = find_eocd(bytes, 0)?;
    let cd = cd_slice(bytes, &e)?;
    let cds = read_cd(cd, &e)?;
    let c = cds
        .iter()
        .find(|c| decode_name(&cd[c.start + 46..c.start + 46 + c.name_len], c.flags) == name)
        .ok_or_else(|| if crate::lang::is_en() { format!("No {name} in the zip") } else { format!("zip の中に {name} がありません") })?;
    extract(bytes, cd, c, name, max)
}

/// 目録を 1 度だけ読んで名前で引けるようにした zip（同じ zip から何百もの項目を読むとき。
/// `read_entry` は呼ぶたびに目録を読み直して名前を順に比べる）。
pub struct ZipIndex<'a> {
    bytes: &'a [u8],
    cd: &'a [u8],
    cds: Vec<Cd>,
    by_name: std::collections::HashMap<String, usize>,
}

impl<'a> ZipIndex<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<ZipIndex<'a>, String> {
        let e = find_eocd(bytes, 0)?;
        let cd = cd_slice(bytes, &e)?;
        let cds = read_cd(cd, &e)?;
        let mut by_name = std::collections::HashMap::with_capacity(cds.len());
        for (i, c) in cds.iter().enumerate() {
            by_name.entry(decode_name(&cd[c.start + 46..c.start + 46 + c.name_len], c.flags)).or_insert(i); // 同じ名前は最初の物（read_entry と同じ）
        }
        Ok(ZipIndex { bytes, cd, cds, by_name })
    }

    /// `read_entry` と同じ。
    pub fn read(&self, name: &str, max: usize) -> Result<Vec<u8>, String> {
        let i = *self.by_name.get(name).ok_or_else(|| if crate::lang::is_en() { format!("No {name} in the zip") } else { format!("zip の中に {name} がありません") })?;
        extract(self.bytes, self.cd, &self.cds[i], name, max)
    }
}

/// 目録の 1 件 `c`（名前は `name`）の中身を取り出す。
fn extract(bytes: &[u8], cd: &[u8], c: &Cd, name: &str, max: usize) -> Result<Vec<u8>, String> {
    if c.flags & 1 != 0 {
        return Err(crate::lang::tr("暗号化された zip には対応していません", "Encrypted zip files are not supported").into());
    }
    if c.usize_ > max as u64 {
        return Err(if crate::lang::is_en() { format!("{name} is too large") } else { format!("{name} が大きすぎます") });
    }
    let method = u16le(cd, c.start + 10);
    let lh = c.lh_off;
    if lh.saturating_add(30) > bytes.len() || u32le(bytes, lh) != 0x0403_4b50 {
        return Err(crate::lang::tr("zip が壊れています（項目の先頭が不正です）", "Broken zip (invalid entry start)").into());
    }
    let start = lh + 30 + u16le(bytes, lh + 26) as usize + u16le(bytes, lh + 28) as usize;
    let end = start.checked_add(c.csize as usize).filter(|&end| end <= bytes.len());
    let Some(end) = end else { return Err(crate::lang::tr("zip が壊れています（項目がはみ出しています）", "Broken zip (entry overruns)").into()) };
    let data = &bytes[start..end];
    match method {
        0 => Ok(data.to_vec()),
        8 => crate::neo::inflate::inflate(data, max),
        m => Err(if crate::lang::is_en() { format!("Unsupported compression method ({m})") } else { format!("対応していない圧縮方式です（{m}）") }),
    }
}

/// zip（ファイル全体のバイト列）の、フォルダ以外の全項目を順に読んで `f(名前, 中身)` に渡す。目録は 1 回だけ読む。
/// `max` を超える項目・暗号化・対応しない圧縮方式の項目は飛ばす。`f` が false を返したらそこで止める。
pub fn each_zip_file(bytes: &[u8], max: usize, mut f: impl FnMut(&str, Vec<u8>) -> bool) -> Result<(), String> {
    let e = find_eocd(bytes, 0)?;
    let cd = cd_slice(bytes, &e)?;
    let cds = read_cd(cd, &e)?;
    for c in &cds {
        let name = decode_name(&cd[c.start + 46..c.start + 46 + c.name_len], c.flags);
        if name.ends_with('/') || c.usize_ > max as u64 {
            continue;
        }
        if let Ok(data) = extract(bytes, cd, c, &name, max) {
            if !f(&name, data) {
                break;
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ 本文の検索

/// 本文を探すファイル 1 つの大きさの上限（これより大きいファイルは探さない）。
pub const CONTENT_MAX_FILE: usize = 4 << 20;

/// 文字のファイルなら、その文字にする。NUL を含む（バイナリ）・文字として読めない物は None。
/// UTF-8（BOM があれば除く）、UTF-16（BOM 付き）、Shift_JIS の順に試す。
fn text_of(b: &[u8]) -> Option<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    if b.starts_with(&[0xFF, 0xFE]) {
        return Some(encoding_rs::UTF_16LE.decode_with_bom_removal(b).0);
    }
    if b.starts_with(&[0xFE, 0xFF]) {
        return Some(encoding_rs::UTF_16BE.decode_with_bom_removal(b).0);
    }
    if b[..b.len().min(8192)].contains(&0) {
        return None;
    }
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(b);
    match std::str::from_utf8(b) {
        Ok(s) => Some(Cow::Borrowed(s)),
        Err(_) => encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(b),
    }
}

/// `data` の本文に `needle` が含まれるか。大文字を含まなければ ASCII の大文字小文字を無視する（本文の検索と同じ）。
fn content_has(data: &[u8], needle: &str) -> bool {
    let Some(t) = text_of(data) else { return false };
    if needle.bytes().any(|b| b.is_ascii_uppercase()) {
        t.contains(needle)
    } else {
        t.to_ascii_lowercase().contains(needle)
    }
}

/// フォルダ・zip の中のファイルのうち、本文に `needle` を含む物のパスを返す（`Entry::path` と同じ形、一覧の順）。
/// `cancel` が true を返したら、そこで打ち切る（打ち直されたとき）。
pub fn search_contents<L: Listing + ?Sized>(root: &Path, entries: &L, needle: &str, cancel: &(dyn Fn() -> bool + Sync)) -> Vec<String> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    scan_files(root, entries, cancel, &|path, data| content_has(data, needle).then(|| path.to_string()))
}

/// `search_contents` と同じ範囲から、一致した行を一覧の順に集める。(行, `linehits::MAX_HITS` で打ち切ったか)。
pub fn search_lines<L: Listing + ?Sized>(root: &Path, entries: &L, needle: &str, cancel: &(dyn Fn() -> bool + Sync)) -> (Vec<super::linehits::Hit>, bool) {
    use super::linehits::{of_text, MAX_HITS};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let needle = needle.trim();
    if needle.is_empty() {
        return (Vec::new(), false);
    }
    let found = AtomicUsize::new(0);
    let stop = || cancel() || found.load(Ordering::Relaxed) > MAX_HITS;
    let mut hits: Vec<_> = scan_files(root, entries, &stop, &|path, data| {
        let v = of_text(path, &text_of(data)?, needle, MAX_HITS + 1);
        found.fetch_add(v.len(), Ordering::Relaxed);
        (!v.is_empty()).then_some(v)
    })
    .into_iter()
    .flatten()
    .collect();
    let cut = hits.len() > MAX_HITS;
    hits.truncate(MAX_HITS);
    (hits, cut)
}

/// フォルダ・zip・ディスクイメージの中のファイルを読んで `test(道筋, 中身)` に渡し、Some の結果を一覧の順に集める。
/// tar 系は目録しか読めないので探さない。大きさが `CONTENT_MAX_FILE` を超える物は飛ばす。フォルダは並列に読む。
fn scan_files<L: Listing + ?Sized, T: Send>(root: &Path, entries: &L, cancel: &(dyn Fn() -> bool + Sync), test: &(dyn Fn(&str, &[u8]) -> Option<T> + Sync)) -> Vec<T> {
    let mut hits = Vec::new();
    let mut take = |name: &str, data: Vec<u8>| {
        if cancel() {
            return false;
        }
        hits.extend(test(name, &data));
        true
    };
    if root.is_dir() {
        return scan_folder(root, entries, cancel, test);
    } else if is_zip_path(root) {
        let Ok(len) = std::fs::metadata(root).map(|m| m.len()) else { return hits };
        if len > MAX_ZIP {
            return hits;
        }
        let Ok(bytes) = std::fs::read(root) else { return hits };
        let _ = each_zip_file(&bytes, CONTENT_MAX_FILE, take);
    } else if let Some(k) = image_kind(root) {
        let max = CONTENT_MAX_FILE as u64;
        let _ = match k {
            ImageKind::Ext => extfs::each_file(root, max, &mut take),
            ImageKind::Ntfs => super::ntfs::each_file(root, max, &mut take),
            ImageKind::Iso => isofs::each_file(root, max, &mut take),
            ImageKind::ThumbCache => super::thumbcache::each_file(root, max, &mut take),
            ImageKind::Icon => super::iconfile::each_file(root, max, &mut take),
            ImageKind::Sqlite => super::sqlite::each_file(root, max, &mut take),
            ImageKind::Pe => super::pefile::each_file(root, max, &mut take),
            ImageKind::Cab => super::cabfile::each_file(root, max, &mut take),
        };
    }
    hits
}

/// `scan_files` のフォルダ。一覧をたどりながら、最大 8 本のスレッドで読む（道筋は少しずつ渡し、何百万件でもためない）。
fn scan_folder<L: Listing + ?Sized, T: Send>(root: &Path, entries: &L, cancel: &(dyn Fn() -> bool + Sync), test: &(dyn Fn(&str, &[u8]) -> Option<T> + Sync)) -> Vec<T> {
    use std::sync::{mpsc::sync_channel, Mutex};
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let (tx, rx) = sync_channel::<(usize, String)>(workers * 32);
    let rx = Mutex::new(rx);
    let found: Mutex<Vec<(usize, T)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let next = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok((i, path)) = next else { break };
                if cancel() {
                    continue; // 残りは読まずに受け取るだけ（送る側を待たせない）
                }
                let Ok(data) = std::fs::read(root.join(&path)) else { continue };
                if let Some(t) = test(&path, &data) {
                    found.lock().unwrap_or_else(|e| e.into_inner()).push((i, t));
                }
            });
        }
        let mut i = 0;
        entries.visit(&mut |path, is_dir, size, _| {
            if !is_dir && size <= CONTENT_MAX_FILE as u64 {
                i += 1;
                return !cancel() && tx.send((i, path.to_string())).is_ok();
            }
            !cancel()
        });
        drop(tx); // 受け取る側が終わる
    });
    let mut found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    found.sort_unstable_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, t)| t).collect()
}

// ------------------------------------------------------------------ 名前の検査と、編集用の文字

pub fn to_edit_text(entries: &[Entry]) -> String {
    let mut s = String::new();
    for e in entries {
        s.push_str(&e.path);
        s.push('\n');
    }
    s
}

/// 編集された文字を、元の一覧と同じ並びの新しいパスに直す。行数が違う・使えない名前があればエラー。
/// フォルダの行は、末尾の `/` が抜けていても補う。
pub fn parse_edit_text(text: &str, old: &[Entry]) -> Result<Vec<String>, String> {
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    if lines.len() != old.len() {
        return Err(if crate::lang::is_en() { format!(
            "The line count differs from the original (original {} lines, now {} lines). Lines cannot be added or removed; change only the names.",
            old.len(),
            lines.len()
        ) } else { format!(
            "行数が元と違います（元 {} 行 / 今 {} 行）。行の追加・削除はできません。名前だけを直してください。",
            old.len(),
            lines.len()
        ) });
    }
    let new: Vec<String> = lines
        .iter()
        .zip(old)
        .map(|(l, o)| if o.is_dir && !l.is_empty() && !l.ends_with('/') { format!("{l}/") } else { l.to_string() })
        .collect();
    check_new_paths(old, &new)?;
    let new = follow_dir_renames(old, new);
    check_new_paths(old, &new)?;
    Ok(new)
}

/// フォルダの行だけを書き換えたとき、その中の（行を直していない）項目も一緒に移す。
/// 一番近い「名前を変えたフォルダ」の新しい名前を使う。子の行を自分で直したものはそのまま。
fn follow_dir_renames(old: &[Entry], new: Vec<String>) -> Vec<String> {
    let moved: Vec<(&str, &str)> =
        old.iter().zip(&new).filter(|(o, n)| o.is_dir && o.path != **n).map(|(o, n)| (o.path.as_str(), n.as_str())).collect();
    if moved.is_empty() {
        return new;
    }
    old.iter()
        .zip(&new)
        .map(|(o, n)| {
            if o.path != *n {
                return n.clone();
            }
            match moved.iter().filter(|(od, _)| o.path.len() > od.len() && o.path.starts_with(od)).max_by_key(|(od, _)| od.len()) {
                Some((od, nd)) => format!("{nd}{}", &o.path[od.len()..]),
                None => n.clone(),
            }
        })
        .collect()
}

fn bad_component(c: &str) -> Option<&'static str> {
    if c.is_empty() {
        Some(crate::lang::tr("空の階層があります", "Empty path component"))
    } else if c == "." || c == ".." {
        Some(crate::lang::tr("`.` と `..` は使えません", "`.` and `..` cannot be used"))
    } else if c.chars().any(|ch| ch == '\\' || ch == ':' || ch.is_control()) {
        Some(crate::lang::tr("`\\` `:` や制御文字は使えません", "`\\` `:` and control characters cannot be used"))
    } else {
        None
    }
}

/// 変更された行だけを厳しく調べる（元からある変わった名前は、触らなければそのまま通す）。
pub fn check_new_paths(old: &[Entry], new: &[String]) -> Result<(), String> {
    if old.len() != new.len() {
        return Err(if crate::lang::is_en() { format!("The line count differs from the original (original {} lines, now {} lines)", old.len(), new.len()) } else { format!("行数が元と違います（元 {} 行 / 今 {} 行）", old.len(), new.len()) });
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for (i, (o, n)) in old.iter().zip(new).enumerate() {
        let line = i + 1;
        if o.path != *n {
            if n.is_empty() || n == "/" {
                return Err(if crate::lang::is_en() { format!("Line {line}: name is empty") } else { format!("{line} 行目: 名前が空です") });
            }
            if n.starts_with('/') {
                return Err(if crate::lang::is_en() { format!("Line {line}: absolute paths starting with `/` cannot be used") } else { format!("{line} 行目: `/` で始まる絶対パスは使えません") });
            }
            if o.is_dir != n.ends_with('/') {
                return Err(if crate::lang::is_en() { format!(
                    "Line {line}: {}",
                    if o.is_dir { crate::lang::tr("フォルダの名前は `/` で終わらせてください", "Folder names must end with `/`") } else { crate::lang::tr("ファイルの名前を `/` で終わらせることはできません", "File names cannot end with `/`") }
                ) } else { format!(
                    "{line} 行目: {}",
                    if o.is_dir { crate::lang::tr("フォルダの名前は `/` で終わらせてください", "Folder names must end with `/`") } else { crate::lang::tr("ファイルの名前を `/` で終わらせることはできません", "File names cannot end with `/`") }
                ) });
            }
            for c in n.trim_end_matches('/').split('/') {
                if let Some(why) = bad_component(c) {
                    return Err(if crate::lang::is_en() { format!("Line {line}: {why} ({n})") } else { format!("{line} 行目: {why}（{n}）") });
                }
            }
            if n.len() > 1024 {
                return Err(if crate::lang::is_en() { format!("Line {line}: path is too long") } else { format!("{line} 行目: パスが長すぎます") });
            }
        }
        if !seen.insert(n.as_str()) {
            return Err(if crate::lang::is_en() { format!("Line {line}: two items have the same name ({n})") } else { format!("{line} 行目: 同じ名前が 2 つあります（{n}）") });
        }
    }
    // ファイルの名前が、別の項目の親フォルダの名前と衝突していないか
    let files: HashSet<&str> = new.iter().zip(old).filter(|(_, o)| !o.is_dir).map(|(n, _)| n.as_str()).collect();
    for n in new {
        for (idx, ch) in n.trim_end_matches('/').char_indices() {
            if ch == '/' && files.contains(&n[..idx]) {
                return Err(if crate::lang::is_en() { format!("File '{}' is also used as a folder ({n})", &n[..idx]) } else { format!("ファイル「{}」はフォルダとしても使われています（{n}）", &n[..idx]) });
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ zip の書き換え

/// extra 領域から Info-ZIP の Unicode Path（0x7075）を除く。名前を変えたのに古い名前が優先されるのを防ぐ。
fn strip_unicode_path(extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(extra.len());
    let mut i = 0;
    while i + 4 <= extra.len() {
        let id = u16le(extra, i);
        let len = u16le(extra, i + 2) as usize;
        let end = (i + 4 + len).min(extra.len());
        if id != 0x7075 {
            out.extend_from_slice(&extra[i..end]);
        }
        i = end;
    }
    out.extend_from_slice(&extra[i..]);
    out
}

/// zip の名前だけを書き換えた新しいバイト列を返す。`new` は `list_zip` と同じ並び。
/// 圧縮データは 1 バイトも変えずにコピーする。変えた名前は UTF-8（フラグ付き）で書く。
pub fn rename_zip(bytes: &[u8], new: &[String]) -> Result<Vec<u8>, String> {
    let e = find_eocd(bytes, 0)?;
    let cd = cd_slice(bytes, &e)?;
    let cds = read_cd(cd, &e)?;
    let old = entries_of(cd, &cds);
    check_new_paths(&old, new)?;

    // ローカルヘッダーの位置を並べ、各項目が占める範囲（ヘッダー + データ + あれば data descriptor）を決める
    let mut order: Vec<usize> = (0..cds.len()).collect();
    order.sort_by_key(|&i| cds[i].lh_off);
    for w in order.windows(2) {
        if cds[w[0]].lh_off == cds[w[1]].lh_off {
            return Err(crate::lang::tr("対応していない zip です（同じ位置を指す項目があります）", "Unsupported zip (entries point to the same location)").into());
        }
    }
    if let Some(&f) = order.first() {
        if cds[f].lh_off != 0 {
            return Err(crate::lang::tr("対応していない zip です（先頭に余分なデータがあります）", "Unsupported zip (extra data at the start)").into());
        }
    }
    // 位置は書かれた値なので、どれも中央ディレクトリより前にあるか確かめる（後ろを指すと範囲外を読んで落ちる）
    if order.last().is_some_and(|&l| cds[l].lh_off.checked_add(30).is_none_or(|x| x > e.cd_off) || e.cd_off > bytes.len()) {
        return Err(crate::lang::tr("zip が壊れています（ローカルヘッダーの位置が範囲外です）", "Broken zip (local header offset out of range)").into());
    }
    let mut span_end = vec![0usize; cds.len()];
    for (k, &i) in order.iter().enumerate() {
        span_end[i] = order.get(k + 1).map_or(e.cd_off, |&j| cds[j].lh_off);
    }

    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() + 64);
    let mut new_off = vec![0usize; cds.len()];
    for &i in &order {
        let c = &cds[i];
        let (s, end) = (c.lh_off, span_end[i]);
        if s + 30 > end || u32le(bytes, s) != 0x0403_4b50 {
            return Err(crate::lang::tr("zip が壊れています（ローカルヘッダーが見つかりません）", "Broken zip (local header not found)").into());
        }
        let (ln, lx) = (u16le(bytes, s + 26) as usize, u16le(bytes, s + 28) as usize);
        let body = s + 30 + ln + lx;
        if body > end {
            return Err(crate::lang::tr("zip が壊れています（ローカルヘッダーがはみ出しています）", "Broken zip (local header overruns)").into());
        }
        new_off[i] = out.len();
        if old[i].path == new[i] {
            out.extend_from_slice(&bytes[s..end]);
            continue;
        }
        let name = new[i].as_bytes();
        let extra = strip_unicode_path(&bytes[s + 30 + ln..body]);
        let mut hdr = bytes[s..s + 30].to_vec();
        if !new[i].is_ascii() {
            let f = u16le(&hdr, 6) | 0x800;
            hdr[6..8].copy_from_slice(&f.to_le_bytes());
        }
        hdr[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        hdr[28..30].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(name);
        out.extend_from_slice(&extra);
        out.extend_from_slice(&bytes[body..end]);
    }

    let cd_start = out.len();
    for (i, c) in cds.iter().enumerate() {
        let p = c.start;
        let mut hdr = cd[p..p + 46].to_vec();
        let name_raw = &cd[p + 46..p + 46 + c.name_len];
        let extra_raw = &cd[p + 46 + c.name_len..p + 46 + c.name_len + c.extra_len];
        let comment = &cd[p + 46 + c.name_len + c.extra_len..p + 46 + c.name_len + c.extra_len + c.comment_len];
        let (name, extra): (Vec<u8>, Vec<u8>) = if old[i].path == new[i] {
            (name_raw.to_vec(), extra_raw.to_vec())
        } else {
            if !new[i].is_ascii() {
                let f = u16le(&hdr, 8) | 0x800;
                hdr[8..10].copy_from_slice(&f.to_le_bytes());
            }
            (new[i].as_bytes().to_vec(), strip_unicode_path(extra_raw))
        };
        if name.len() > 0xFFFF || extra.len() > 0xFFFF {
            return Err(if crate::lang::is_en() { format!("Item {}: name is too long", i + 1) } else { format!("{} 件目: 名前が長すぎます", i + 1) });
        }
        hdr[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        hdr[30..32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        hdr[42..46].copy_from_slice(&(new_off[i] as u32).to_le_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&name);
        out.extend_from_slice(&extra);
        out.extend_from_slice(comment);
    }
    let cd_size = out.len() - cd_start;
    if out.len() as u64 >= 0xFFFF_FFFF {
        return Err(crate::lang::tr("結果が 4 GiB を超えるため書けません（ZIP64 未対応）", "Cannot write: the result exceeds 4 GiB (ZIP64 is not supported)").into());
    }
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(cds.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cds.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd_size as u32).to_le_bytes());
    out.extend_from_slice(&(cd_start as u32).to_le_bytes());
    out.extend_from_slice(&(e.comment.len() as u16).to_le_bytes());
    out.extend_from_slice(&e.comment);
    Ok(out)
}

// ------------------------------------------------------------------ フォルダの名前変更

fn rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for c in rel.trim_end_matches('/').split('/') {
        p.push(c);
    }
    p
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// `to` にある物が `from` そのもの（大文字小文字だけ違う名前で、大文字小文字を区別しないファイルシステムが同じ物を返す）か。
/// 大文字小文字だけの改名で「すでに存在します」にしないため。区別するファイルシステムで別のファイルなら false。
fn same_entry_other_case(root: &Path, from: &str, to: &str) -> bool {
    if from == to || from.to_lowercase() != to.to_lowercase() {
        return false;
    }
    let (a, b) = (std::fs::symlink_metadata(rel_path(root, from)), std::fs::symlink_metadata(rel_path(root, to)));
    let (Ok(a), Ok(b)) = (a, b) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        // Windows: 標準ライブラリでは同一性を比べられない。NTFS は普通は区別しないので、大きさと種類で確かめる
        a.len() == b.len() && a.is_dir() == b.is_dir() && a.modified().ok() == b.modified().ok()
    }
}

/// 一覧の名前変更をフォルダに適用する。変えたファイルの数を返す。
/// 途中で失敗したら、動かしたファイルを元に戻す（作ったフォルダは残ることがある）。
pub fn rename_dir(root: &Path, old: &[Entry], new: &[String]) -> Result<usize, String> {
    check_new_paths(old, new)?;
    let all_moving: Vec<(usize, &str, &str)> = old
        .iter()
        .zip(new)
        .enumerate()
        .filter(|(_, (o, n))| !o.is_dir && o.path != **n)
        .map(|(i, (o, n))| (i, o.path.as_str(), n.as_str()))
        .collect();
    // 中身ごと同じ形で名前が変わるだけのフォルダは、fs::rename で丸ごと動かす。1 つずつ動かすと、一覧に無い物
    // （走査で飛ばしたリンクや読めない物、走査の後にできた物）が元の場所に残り、フォルダが二つに分かれる
    let whole = whole_dir_moves(root, old, new);
    let in_whole = |p: &str| whole.iter().any(|(od, _)| p.starts_with(od.as_str()));
    let whole_files = all_moving.iter().filter(|m| in_whole(m.1)).count();
    let moving: Vec<(usize, &str, &str)> = all_moving.iter().copied().filter(|m| !in_whole(m.1)).collect();
    let old_files: HashSet<&str> = moving.iter().map(|m| m.1).collect();

    // 事前の検査: 行き先が既にある・リンクの中へ入る、は全部ここで止める
    for &(_, from, to) in &moving {
        if exists(&rel_path(root, to)) && !old_files.contains(to) && !same_entry_other_case(root, from, to) {
            return Err(if crate::lang::is_en() { format!("Already exists: {to}") } else { format!("すでに存在します: {to}") });
        }
    }
    let mut targets: Vec<&str> = moving.iter().map(|m| m.2).collect();
    targets.extend(old.iter().zip(new).filter(|(o, n)| o.is_dir && o.path != **n).map(|(_, n)| n.as_str()));
    for t in targets {
        let mut acc = String::new();
        for c in t.trim_end_matches('/').split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(c);
            if let Ok(m) = std::fs::symlink_metadata(rel_path(root, &acc)) {
                let last = acc.len() == t.trim_end_matches('/').len();
                if m.file_type().is_symlink() || (!last && !m.is_dir()) || (last && t.ends_with('/') && !m.is_dir()) {
                    return Err(if crate::lang::is_en() { format!("Destination cannot be used: {t}") } else { format!("行き先に使えない場所です: {t}") });
                }
            }
        }
    }

    // 0) 丸ごと動かすフォルダ（行き先は無く、ほかの移動と重ならないことを確かめてある）
    let mut moved_dirs: Vec<(PathBuf, PathBuf)> = Vec::new(); // (今の場所, 元の場所)
    for (od, nd) in &whole {
        let (src, dst) = (rel_path(root, od), rel_path(root, nd));
        let step = dst.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::rename(&src, &dst));
        if let Err(e) = step {
            for (now, orig) in moved_dirs.iter().rev() {
                let _ = std::fs::rename(now, orig);
            }
            return Err(if crate::lang::is_en() { format!("Could not rename (moved items were put back)\n{od}: {e}") } else { format!("名前を変更できませんでした（動かしたものは元に戻しました）\n{od}: {e}") });
        }
        moved_dirs.push((dst, src));
    }

    // 1) 一時の置き場へ全部動かす（入れ替えのような衝突を避ける） 2) 行き先へ動かす
    let tmp = root.join(format!(".neonote_rename_{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        for (now, orig) in moved_dirs.iter().rev() {
            let _ = std::fs::rename(now, orig);
        }
        return Err(e.to_string());
    }
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new(); // (今の場所, 元の場所)
    let mut fail: Option<String> = None;
    for &(i, from, _) in &moving {
        let (src, dst) = (rel_path(root, from), tmp.join(i.to_string()));
        match std::fs::rename(&src, &dst) {
            Ok(()) => done.push((dst, src)),
            Err(e) => {
                fail = Some(format!("{from}: {e}"));
                break;
            }
        }
    }
    if fail.is_none() {
        for (k, &(_, from, to)) in moving.iter().enumerate() {
            let dst = rel_path(root, to);
            let step = dst.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::rename(&done[k].0, &dst));
            match step {
                Ok(()) => done[k] = (dst, rel_path(root, from)),
                Err(e) => {
                    fail = Some(format!("{to}: {e}"));
                    break;
                }
            }
        }
    }
    if let Some(msg) = fail {
        for (now, orig) in done.iter().rev() {
            let _ = std::fs::rename(now, orig);
        }
        let _ = std::fs::remove_dir(&tmp);
        for (now, orig) in moved_dirs.iter().rev() {
            let _ = std::fs::rename(now, orig);
        }
        return Err(if crate::lang::is_en() { format!("Could not rename (moved items were put back)\n{msg}") } else { format!("名前を変更できませんでした（動かしたものは元に戻しました）\n{msg}") });
    }
    let _ = std::fs::remove_dir(&tmp);

    // フォルダ: 新しい名前を作り（空のフォルダも動いたことになる）、使われなくなった元のフォルダを、空なら消す
    for (o, n) in old.iter().zip(new) {
        if o.is_dir && o.path != *n {
            let _ = std::fs::create_dir_all(rel_path(root, n));
        }
    }
    let kept: HashSet<&str> = new.iter().map(String::as_str).collect();
    let mut dirs: Vec<&str> = old.iter().filter(|o| o.is_dir && !kept.contains(o.path.as_str())).map(|o| o.path.as_str()).collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in dirs {
        let _ = std::fs::remove_dir(rel_path(root, d)); // 空でなければ失敗する。それでよい
    }
    Ok(moving.len() + whole_files)
}

/// 丸ごと動かせるフォルダ（元の名前, 新しい名前。どちらも末尾は '/'）。外側の物だけ。
/// 中の項目がすべて同じ前置きの付け替えで、行き先がまだ無く、ほかの移動の元や行き先と重ならない物に限る。
fn whole_dir_moves(root: &Path, old: &[Entry], new: &[String]) -> Vec<(String, String)> {
    let mut cands: Vec<(String, String)> = Vec::new();
    for (o, n) in old.iter().zip(new) {
        if !o.is_dir || o.path == *n || !o.path.ends_with('/') || !n.ends_with('/') {
            continue;
        }
        let (od, nd) = (o.path.as_str(), n.as_str());
        // 大文字小文字だけの改名（dir/ → Dir/）は、区別しないファイルシステムでは行き先が「ある」ように見えるが、丸ごと動かせる
        let case_only = same_entry_other_case(root, od.trim_end_matches('/'), nd.trim_end_matches('/'));
        if (!case_only && (nd.starts_with(od) || od.starts_with(nd))) || (exists(&rel_path(root, nd)) && !case_only) {
            continue;
        }
        let follows = old.iter().zip(new).all(|(e, m)| !e.path.starts_with(od) || m.strip_prefix(nd) == Some(&e.path[od.len()..]));
        // ほかの項目が、このフォルダの元や行き先の中へ入ってこない
        let alone = old.iter().zip(new).all(|(e, m)| e.path.starts_with(od) || (!m.starts_with(od) && !m.starts_with(nd)));
        if follows && alone {
            cands.push((od.to_string(), nd.to_string()));
        }
    }
    cands.sort_by_key(|(od, _)| od.len());
    let mut out: Vec<(String, String)> = Vec::new();
    for (od, nd) in cands {
        if out.iter().any(|(o, n)| od.starts_with(o.as_str()) || nd.starts_with(n.as_str()) || n.starts_with(nd.as_str())) {
            continue;
        }
        out.push((od, nd));
    }
    out
}

// ------------------------------------------------------------------ 階層の表示

/// 階層の 1 つ（フォルダが先・名前順。フォルダの大きさは中身の合計）。
pub struct Node {
    /// 名前（同じ名前は 1 つの実体を分け合う。面積図の木とも分け合う）。
    pub name: std::sync::Arc<str>,
    pub is_dir: bool,
    pub size: u64,
    pub packed: u64,
    pub children: Vec<Node>,
}

pub fn build_tree<L: Listing + ?Sized>(entries: &L) -> Node {
    // 平らな配列に作ってから木にする。子の探しは「親 → (名前 → 番号)」の表なので、
    // 1 つのフォルダに何十万の項目があっても、件数に比例する時間で作れる（以前は兄弟を順に探して 2 乗になっていた）
    use crate::neo::fxhash::FxMap;
    struct Slot {
        name: std::sync::Arc<str>,
        is_dir: bool,
        size: u64,
        packed: u64,
        kids: Vec<usize>,
    }
    // 同じ名前は 1 つの実体を分け合う（desktop.ini・index.js などは何千回も出る）
    let mut names: std::collections::HashSet<std::sync::Arc<str>, std::hash::BuildHasherDefault<crate::neo::fxhash::FxHasher>> = Default::default();
    let mut intern = move |c: &str| -> std::sync::Arc<str> {
        if let Some(a) = names.get(c) {
            return a.clone();
        }
        let a: std::sync::Arc<str> = c.into();
        names.insert(a.clone());
        a
    };
    // 走査の結果のように、パスが重ならず `//` も無い一覧なら、ファイルは同じ名前の物と合わせる必要が無い。
    // そのときはファイルを表に入れない（表に入るのはフォルダだけになり、ドライブ全体でも表が小さく速い）
    let unique = entries.sorted_unique();
    let mut slots: Vec<Slot> = Vec::with_capacity(entries.count() + 1);
    slots.push(Slot { name: "".into(), is_dir: true, size: 0, packed: 0, kids: Vec::new() });
    let mut dirs: FxMap<usize, FxMap<Box<str>, usize>> = Default::default();
    let mut files: FxMap<usize, FxMap<Box<str>, usize>> = Default::default();
    entries.visit(&mut |path, e_dir, e_size, e_packed| {
        let path = path.trim_end_matches('/');
        let mut comps = path.split('/').filter(|c| !c.is_empty()).peekable();
        let mut cur = 0usize;
        while let Some(c) = comps.next() {
            let last = comps.peek().is_none();
            let is_dir = !last || e_dir;
            let table = if is_dir { &mut dirs } else { &mut files };
            let found = if unique && !is_dir { None } else { table.get(&cur).and_then(|m| m.get(c)).copied() };
            let at = match found {
                Some(a) => a,
                None => {
                    let a = slots.len();
                    slots.push(Slot { name: intern(c), is_dir, size: 0, packed: 0, kids: Vec::new() });
                    slots[cur].kids.push(a);
                    if is_dir || !unique {
                        table.entry(cur).or_default().insert(c.into(), a);
                    }
                    a
                }
            };
            cur = at;
            if last && !e_dir {
                slots[cur].size = e_size;
                slots[cur].packed = e_packed.unwrap_or(0);
            }
        }
        true
    });
    drop(dirs);
    drop(files);
    // 深い入れ子でもスタックが溢れないよう、再帰を使わずに組む（子を先に作る: 番号の大きい方から）
    let mut built: Vec<Option<Node>> = Vec::with_capacity(slots.len());
    built.resize_with(slots.len(), || None);
    for i in (0..slots.len()).rev() {
        let kids = std::mem::take(&mut slots[i].kids);
        let name = slots[i].name.clone();
        let s = &slots[i];
        let mut children: Vec<Node> = kids.iter().map(|&k| built[k].take().unwrap()).collect();
        let (size, packed) = if s.is_dir { (children.iter().map(|c| c.size).sum(), children.iter().map(|c| c.packed).sum()) } else { (s.size, s.packed) };
        if children.len() > 1 {
            // 小文字の写しを作らずに比べる（何百万の名前の写しを作ると、時間もメモリも食う）
            children.sort_unstable_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| cmp_lower(&a.name, &b.name)).then_with(|| a.name.cmp(&b.name)));
        }
        built[i] = Some(Node { name, is_dir: s.is_dir, size, packed, children });
    }
    built[0].take().unwrap()
}

/// 小文字にした名前どうしの比較（`a.to_lowercase().cmp(&b.to_lowercase())` と同じ順。写しを作らない）。
fn cmp_lower(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()));
    }
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

/// 木の中のフォルダの数（根は数えない）。
pub fn count_dirs(n: &Node) -> usize {
    let mut k = 0;
    let mut stack = vec![n];
    while let Some(m) = stack.pop() {
        for c in &m.children {
            if c.is_dir {
                k += 1;
                stack.push(c);
            }
        }
    }
    k
}

/// 検索（検索バー）: 階層 `root` から、名前が `needle` を含む項目と、その親のフォルダだけを残した木を作る。
/// 戻り値は (絞った木, 一致した項目の道筋)。道筋は上から下・表示の順で、名前を 1 段ずつ並べた物（根は含まない）。
/// `content` は、本文が一致したファイルのパス（`Entry::path`）。名前が一致しなくても残す。
/// `needle` に `/` を含めるときは、根からの道筋全体（`data/foo/bar.json`）で探す。含めなければ、名前だけで探す。
/// 大文字を含まなければ、ASCII の大文字小文字を無視する（本文の検索と同じ）。
pub fn filter_tree(root: &Node, needle: &str, content: &HashSet<String>) -> (Node, Vec<Vec<String>>) {
    let needle = needle.trim_end_matches('/');
    let mut out = Node { name: "".into(), is_dir: true, size: root.size, packed: root.packed, children: Vec::new() };
    let mut hits: Vec<Vec<String>> = Vec::new();
    if needle.is_empty() {
        return (out, hits);
    }
    let fold = !needle.bytes().any(|b| b.is_ascii_uppercase());
    let key = if fold { needle.to_ascii_lowercase() } else { needle.to_string() };
    let by_path = key.contains('/');
    // 数百万項目を打鍵のたびに調べるので、項目ごとに文字列を作らない（道筋は `&str` の列で持ち、要る時だけつなぐ）
    fn contains(hay: &str, key: &str, fold: bool) -> bool {
        if !fold {
            return hay.contains(key);
        }
        let (h, k) = (hay.as_bytes(), key.as_bytes()); // key は小文字にしてある
        k.len() <= h.len() && h.windows(k.len()).any(|w| w.iter().zip(k).all(|(a, b)| a.to_ascii_lowercase() == *b))
    }
    fn walk<'a>(n: &'a Node, prefix: &mut Vec<&'a str>, key: &str, fold: bool, by_path: bool, content: &HashSet<String>, hits: &mut Vec<Vec<String>>) -> Option<Node> {
        prefix.push(&n.name);
        let by_name = if by_path { contains(&prefix.join("/"), key, fold) } else { contains(&n.name, key, fold) };
        let own = by_name || (!n.is_dir && !content.is_empty() && content.contains(&prefix.join("/"))); // 本文に一致したファイルも残す
        if own {
            hits.push(prefix.iter().map(|s| s.to_string()).collect());
        }
        let kids: Vec<Node> = n.children.iter().filter_map(|c| walk(c, prefix, key, fold, by_path, content, hits)).collect();
        prefix.pop();
        (own || !kids.is_empty()).then(|| Node { name: n.name.clone(), is_dir: n.is_dir, size: n.size, packed: n.packed, children: kids })
    }
    let mut prefix: Vec<&str> = Vec::new();
    out.children = root.children.iter().filter_map(|c| walk(c, &mut prefix, &key, fold, by_path, content, &mut hits)).collect();
    (out, hits)
}

pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < U.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", U[u])
}

fn esc(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// 一覧の見出しの 1 行（ファイル数・フォルダ数・合計の大きさ。`packed` なら圧縮後も）。`root` は `build_tree(entries)`。
#[cfg(test)]
pub fn summary_of<L: Listing + ?Sized>(root: &Node, entries: &L, packed: bool) -> String {
    summary_with(root, entries, packed.then_some("packed"))
}

/// `summary_of` の、2 つ目の大きさの見出しを選べる版（zip なら "packed"、フォルダ・ドライブなら "on disk"）。
pub fn summary_with<L: Listing + ?Sized>(root: &Node, entries: &L, second: Option<&str>) -> String {
    let files = entries.file_count();
    let mut s = format!("{files} files, {} folders, {}", count_dirs(root), human_size(root.size));
    if let Some(label) = second {
        s.push_str(&format!(" ({label} {})", human_size(root.packed)));
    }
    s
}

/// 一覧の 2 つ目の大きさの見出し。zip・tar・gz なら圧縮後（"packed"）、フォルダ・ドライブ・NTFS のイメージならディスク上（"on disk"）。
/// 2 つ目の大きさが無い一覧なら None。
pub fn second_size_label<L: Listing + ?Sized>(root_path: &Path, entries: &L) -> Option<&'static str> {
    let mut any = false;
    entries.visit(&mut |_, _, _, p| {
        any = p.is_some();
        !any
    });
    if !any && !is_zip_path(root_path) {
        return None;
    }
    Some(if root_path.is_dir() || image_kind(root_path) == Some(ImageKind::Ntfs) { "on disk" } else { "packed" })
}

/// 階層ツリー（フォルダが先・名前順・フォルダの大きさは中身の合計）を HelpView 向けの HTML にする。
/// `packed` が true なら圧縮後サイズの列も出す（zip）。色は `#rrggbb`。
pub fn to_html<L: Listing + ?Sized>(title: &str, entries: &L, second: Option<&str>, bg: &str, fg: &str, dim: &str) -> String {
    let packed = second.is_some();
    let root = build_tree(entries);
    let mut head = String::new();
    esc(title, &mut head);
    let mut sum = String::new();
    esc(&summary_with(&root, entries, second), &mut sum);
    let mut body = format!("<p><b>{head}</b><br><font color=\"{dim}\">{sum}</font></p>");
    if entries.count() == 0 {
        body.push_str(crate::lang::tr("<p>（空です）</p>", "<p>(Empty)</p>"));
    } else {
        body.push_str("<table border=\"0\" cellspacing=\"0\" cellpadding=\"1\">");
        // 深さ優先で、上から MAX_HTML_ROWS 行まで（再帰を使わない）
        let mut rows = 0usize;
        let mut stack: Vec<(&Node, usize)> = root.children.iter().rev().map(|c| (c, 0)).collect();
        while let Some((c, depth)) = stack.pop() {
            if rows >= MAX_HTML_ROWS {
                break;
            }
            rows += 1;
            let out = &mut body;
            out.push_str("<tr><td>");
            for _ in 0..depth {
                out.push_str("&nbsp;&nbsp;&nbsp;&nbsp;");
            }
            out.push_str(if c.is_dir { "[+] " } else { "&nbsp;&nbsp;&nbsp;" }); // ファイルも名前の位置をそろえる
            esc(&c.name, out);
            if c.is_dir {
                out.push('/');
            }
            out.push_str(&format!("&nbsp;&nbsp;</td><td align=\"right\"><font color=\"{dim}\">{}</font></td>", human_size(c.size)));
            if packed {
                out.push_str(&format!("<td align=\"right\"><font color=\"{dim}\">&nbsp;&nbsp;{}</font></td>", human_size(c.packed)));
            }
            out.push_str("</tr>");
            stack.extend(c.children.iter().rev().map(|k| (k, depth + 1)));
        }
        if rows >= MAX_HTML_ROWS && !stack.is_empty() {
            let note = if crate::lang::is_en() { format!("… (more than {MAX_HTML_ROWS} rows, the rest is omitted. Use the tree or the map)") } else { format!("…（{MAX_HTML_ROWS} 行を超えたため、残りは省略。木か面積図で見てください）") };
            body.push_str(&format!("<tr><td><font color=\"{dim}\">{note}</font></td></tr>"));
        }
        body.push_str("</table>");
    }
    format!("<html><body bgcolor=\"{bg}\" text=\"{fg}\">{body}</body></html>")
}

/// 名前の変更を一覧の形で見せるための、元 → 先の対応（変わった行だけ）。確認表示用。
pub fn changes<'a>(old: &'a [Entry], new: &'a [String]) -> Vec<(&'a str, &'a str)> {
    old.iter().zip(new).filter(|(o, n)| o.path != **n).map(|(o, n)| (o.path.as_str(), n.as_str())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_zip_with_offset_past_central_directory_is_an_error() {
        // 目録の位置（lh_off）が中央ディレクトリより後ろを指す zip は、名前の変更で落ちずにエラーになる
        let z = zip_with_offset_past_cd();
        assert!(rename_zip(&z, &["a".to_string(), "c".to_string()]).is_err());
    }

    fn zip_with_offset_past_cd() -> Vec<u8> {
        // 2 件の無圧縮 zip を作り、2 件目の目録の lh_off を大きくする
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in [(&b"a"[..], &b"x"[..]), (&b"b"[..], &b"y"[..])] {
            let off = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name);
            out.extend_from_slice(data);
            let off = if name == b"b" { 0x7FFF_0000 } else { off };
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0u8; 12]);
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name);
        }
        let start = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0, 2, 0, 2, 0]);
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn zip_with_another_extension_is_found_by_its_content() {
        let dir = std::env::temp_dir().join(format!("neonote_zipmagic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = |n: &str, b: &[u8]| {
            std::fs::write(dir.join(n), b).unwrap();
            dir.join(n)
        };
        assert!(is_zip_path(&w("a.jar", b"PKrest")));
        assert!(is_zip_path(&w("b.skill", b"PK")));
        assert!(!is_zip_path(&w("c.docx", b"PK"))); // 文書の Preview を使う
        assert!(!is_zip_path(&w("d.jar", b"not a zip")));
        assert!(!is_zip_path(&w("e.bin", b"PK")));
        assert!(is_zip_path(Path::new("missing.zip"))); // 拡張子が zip なら中身を見ない
        let _ = std::fs::remove_dir_all(&dir);
    }
    use std::fs;

    fn crc32(d: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in d {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
        !c
    }

    /// テスト用の zip（無圧縮）。(名前の生バイト, フラグ, 中身)
    fn make_zip(items: &[(&[u8], u16, &[u8])], comment: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, flags, data) in items {
            let off = out.len() as u32;
            let crc = crc32(data);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0]);
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name);
            out.extend_from_slice(data);
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&[20, 0, 20, 0]);
            cd.extend_from_slice(&flags.to_le_bytes());
            cd.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name);
        }
        let start = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        out.extend_from_slice(comment);
        out
    }

    #[test]
    fn zip_index_reads_like_read_entry() {
        let z = sample();
        let idx = ZipIndex::new(&z).unwrap();
        for name in ["docs/a.txt", "b.txt", "日本語/メモ.txt", "nope"] {
            assert_eq!(idx.read(name, 100).ok(), read_entry(&z, name, 100).ok(), "{name}");
        }
        assert!(idx.read("docs/a.txt", 1).is_err()); // 上限も同じ
    }

    #[test]
    fn read_entry_file_reads_one_entry_like_read_entry() {
        let mut z = sample();
        // deflate の項目も足す（目録の位置はずらさずに作り直す）
        let packed = crate::neo::deflate::deflate(b"packed text packed text");
        let mut zip2 = make_zip(&[(b"p.txt", 0, &packed)], b"");
        // method を 8 に、展開後の大きさを直す（局所の頭: 8、目録: 10・24）
        zip2[8] = 8;
        let cd = zip2.len() - 22 - 46 - 5;
        zip2[cd + 10] = 8;
        zip2[cd + 24..cd + 28].copy_from_slice(&23u32.to_le_bytes());
        let d = std::env::temp_dir().join(format!("neonote-zipfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("a.zip"), d.join("b.zip"));
        std::fs::write(&a, &z).unwrap();
        std::fs::write(&b, &zip2).unwrap();
        assert_eq!(read_entry_file(&a, "docs/a.txt", 100).unwrap(), b"hello");
        assert_eq!(read_entry_file(&a, "日本語/メモ.txt", 100).unwrap(), b"x");
        assert!(read_entry_file(&a, "nope", 100).is_err());
        assert_eq!(read_entry_file(&b, "p.txt", 100).unwrap(), b"packed text packed text");
        assert!(read_entry_file(&b, "p.txt", 5).is_err());
        // 項目の位置がファイルの外: panic せずエラー
        let eocd = z.len() - 22 - 3;
        let lh = u32::from_le_bytes(z[eocd + 16..eocd + 20].try_into().unwrap()) as usize + 42; // 目録の 1 件目（docs/）
        z[lh..lh + 4].copy_from_slice(&0x7FFF_0000u32.to_le_bytes());
        std::fs::write(&a, &z).unwrap();
        assert!(read_entry_file(&a, "docs/", 100).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn sample() -> Vec<u8> {
        make_zip(&[(b"docs/", 0, b""), (b"docs/a.txt", 0, b"hello"), (b"b.txt", 0, b"world!!"), ("日本語/メモ.txt".as_bytes(), 0x800, b"x")], b"cmt")
    }

    fn e(path: &str) -> Entry {
        Entry { path: path.into(), is_dir: path.ends_with('/'), size: 0, packed: None }
    }

    #[test]
    fn lists_a_zip() {
        let v = list_zip(&sample()).unwrap();
        let names: Vec<&str> = v.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(names, ["docs/", "docs/a.txt", "b.txt", "日本語/メモ.txt"]);
        assert!(v[0].is_dir && !v[1].is_dir);
        assert_eq!((v[1].size, v[1].packed), (5, Some(5)));
    }

    #[test]
    fn list_zip_file_reads_only_the_directory() {
        let d = std::env::temp_dir().join(format!("neonote_zipfile_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let big = vec![7u8; 300_000];
        let z = make_zip(&[(b"big.bin", 0, &big), (b"s/t.txt", 0, b"t")], &vec![b'c'; 1000]);
        let f = d.join("a.zip");
        std::fs::write(&f, &z).unwrap();
        assert_eq!(list_zip_file(&f).unwrap(), list_zip(&z).unwrap());
        std::fs::write(&f, b"not a zip at all").unwrap();
        assert!(list_zip_file(&f).is_err());
        std::fs::write(&f, b"").unwrap();
        assert!(list_zip_file(&f).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shift_jis_names_are_read() {
        let (sj, _, _) = encoding_rs::SHIFT_JIS.encode("資料/日本語.txt");
        let z = make_zip(&[(&sj, 0, b"1")], b"");
        assert_eq!(list_zip(&z).unwrap()[0].path, "資料/日本語.txt");
    }

    #[test]
    fn not_a_zip_and_zip64_are_errors() {
        assert!(list_zip(b"hello").is_err());
        assert!(list_zip(&[0u8; 100]).is_err());
        let mut z = sample();
        let n = z.len();
        z[n - 3 - 22 + 10..n - 3 - 22 + 12].copy_from_slice(&[0xFF, 0xFF]);
        assert!(list_zip(&z).unwrap_err().contains("ZIP64"));
    }

    #[test]
    fn rename_keeps_data_and_comment_and_reparses() {
        let z = sample();
        let old = list_zip(&z).unwrap();
        let mut new: Vec<String> = old.iter().map(|x| x.path.clone()).collect();
        new[0] = "文書/".into();
        new[1] = "文書/b.txt".into();
        new[2] = "top.txt".into();
        let out = rename_zip(&z, &new).unwrap();
        let v = list_zip(&out).unwrap();
        assert_eq!(v.iter().map(|x| x.path.clone()).collect::<Vec<_>>(), new);
        assert_eq!(v[1].size, 5);
        assert!(out.ends_with(b"cmt"));
        // 圧縮データ（ここでは中身そのもの）はそのまま残る
        assert!(out.windows(5).any(|w| w == b"hello") && out.windows(7).any(|w| w == b"world!!"));
        // 変えていない項目は、名前のバイトもそのまま
        assert!(out.windows("日本語/メモ.txt".len()).any(|w| w == "日本語/メモ.txt".as_bytes()));
        // 変えなければバイト列まで同じ
        let same: Vec<String> = old.iter().map(|x| x.path.clone()).collect();
        assert_eq!(rename_zip(&z, &same).unwrap(), z);
    }

    #[test]
    fn unicode_path_extra_is_dropped_only_for_renamed_names() {
        // 2 件の名前変更が通ることと、0x7075 だけが取り除かれること（data descriptor 付きの実物は別途 unzip -t と Python で確認済み）
        let mut z = make_zip(&[(b"a.txt", 0, b"AAAA"), (b"b.txt", 0, b"BBBB")], b"");
        let old = list_zip(&z).unwrap();
        assert_eq!(old.len(), 2);
        z = rename_zip(&z, &["x/a.txt".to_string(), "b.txt".to_string()]).unwrap();
        assert_eq!(list_zip(&z).unwrap()[0].path, "x/a.txt");
        assert_eq!(strip_unicode_path(&[0x75, 0x70, 2, 0, 9, 9, 1, 0, 1, 0, 7]), vec![1, 0, 1, 0, 7]);
    }

    #[test]
    fn bad_names_are_rejected() {
        let old = vec![e("d/"), e("d/a.txt"), e("b.txt")];
        let ok = |n: &[&str]| check_new_paths(&old, &n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(ok(&["d/", "d/a.txt", "b.txt"]).is_ok());
        assert!(ok(&["d/", "d/a.txt", "d/a.txt"]).unwrap_err().contains("同じ名前"));
        assert!(ok(&["d/", "d/a.txt", "../b.txt"]).is_err());
        assert!(ok(&["d/", "d/a.txt", "/abs.txt"]).is_err());
        assert!(ok(&["d/", "d/a.txt", "x//y.txt"]).is_err());
        assert!(ok(&["d/", "d/a.txt", "C:/y.txt"]).is_err());
        assert!(ok(&["d/", "d/a.txt", ""]).is_err());
        assert!(ok(&["d/", "d/a.txt", "dir/"]).is_err()); // ファイルをフォルダにはできない
        assert!(ok(&["d", "d/a.txt", "b.txt"]).is_err()); // フォルダの `/` 抜け（parse では補う）
        assert!(ok(&["d/", "d/a.txt", "d/a.txt/x"]).is_err());
        assert!(ok(&["d/", "b.txt/c", "b.txt"]).is_err()); // ファイル名が親フォルダ名と衝突
    }

    #[test]
    fn renaming_a_folder_line_carries_its_unedited_children() {
        let old = vec![e("a/"), e("a/b/"), e("a/b/f.txt"), e("a/g.txt"), e("z.txt")];
        // a/ → x/ だけ直した: 子はすべてついていく
        assert_eq!(parse_edit_text("x/\na/b/\na/b/f.txt\na/g.txt\nz.txt", &old).unwrap(), ["x/", "x/b/", "x/b/f.txt", "x/g.txt", "z.txt"]);
        // 子も自分で直した行は、その通りにする
        assert_eq!(parse_edit_text("x/\na/b/\na/b/F.txt\na/g.txt\nz.txt", &old).unwrap(), ["x/", "x/b/", "a/b/F.txt", "x/g.txt", "z.txt"]);
        // 内側のフォルダも直したら、近い方を使う
        assert_eq!(parse_edit_text("x/\nx/c/\na/b/f.txt\na/g.txt\nz.txt", &old).unwrap(), ["x/", "x/c/", "x/c/f.txt", "x/g.txt", "z.txt"]);
        // 前方一致だけの別名（ab/）には及ばない
        let old2 = vec![e("a/"), e("ab/"), e("ab/f.txt")];
        assert_eq!(parse_edit_text("x/\nab/\nab/f.txt", &old2).unwrap(), ["x/", "ab/", "ab/f.txt"]);
    }

    #[test]
    fn renaming_a_folder_moves_its_files_on_disk_and_in_zip() {
        let r = tmpdir("follow");
        fs::create_dir_all(r.join("d/in")).unwrap();
        fs::write(r.join("d/in/f.txt"), "F").unwrap();
        fs::write(r.join("d/g.txt"), "G").unwrap();
        let old = list_dir(&r).unwrap();
        let text = to_edit_text(&old).replacen("d/\n", "e/\n", 1);
        let new = parse_edit_text(&text, &old).unwrap();
        rename_dir(&r, &old, &new).unwrap();
        assert!(!r.join("d").exists());
        assert_eq!(fs::read_to_string(r.join("e/in/f.txt")).unwrap(), "F");
        assert_eq!(fs::read_to_string(r.join("e/g.txt")).unwrap(), "G");
        let _ = fs::remove_dir_all(&r);
        let z = make_zip(&[(b"d/", 0, b""), (b"d/f.txt", 0, b"F")], b"");
        let zold = list_zip(&z).unwrap();
        let znew = parse_edit_text("e/\nd/f.txt\n", &zold).unwrap();
        let out = rename_zip(&z, &znew).unwrap();
        assert_eq!(list_zip(&out).unwrap().iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), ["e/", "e/f.txt"]);
    }

    #[test]
    fn renaming_a_folder_takes_files_missing_from_the_list_too() {
        let r = tmpdir("whole");
        fs::create_dir_all(r.join("d/in")).unwrap();
        fs::write(r.join("d/in/f.txt"), "F").unwrap();
        let old = list_dir(&r).unwrap();
        // 一覧を取った後にできたファイル（一覧には無い）
        fs::write(r.join("d/late.txt"), "L").unwrap();
        let text = to_edit_text(&old).replacen("d/\n", "e/\n", 1);
        let new = parse_edit_text(&text, &old).unwrap();
        assert_eq!(rename_dir(&r, &old, &new).unwrap(), 1);
        assert!(!r.join("d").exists());
        assert_eq!(fs::read_to_string(r.join("e/late.txt")).unwrap(), "L");
        assert_eq!(fs::read_to_string(r.join("e/in/f.txt")).unwrap(), "F");
        let _ = fs::remove_dir_all(&r);
    }

    #[test]
    fn edit_text_roundtrip_and_errors() {
        let old = vec![e("d/"), e("d/a.txt")];
        assert_eq!(to_edit_text(&old), "d/\nd/a.txt\n");
        assert_eq!(parse_edit_text("d/\r\nd/a.txt\r\n", &old).unwrap(), ["d/", "d/a.txt"]);
        assert_eq!(parse_edit_text("e\nd/a.txt", &old).unwrap(), ["e/", "e/a.txt"]); // `/` を補い、中身もついていく
        assert!(parse_edit_text("d/\n", &old).unwrap_err().contains("行数"));
        assert!(parse_edit_text("d/\nd/a.txt\nextra\n", &old).is_err());
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("neonote_archive_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn lists_and_renames_a_folder_including_swap() {
        let r = tmpdir("dir");
        fs::create_dir_all(r.join("a/sub")).unwrap();
        fs::create_dir_all(r.join("empty")).unwrap();
        fs::write(r.join("a/x.txt"), "X").unwrap();
        fs::write(r.join("a/sub/y.txt"), "YY").unwrap();
        fs::write(r.join("top.txt"), "T").unwrap();
        let old = list_dir(&r).unwrap();
        assert_eq!(old.iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), ["a/", "a/sub/", "a/sub/y.txt", "a/x.txt", "empty/", "top.txt"]);
        assert_eq!(old[2].size, 2);
        let new: Vec<String> = ["b/", "b/sub/", "b/sub/y.txt", "b/x.txt", "vacant/", "top.txt"].iter().map(|s| s.to_string()).collect();
        assert_eq!(rename_dir(&r, &old, &new).unwrap(), 2);
        assert_eq!(fs::read_to_string(r.join("b/sub/y.txt")).unwrap(), "YY");
        assert!(!r.join("a").exists() && !r.join("empty").exists() && r.join("vacant").is_dir());
        assert_eq!(fs::read_to_string(r.join("top.txt")).unwrap(), "T");
        // 入れ替え（x ↔ top）
        let old = list_dir(&r).unwrap();
        let new: Vec<String> = old.iter().map(|o| match o.path.as_str() { "b/x.txt" => "top.txt".into(), "top.txt" => "b/x.txt".into(), p => p.to_string() }).collect();
        // 並びの対応は元の一覧の順なので、同じ集合になる入れ替えは重複にならない
        assert_eq!(rename_dir(&r, &old, &new).unwrap(), 2);
        assert_eq!(fs::read_to_string(r.join("top.txt")).unwrap(), "X");
        assert_eq!(fs::read_to_string(r.join("b/x.txt")).unwrap(), "T");
        assert!(!r.join(format!(".neonote_rename_{}", std::process::id())).exists());
        let _ = fs::remove_dir_all(&r);
    }

    #[test]
    fn folder_rename_refuses_to_overwrite() {
        let r = tmpdir("clobber");
        fs::write(r.join("a.txt"), "A").unwrap();
        fs::write(r.join("b.txt"), "B").unwrap();
        let old = vec![e("a.txt")]; // b.txt は一覧に無い（あとから増えた）想定
        let err = rename_dir(&r, &old, &["b.txt".to_string()]).unwrap_err();
        assert!(err.contains("すでに存在"));
        assert_eq!(fs::read_to_string(r.join("a.txt")).unwrap(), "A");
        assert_eq!(fs::read_to_string(r.join("b.txt")).unwrap(), "B");
        let _ = fs::remove_dir_all(&r);
    }

    #[cfg(unix)]
    #[test]
    fn case_only_rename_goes_through_when_both_names_are_the_same_file() {
        // 大文字小文字を区別しないファイルシステムの代わりに、ハードリンクで「2 つの名前が同じ物」を作る
        let r = tmpdir("caseonly");
        fs::write(r.join("a.txt"), "A").unwrap();
        // macOS の既定のように大文字小文字を区別しない所では、A.txt はもう a.txt と同じ物なのでリンクは要らない
        let case_insensitive = r.join("A.txt").exists();
        if !case_insensitive {
            fs::hard_link(r.join("a.txt"), r.join("A.txt")).unwrap();
        }
        assert_eq!(rename_dir(&r, &[e("a.txt")], &["A.txt".to_string()]).unwrap(), 1);
        assert!(fs::read_dir(&r).unwrap().flatten().all(|e| e.file_name() != "a.txt"));
        assert_eq!(fs::read_to_string(r.join("A.txt")).unwrap(), "A");
        if case_insensitive {
            let _ = fs::remove_dir_all(&r);
            return;
        }
        // 区別するファイルシステムで別のファイルなら、上書きしない
        fs::write(r.join("b.txt"), "b").unwrap();
        fs::write(r.join("B.txt"), "B").unwrap();
        assert!(rename_dir(&r, &[e("b.txt")], &["B.txt".to_string()]).unwrap_err().contains("すでに存在"));
        assert_eq!(fs::read_to_string(r.join("B.txt")).unwrap(), "B");
        let _ = fs::remove_dir_all(&r);
    }

    #[cfg(unix)]
    #[test]
    fn each_scan_counts_on_its_own_and_can_be_cancelled() {
        let dir = std::env::temp_dir().join(format!("neonote_scanctl_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
        let (one, two) = (ScanCtl::default(), ScanCtl::default());
        assert_eq!(scan_dir_with(&dir, false, &one).unwrap().entries.len(), 3);
        assert_eq!(scan_dir_with(&dir, false, &two).unwrap().entries.len(), 3);
        assert_eq!(one.count.load(std::sync::atomic::Ordering::Relaxed), 3); // 別の走査の数が混ざらない
        let stop = ScanCtl::default();
        stop.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(scan_dir_with(&dir, false, &stop).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)] // Windows ではシンボリックリンクの作成に管理者権限が要るので Unix だけで確かめる
    #[test]
    fn symlinks_are_skipped_and_not_entered() {
        let r = tmpdir("link");
        let outside = tmpdir("outside");
        fs::write(r.join("f.txt"), "F").unwrap();
        std::os::unix::fs::symlink(&outside, r.join("lnk")).unwrap();
        let old = list_dir(&r).unwrap();
        assert_eq!(old.len(), 1);
        let err = rename_dir(&r, &old, &["lnk/f.txt".to_string()]).unwrap_err();
        assert!(err.contains("使えない"));
        assert!(r.join("f.txt").exists() && !outside.join("f.txt").exists());
        let _ = fs::remove_dir_all(&r);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn build_tree_is_fast_for_a_huge_flat_folder_and_counts_dirs() {
        // 1 つのフォルダに 20 万ファイル（以前は兄弟を順に探して 2 乗の時間がかかった）
        let mut ents: Vec<Entry> = (0..200_000).map(|i| Entry { path: format!("big/f{i:06}.bin"), is_dir: false, size: 1, packed: None }).collect();
        ents.push(Entry { path: "a/b/c/".into(), is_dir: true, size: 0, packed: None });
        let t = std::time::Instant::now();
        let root = build_tree(&ents);
        assert!(t.elapsed().as_secs() < 10);
        assert_eq!(root.size, 200_000);
        assert_eq!(count_dirs(&root), 4); // big, a, a/b, a/b/c
        assert!(summary_of(&root, &ents, false).starts_with("200000 files, 4 folders"));
        // フォルダが先・名前順
        assert_eq!(&*root.children[0].name, "a");
        assert_eq!(&*root.children[1].children[0].name, "f000000.bin");
    }

    #[test]
    fn html_is_cut_after_max_rows() {
        let ents: Vec<Entry> = (0..MAX_HTML_ROWS + 50).map(|i| Entry { path: format!("f{i:06}"), is_dir: false, size: 1, packed: None }).collect();
        let html = to_html("t", &ents, None, "#000000", "#ffffff", "#888888");
        assert_eq!(html.matches("<tr>").count(), MAX_HTML_ROWS + 1);
    }

    #[test]
    fn list_dir_accepts_more_than_fifty_thousand_entries() {
        let dir = std::env::temp_dir().join(format!("neonote_many_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in 0..60 {
            let sub = dir.join(format!("d{d:02}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..1000 {
                std::fs::write(sub.join(format!("{f}")), b"").unwrap();
            }
        }
        let v = list_dir(&dir).unwrap();
        assert_eq!(v.len(), 60 + 60_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_list_round_trips_and_reads_any_row() {
        let mut v: Vec<Entry> = Vec::new();
        v.push(Entry { path: "a/".into(), is_dir: true, size: 0, packed: None });
        for i in 0..100 {
            v.push(Entry { path: format!("a/日本語フォルダ/ファイル{i:03}.txt"), is_dir: false, size: i, packed: if i % 3 == 0 { Some(i / 2) } else { None } });
        }
        // 共通の先頭が多バイト文字の途中で切れる組（"あ" と "い" は先頭 2 バイトが同じ）
        v.push(Entry { path: "b/あ".into(), is_dir: false, size: 7, packed: None });
        v.push(Entry { path: "b/い".into(), is_dir: false, size: 8, packed: None });
        let l = List::from_vec(v.clone());
        assert_eq!(l.len(), v.len());
        assert!(!l.is_empty() && l.has_packed() && l.sorted_unique());
        assert_eq!(l.file_count(), v.len() - 1);
        assert_eq!(l.to_vec(), v);
        for i in [0, 1, 15, 16, 17, 63, 64, 99, 100, 101, 102] {
            assert_eq!(l.get(i).as_ref(), v.get(i), "row {i}");
        }
        assert!(l.get(v.len()).is_none());
        // 詰めた方が小さい
        let plain: usize = v.iter().map(|e| e.path.len() + std::mem::size_of::<Entry>()).sum();
        assert!(l.heap_bytes() < plain / 2, "{} vs {plain}", l.heap_bytes());
        // 木・集計が Vec と同じ
        let (a, b) = (build_tree(&v), build_tree(&l));
        assert_eq!(summary_of(&a, &v, true), summary_of(&b, &l, true));
        assert_eq!(to_html("t", &v, Some("packed"), "#000000", "#ffffff", "#888888"), to_html("t", &l, Some("packed"), "#000000", "#ffffff", "#888888"));
        assert_eq!(crate::ui::treemap::build(&v).size, crate::ui::treemap::build(&l).size);
        assert!(!List::from_vec(vec![Entry { path: "b".into(), is_dir: false, size: 0, packed: None }, Entry { path: "a".into(), is_dir: false, size: 0, packed: None }]).sorted_unique());
        assert!(List::from_vec(Vec::new()).is_empty());
    }

    #[test]
    fn tree_html_shows_hierarchy_sizes_and_escapes() {
        let mut v = vec![e("z.txt"), e("<d>/"), e("<d>/a&b.txt"), e("deep/x/y.txt")];
        v[0].size = 2048;
        v[2].size = 10;
        v[3].size = 5;
        let h = to_html("t<>", &v, None, "#000000", "#ffffff", "#888888");
        assert!(h.contains("t&lt;&gt;") && h.contains("&lt;d&gt;/") && h.contains("a&amp;b.txt"));
        assert!(h.contains("3 files, 3 folders, 2.0 KB") || h.contains("3 files, 3 folders, 2.0 KB"), "{h}");
        // フォルダが先、深さの分だけ字下げ、フォルダの大きさは中身の合計
        assert!(h.find("deep/").unwrap() < h.find("z.txt").unwrap());
        assert!(h.contains("&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;y.txt"));
        assert!(!h.contains("packed"));
        assert!(to_html("z", &[], Some("packed"), "#0", "#f", "#8").contains("空です"));
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
    }

    #[test]
    fn missing_parent_dirs_are_synthesized_in_the_tree() {
        let z = make_zip(&[(b"only/deep/file.txt", 0, b"abc")], b"");
        let v = list_zip(&z).unwrap();
        let h = to_html("z", &v, Some("packed"), "#0", "#f", "#8");
        assert!(h.contains("only/") && h.contains("deep/") && h.contains("1 files, 2 folders") && h.contains("packed 3 B"));
    }

    #[test]
    fn filter_tree_keeps_matches_and_their_parents() {
        let z = make_zip(&[(b"data/a/Foo.json", 0, b"1"), (b"data/b/bar.txt", 0, b"22"), (b"readme.md", 0, b"3")], b"");
        let root = build_tree(&list_zip(&z).unwrap());
        // 小文字だけなら大文字小文字を無視する。名前だけで探す
        let (t, hits) = filter_tree(&root, "foo", &HashSet::new());
        assert_eq!(hits, vec![vec!["data".to_string(), "a".to_string(), "Foo.json".to_string()]]);
        assert_eq!(t.children.len(), 1);
        assert_eq!(&*t.children[0].name, "data");
        assert_eq!(t.children[0].children.len(), 1); // b は残らない
        // 大文字を含めると区別する
        assert!(filter_tree(&root, "FOO", &HashSet::new()).1.is_empty());
        // フォルダ名に一致したら、そのフォルダも一致に数える（表示順は親が先）
        let (_, hits) = filter_tree(&root, "a", &HashSet::new());
        assert_eq!(hits[0], vec!["data".to_string()]);
        // `/` を含めると道筋全体で探す
        let (_, hits) = filter_tree(&root, "data/b/", &HashSet::new());
        assert_eq!(hits, vec![vec!["data".to_string(), "b".to_string()], vec!["data".to_string(), "b".to_string(), "bar.txt".to_string()]]);
        assert!(filter_tree(&root, "", &HashSet::new()).1.is_empty());
        assert!(filter_tree(&root, "zzz", &HashSet::new()).0.children.is_empty());
    }

    #[test]
    fn filter_tree_keeps_files_matched_by_content() {
        let z = make_zip(&[(b"data/a/x.txt", 0, b"1"), (b"data/b/y.txt", 0, b"2"), (b"top.txt", 0, b"3")], b"");
        let root = build_tree(&list_zip(&z).unwrap());
        let content: HashSet<String> = ["data/b/y.txt".to_string()].into_iter().collect();
        let (t, hits) = filter_tree(&root, "needle-not-in-names", &content);
        assert_eq!(hits, vec![vec!["data".to_string(), "b".to_string(), "y.txt".to_string()]]);
        assert_eq!(t.children.len(), 1);
        assert_eq!(t.children[0].children.len(), 1);
    }

    #[test]
    fn content_search_reads_zip_and_folder_text_only() {
        let z = make_zip(
            &[(b"a/one.txt", 0, b"Hello World"), (b"a/two.bin", 0, b"Hello\0World"), (b"three.txt", 0, "こんにちは".as_bytes())],
            b"",
        );
        let dir = std::env::temp_dir().join(format!("neonote_cs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/f.txt"), "alpha BETA").unwrap();
        std::fs::write(dir.join("g.dat"), b"beta\0").unwrap();
        let ents = list_dir(&dir).unwrap();
        let never = || false;
        // 小文字だけなら大文字小文字を無視する。バイナリ（NUL を含む）は飛ばす
        assert_eq!(search_contents(&dir, &ents, "beta", &never), vec!["sub/f.txt".to_string()]);
        assert!(search_contents(&dir, &ents, "Beta", &never).is_empty());
        let zp = dir.join("t.zip");
        std::fs::write(&zp, &z).unwrap();
        let zents = list_path(&zp).unwrap();
        let mut got = search_contents(&zp, &zents, "hello", &never);
        got.sort();
        assert_eq!(got, vec!["a/one.txt".to_string()]);
        assert_eq!(search_contents(&zp, &zents, "こんにちは", &never), vec!["three.txt".to_string()]);
        // 打ち切り
        assert!(search_contents(&dir, &ents, "beta", &|| true).is_empty());
        // 一致した行
        let (lines, cut) = search_lines(&dir, &ents, "beta", &never);
        assert_eq!(lines.iter().map(|h| (h.path.as_str(), h.line, h.col)).collect::<Vec<_>>(), [("sub/f.txt", 1, 7)]);
        assert!(!cut);
        assert_eq!(search_lines(&zp, &zents, "world", &never).0[0].path, "a/one.txt");
        // zip の中のファイルを取り出す
        let out = zip_extract(&zp, "a/one.txt").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"Hello World");
        assert!(std::fs::metadata(&out).unwrap().permissions().readonly());
        assert!(zip_extract(&zp, "nope.txt").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_search_keeps_the_list_order_and_stops_at_the_limit() {
        let dir = tmpdir("order");
        for i in 0..300 {
            std::fs::write(dir.join(format!("f{i:03}.txt")), "hit\n".repeat(20)).unwrap();
        }
        let ents = list_dir(&dir).unwrap();
        let got = search_contents(&dir, &ents, "hit", &|| false);
        assert_eq!(got.len(), 300);
        assert!(got.windows(2).all(|w| w[0] < w[1]));
        let (lines, cut) = search_lines(&dir, &ents, "hit", &|| false);
        assert!(cut);
        assert_eq!(lines.len(), super::super::linehits::MAX_HITS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_dir_parallel_walk_is_sorted_and_stops_on_error() {
        let r = std::env::temp_dir().join(format!("neonote_ld_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        for d in 0..30 {
            std::fs::create_dir_all(r.join(format!("d{d}/sub"))).unwrap();
            for f in 0..5 {
                std::fs::write(r.join(format!("d{d}/sub/f{f}")), b"xy").unwrap();
            }
        }
        let v = list_dir(&r).unwrap();
        assert_eq!(v.len(), 30 * 2 + 30 * 5);
        assert!(v.windows(2).all(|w| w[0].path < w[1].path));
        assert!(list_dir(&r.join("nope")).is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn search_contents_reads_inside_ext_images() {
        let dir = std::env::temp_dir().join(format!("neonote_ext_search_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/d")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "needle in a haystack").unwrap();
        std::fs::write(dir.join("src/d/b.txt"), "nothing").unwrap();
        std::fs::write(dir.join("src/d/c.bin"), [0u8, 1, 2, 3]).unwrap();
        let img = dir.join("t.img");
        let ok = std::process::Command::new("mke2fs").args(["-q", "-F", "-t", "ext4", "-d"]).arg(dir.join("src")).arg(&img).arg("8M").output().map(|o| o.status.success()).unwrap_or(false);
        if ok {
            let ents = list_path(&img).unwrap();
            assert_eq!(search_contents(&img, &ents, "needle", &|| false), vec!["a.txt".to_string()]);
            assert!(search_contents(&img, &ents, "needle", &|| true).is_empty(), "打ち切りの合図で止まる");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
