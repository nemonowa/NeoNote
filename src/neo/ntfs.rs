// NTFS の MFT（マスター ファイル テーブル）を直接読んで、ボリューム全体の一覧を作る（WizTree・Everything と同じやり方）。
// フォルダを 1 つずつ開いて読む（`archive::list_dir`）代わりに、MFT を先頭から順に大きな塊で読むので、
// 何百万項目のドライブでも、走査がディスクの順次読み出しの速さで終わる。GUI なし・依存の追加なし。
//
// 読み方:
//   1. ブートセクタから、クラスタの大きさと MFT の位置・レコードの大きさを得る。
//   2. MFT の 0 番（$MFT 自身）の $DATA から、MFT がディスクのどこにあるか（データラン）を得る。
//      MFT が細切れで $ATTRIBUTE_LIST を持つときは、続きのレコードからもデータランを集める。
//   3. MFT を順に読み、使用中のレコードごとに「親・名前・フォルダか・大きさ」を取る（拡張レコードの属性は元のレコードへ足す）。
//   4. 親をたどってパスを組み立て、`archive::Entry`（`list_dir` と同じ形・同じ順）にする。
// 出さないもの（`list_dir` と合わせる）: NTFS のメタファイル（$MFT・$Extend など、番号 24 未満。根の 5 番は除く）、
// シンボリックリンク・ジャンクション（その中も）、DOS の短い名前、名前付きストリーム（ADS）。
// ハードリンクは、`list_dir` と同じく名前ごとに 1 項目（同じ大きさを、それぞれの場所に数える）。
// 大きさは `metadata().len()` と同じ「実際の大きさ」（割り当てた大きさではない）。
//
// Windows では、ドライブ（`C:\`）を開いたときだけ `\\.\C:` を開いて読む（管理者の権限が要る）。
// 読めなければ（権限が無い・NTFS でない・壊れている）呼び出し側がふつうの走査に戻る。
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]
use crate::neo::archive::{Entry, MAX_ENTRIES};
use std::io::{Read, Seek, SeekFrom};

const ROOT: u64 = 5;
/// 番号がこれより小さいレコードは NTFS の予約（メタファイル）。根（5）以外は一覧に出さない。
const FIRST_USER: u64 = 24;
const ATTR_LIST: u32 = 0x20;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_REPARSE: u32 = 0xC0;
const ATTR_END: u32 = 0xFFFF_FFFF;
const TAG_SYMLINK: u32 = 0xA000_000C;
const TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// 一度に読む MFT の大きさ（大きいほど順次読み出しに近づく）。
const CHUNK: u64 = 4 << 20;

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64le(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn bad<T>(ja: &'static str, en: &'static str) -> Result<T, String> {
    Err(crate::lang::tr(ja, en).to_string())
}

/// 読み出しの位置と長さを `align` の倍数にそろえて読む（Windows のボリュームは、セクタの倍数でしか読めない）。
fn read_at<R: Read + Seek>(r: &mut R, off: u64, buf: &mut [u8], align: u64) -> Result<(), String> {
    let start = off / align * align;
    let end = (off + buf.len() as u64).div_ceil(align) * align;
    if start == off && end == off + buf.len() as u64 {
        r.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        return r.read_exact(buf).map_err(|e| e.to_string());
    }
    let mut tmp = vec![0u8; (end - start) as usize];
    r.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    r.read_exact(&mut tmp).map_err(|e| e.to_string())?;
    let skip = (off - start) as usize;
    buf.copy_from_slice(&tmp[skip..skip + buf.len()]);
    Ok(())
}

/// ブートセクタから読んだ、ボリュームの形。
#[derive(Debug, Clone, Copy)]
struct Geometry {
    sector: u64,
    cluster: u64,
    mft_lcn: u64,
    record: usize,
}

fn geometry(boot: &[u8]) -> Result<Geometry, String> {
    if boot.len() < 512 || &boot[3..11] != b"NTFS    " {
        return bad("NTFS ではありません", "Not an NTFS volume");
    }
    let sector = u16le(boot, 11) as u64;
    let spc = boot[13];
    // 64 KiB を超えるクラスタは、2 の負の冪で書かれる（0xF4 → 2^12 セクタ）
    let spc = if spc > 0x80 { 1u64 << (256 - spc as u32) } else { spc as u64 };
    let cluster = sector * spc;
    let mft_lcn = u64le(boot, 48);
    let cpr = boot[64] as i8;
    let record = if cpr < 0 { 1usize << (-cpr as u32) } else { cpr as usize * cluster as usize };
    if !(256..=65536).contains(&sector) || !sector.is_power_of_two() || cluster == 0 || !(256..=65536).contains(&record) || !record.is_power_of_two() {
        return bad("NTFS のブートセクタが壊れています", "Broken NTFS boot sector");
    }
    Ok(Geometry { sector, cluster, mft_lcn, record })
}

/// レコードの「更新の列」（各 512 バイトの末尾 2 バイト）を元に戻す。壊れていれば false。
fn fixup(rec: &mut [u8]) -> bool {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return false;
    }
    let off = u16le(rec, 4) as usize;
    let n = u16le(rec, 6) as usize;
    if n == 0 || off + n * 2 > rec.len() || (n - 1) * 512 > rec.len() {
        return false;
    }
    let usn = [rec[off], rec[off + 1]];
    for i in 1..n {
        let end = i * 512;
        if rec[end - 2..end] != usn {
            return false; // 書きかけ（使用中のボリュームで、読んだ瞬間に書き換わった）
        }
        rec[end - 2] = rec[off + i * 2];
        rec[end - 1] = rec[off + i * 2 + 1];
    }
    true
}

/// データラン（非常駐の属性の、クラスタの並び）を (LCN, クラスタ数) の列にする。穴（スパース）は LCN が None。
fn runs(b: &[u8]) -> Vec<(Option<u64>, u64)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut lcn: i64 = 0;
    while i < b.len() && b[i] != 0 {
        let h = b[i];
        let (ln, on) = ((h & 0x0F) as usize, (h >> 4) as usize);
        i += 1;
        if ln == 0 || ln > 8 || on > 8 || i + ln + on > b.len() {
            break;
        }
        let mut len: u64 = 0;
        for k in 0..ln {
            len |= (b[i + k] as u64) << (8 * k);
        }
        i += ln;
        if on == 0 {
            out.push((None, len));
            continue;
        }
        let mut d: i64 = 0;
        for k in 0..on {
            d |= (b[i + k] as i64) << (8 * k);
        }
        if b[i + on - 1] & 0x80 != 0 && on < 8 {
            d -= 1i64 << (8 * on); // 符号つき（前のランからの差）
        }
        i += on;
        lcn += d;
        if lcn < 0 {
            break;
        }
        out.push((Some(lcn as u64), len));
    }
    out
}

/// レコードの属性を順に `f(種類, 属性のバイト列)` へ渡す。
fn attrs(rec: &[u8], mut f: impl FnMut(u32, &[u8])) {
    let used = (u32le(rec, 0x18) as usize).min(rec.len());
    let mut p = u16le(rec, 0x14) as usize;
    while p + 16 <= used {
        let ty = u32le(rec, p);
        if ty == ATTR_END {
            break;
        }
        let len = u32le(rec, p + 4) as usize;
        if len < 16 || p + len > used {
            break;
        }
        f(ty, &rec[p..p + len]);
        p += len;
    }
}

/// 常駐の属性の値。
fn resident(a: &[u8]) -> Option<&[u8]> {
    if a.len() < 0x18 || a[8] != 0 {
        return None;
    }
    let (len, off) = (u32le(a, 0x10) as usize, u16le(a, 0x14) as usize);
    a.get(off..off.checked_add(len)?)
}

/// 非常駐の属性の (始まりの VCN, 実際の大きさ, データラン)。
fn nonresident(a: &[u8]) -> Option<(u64, u64, Vec<(Option<u64>, u64)>)> {
    if a.len() < 0x40 || a[8] == 0 {
        return None;
    }
    let off = u16le(a, 0x20) as usize;
    Some((u64le(a, 0x10), u64le(a, 0x30), runs(a.get(off..)?)))
}

/// 1 つのファイル・フォルダ（MFT のレコード 1 つ。拡張レコードの分も合わせた物）。
#[derive(Clone, Default)]
struct Rec {
    used: bool,
    dir: bool,
    /// シンボリックリンク・ジャンクション（一覧に出さず、中もたどらない）。
    link: bool,
    /// (親, 名前)。ハードリンクならいくつか。DOS の短い名前（8.3）は、長い名前が無いときだけ（`dos`）。
    names: Vec<(u64, String)>,
    dos: Option<(u64, String)>,
    size: u64,
    /// ディスク上の大きさ（割り当てたクラスタの合計。MFT の中に収まる小さなファイルは 0）。
    alloc: u64,
}

/// レコード `no`（拡張レコードなら元のレコードへ）の属性を `recs` へ足す。
/// `recs` は読んだ所まで伸ばす（`count` まで）。MFT の大きさは書かれた値なので、先に全部を確保しない
/// （壊れたイメージで、数百 MB を確保してから読み損なわないように）。
fn absorb(recs: &mut Vec<Rec>, count: usize, no: u64, rec: &[u8]) {
    let flags = u16le(rec, 0x16);
    if flags & 1 == 0 {
        return; // 使われていない
    }
    let base = u64le(rec, 0x20) & 0xFFFF_FFFF_FFFF;
    let owner = if base != 0 { base } else { no };
    if owner as usize >= count {
        return;
    }
    if recs.len() <= owner as usize {
        recs.resize(owner as usize + 1, Rec::default());
    }
    let Some(r) = recs.get_mut(owner as usize) else { return };
    if base == 0 {
        r.used = true;
        r.dir = flags & 2 != 0;
    }
    attrs(rec, |ty, a| {
        let name_len = a[9];
        match ty {
            ATTR_REPARSE => {
                if let Some(v) = resident(a) {
                    if v.len() >= 4 && matches!(u32le(v, 0), TAG_SYMLINK | TAG_MOUNT_POINT) {
                        r.link = true;
                    }
                }
            }
            ATTR_FILE_NAME => {
                let Some(v) = resident(a) else { return };
                if v.len() < 0x42 {
                    return;
                }
                let n = v[0x40] as usize;
                let ns = v[0x41];
                if 0x42 + n * 2 > v.len() {
                    return;
                }
                let u: Vec<u16> = (0..n).map(|k| u16le(v, 0x42 + k * 2)).collect();
                let entry = (u64le(v, 0) & 0xFFFF_FFFF_FFFF, String::from_utf16_lossy(&u));
                if ns == 2 {
                    r.dos.get_or_insert(entry); // 長い名前と対になる短い名前
                } else if !r.names.contains(&entry) {
                    r.names.push(entry);
                }
            }
            ATTR_DATA if name_len == 0 => {
                // 名前の無いストリーム（本体）だけ。非常駐で細切れなら、VCN 0 の物に大きさが書いてある
                if let Some(v) = resident(a) {
                    r.size = v.len() as u64;
                    r.alloc = 0;
                } else if let Some((vcn, size, _)) = nonresident(a) {
                    if vcn == 0 {
                        r.size = size;
                        // 圧縮・スパースなら「実際に使っているクラスタ」（0x40）、そうでなければ割り当てた大きさ（0x28）
                        let flags = u16le(a, 0x0C);
                        r.alloc = if flags & (FLAG_COMPRESSED | FLAG_SPARSE) != 0 && a.len() >= 0x48 { u64le(a, 0x40) } else { u64le(a, 0x28) };
                    }
                }
            }
            _ => {}
        }
    });
}

/// 開いた NTFS のボリューム（MFT の場所を覚えておき、一覧にも中身の読み出しにも使う）。
pub struct Volume<R> {
    r: R,
    base: u64,
    g: Geometry,
    /// MFT のデータラン（始まりの VCN ごと）。
    mft_runs: Vec<(u64, Vec<(Option<u64>, u64)>)>,
    /// MFT のレコードの数。
    count: usize,
}

/// 属性の見出しの印（圧縮・暗号化は、中身を読めない）。
const FLAG_COMPRESSED: u16 = 0x0001;
const FLAG_ENCRYPTED: u16 = 0x4000;
const FLAG_SPARSE: u16 = 0x8000;

impl<R: Read + Seek> Volume<R> {
    /// `base` バイト目から始まる NTFS を開く（ブートセクタと MFT の 0 番を読む）。
    pub fn open(mut r: R, base: u64) -> Result<Self, String> {
        let mut boot = vec![0u8; 512];
        read_at(&mut r, base, &mut boot, 512)?;
        let g = geometry(&boot)?;
        let align = g.sector;
        let mft_off = base + g.mft_lcn * g.cluster;
        // 0 番（$MFT）を読み、MFT のデータランを得る
        let mut rec0 = vec![0u8; g.record];
        read_at(&mut r, mft_off, &mut rec0, align)?;
        if !fixup(&mut rec0) {
            return bad("MFT が壊れています", "Broken MFT");
        }
        let mut mft_runs: Vec<(u64, Vec<(Option<u64>, u64)>)> = Vec::new();
        let mut mft_size = 0u64;
        let mut list: Option<Vec<u8>> = None;
        attrs(&rec0, |ty, a| match ty {
            ATTR_DATA if a[9] == 0 => {
                if let Some((vcn, size, rs)) = nonresident(a) {
                    if vcn == 0 {
                        mft_size = size;
                    }
                    mft_runs.push((vcn, rs));
                }
            }
            ATTR_LIST => list = resident(a).map(|v| v.to_vec()),
            _ => {}
        });
        // MFT が細切れで、データランが別のレコードに続くとき（$ATTRIBUTE_LIST）
        if let Some(l) = list {
            for (ty, name_len, rno) in list_entries(&l) {
                if ty != ATTR_DATA || rno == 0 || name_len != 0 {
                    continue;
                }
                let off = vcn_to_offset(&mft_runs, rno * g.record as u64, g.cluster).ok_or_else(|| crate::lang::tr("MFT の続きが見つかりません", "MFT extension not found").to_string())?;
                let mut ext = vec![0u8; g.record];
                read_at(&mut r, base + off, &mut ext, align)?;
                if fixup(&mut ext) {
                    attrs(&ext, |ty, a| {
                        if ty == ATTR_DATA && a[9] == 0 {
                            if let Some((vcn, size, rs)) = nonresident(a) {
                                if vcn == 0 {
                                    mft_size = size;
                                }
                                if !mft_runs.iter().any(|(v, _)| *v == vcn) {
                                    mft_runs.push((vcn, rs));
                                }
                            }
                        }
                    });
                }
            }
        }
        mft_runs.sort_by_key(|(v, _)| *v);
        if mft_runs.is_empty() || mft_size == 0 {
            return bad("MFT の位置が読めません", "Cannot locate the MFT");
        }
        let count = (mft_size / g.record as u64) as usize;
        if count > MAX_ENTRIES * 2 + 1024 {
            return Err(if crate::lang::is_en() { format!("Too many entries (up to {MAX_ENTRIES})") } else { format!("項目が多すぎます（{MAX_ENTRIES} 件まで）") });
        }
        Ok(Volume { r, base, g, mft_runs, count })
    }

    /// MFT を、ランごとに大きな塊で順に読み、全てのレコードをまとめる。`progress` は読んだレコードの数を足していく。
    fn scan(&mut self, progress: &std::sync::atomic::AtomicUsize) -> Result<Vec<Rec>, String> {
        use std::sync::atomic::Ordering;
        let g = self.g;
        let mut recs: Vec<Rec> = Vec::new();
        let mut no: u64 = 0;
        let mut buf = Vec::new();
        'outer: for (_, rs) in &self.mft_runs {
            for &(lcn, clusters) in rs {
                let bytes = clusters * g.cluster;
                let mut done = 0u64;
                while done < bytes {
                    if no as usize >= self.count {
                        break 'outer;
                    }
                    let want = (bytes - done).min(CHUNK).min((self.count as u64 - no) * g.record as u64);
                    let want = want.div_ceil(g.record as u64) * g.record as u64;
                    let n = (want / g.record as u64) as usize;
                    if let Some(l) = lcn {
                        buf.resize(want as usize, 0);
                        read_at(&mut self.r, self.base + l * g.cluster + done, &mut buf, g.sector)?;
                        for k in 0..n {
                            let rec = &mut buf[k * g.record..(k + 1) * g.record];
                            if fixup(rec) {
                                absorb(&mut recs, self.count, no + k as u64, rec);
                            }
                        }
                    } // 穴（ふつうは無い）
                    no += n as u64;
                    done += want;
                    progress.fetch_add(n, Ordering::Relaxed);
                }
            }
        }
        Ok(recs)
    }

    /// ボリュームの全体を一覧にし、それぞれの MFT の番号を添える（`list_dir` と同じ形・パス順）。
    pub fn list(&mut self, progress: &std::sync::atomic::AtomicUsize) -> Result<Vec<(Entry, u64)>, String> {
        Ok(to_entries(&self.scan(progress)?))
    }

    /// MFT の `no` 番のレコード（更新の列を戻した物）。
    fn record(&mut self, no: u64) -> Result<Vec<u8>, String> {
        let off = vcn_to_offset(&self.mft_runs, no * self.g.record as u64, self.g.cluster).ok_or_else(|| crate::lang::tr("レコードが見つかりません", "Record not found").to_string())?;
        let mut rec = vec![0u8; self.g.record];
        read_at(&mut self.r, self.base + off, &mut rec, self.g.sector)?;
        if !fixup(&mut rec) {
            return bad("レコードが壊れています", "Broken record");
        }
        Ok(rec)
    }

    /// データラン `pieces`（始まりの VCN ごと）を、先頭から `size` バイト読む（穴は 0）。
    fn read_runs(&mut self, pieces: &mut [(u64, Vec<(Option<u64>, u64)>)], size: u64) -> Result<Vec<u8>, String> {
        pieces.sort_by_key(|(v, _)| *v);
        let cl = self.g.cluster;
        let mut out = Vec::with_capacity(size as usize);
        for (vcn, rs) in pieces.iter() {
            // 途中の VCN から始まる続き。前の分が足りなければ、穴として 0 で埋める
            let start = vcn * cl;
            if (out.len() as u64) < start.min(size) {
                out.resize(start.min(size) as usize, 0);
            }
            for &(lcn, n) in rs {
                let left = size - out.len() as u64;
                if left == 0 {
                    break;
                }
                let take = (n * cl).min(left);
                match lcn {
                    None => out.resize(out.len() + take as usize, 0),
                    Some(l) => {
                        let at = out.len();
                        out.resize(at + take as usize, 0);
                        read_at(&mut self.r, self.base + l * cl, &mut out[at..], self.g.sector)?;
                    }
                }
            }
        }
        out.resize(size as usize, 0);
        Ok(out)
    }

    /// `no` 番のファイルの中身（名前の無いストリーム）。`max` より大きければ失敗。圧縮・暗号化されたファイルは読めない。
    pub fn read_file(&mut self, no: u64, max: u64) -> Result<Vec<u8>, String> {
        let base_rec = self.record(no)?;
        // 中身の属性は、元のレコードと、$ATTRIBUTE_LIST が指す拡張レコードに分かれていることがある
        let mut recs = vec![base_rec];
        let mut list_val: Option<Vec<u8>> = None;
        let mut list_runs: Option<(u64, Vec<(Option<u64>, u64)>)> = None;
        attrs(&recs[0], |ty, a| {
            if ty == ATTR_LIST {
                if let Some(v) = resident(a) {
                    list_val = Some(v.to_vec());
                } else if let Some((_, size, rs)) = nonresident(a) {
                    list_runs = Some((size, rs));
                }
            }
        });
        if let Some((size, rs)) = list_runs {
            list_val = Some(self.read_runs(&mut [(0, rs)], size.min(1 << 24))?);
        }
        if let Some(l) = list_val {
            let mut seen = vec![no];
            for (ty, name_len, rno) in list_entries(&l) {
                if ty == ATTR_DATA && name_len == 0 && !seen.contains(&rno) {
                    seen.push(rno);
                    recs.push(self.record(rno)?);
                }
            }
        }
        let mut size = None;
        let mut pieces: Vec<(u64, Vec<(Option<u64>, u64)>)> = Vec::new();
        let mut inline: Option<Vec<u8>> = None;
        let mut flags = 0u16;
        for rec in &recs {
            attrs(rec, |ty, a| {
                if ty != ATTR_DATA || a[9] != 0 {
                    return;
                }
                flags |= u16le(a, 0x0C);
                if let Some(v) = resident(a) {
                    inline = Some(v.to_vec());
                } else if let Some((vcn, sz, rs)) = nonresident(a) {
                    if vcn == 0 {
                        size = Some(sz);
                    }
                    pieces.push((vcn, rs));
                }
            });
        }
        if flags & FLAG_ENCRYPTED != 0 {
            return bad("暗号化されたファイルは読めません", "Encrypted files cannot be read");
        }
        if let Some(v) = inline {
            return if v.len() as u64 > max { too_big(max) } else { Ok(v) };
        }
        if flags & FLAG_COMPRESSED != 0 {
            return bad("NTFS の圧縮ファイルは読めません", "NTFS-compressed files cannot be read");
        }
        let size = size.unwrap_or(0);
        if size > max {
            return too_big(max);
        }
        self.read_runs(&mut pieces, size)
    }
}

fn too_big<T>(max: u64) -> Result<T, String> {
    Err(if crate::lang::is_en() { format!("Too large (up to {})", crate::neo::archive::human_size(max)) } else { format!("大きすぎます（{} まで）", crate::neo::archive::human_size(max)) })
}

/// $ATTRIBUTE_LIST の中身を (種類, 名前の長さ, レコードの番号) の列にする。
fn list_entries(l: &[u8]) -> Vec<(u32, u8, u64)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 0x1A <= l.len() {
        let len = u16le(l, i + 4) as usize;
        if len < 0x1A {
            break;
        }
        out.push((u32le(l, i), l[i + 6], u64le(l, i + 0x10) & 0xFFFF_FFFF_FFFF));
        i += len;
    }
    out
}

/// ボリューム（ファイルの `base` バイト目から始まる NTFS）の全体を一覧にする。`progress` は読んだレコードの数を足していく。
#[cfg(test)]
pub fn list_volume<R: Read + Seek>(r: &mut R, base: u64, progress: &std::sync::atomic::AtomicUsize) -> Result<Vec<Entry>, String> {
    Ok(Volume::open(r, base)?.list(progress)?.into_iter().map(|(e, _)| e).collect())
}

// ------------------------------------------------------------------ ディスクイメージ（.img など）

/// 拡張子の候補（中身も確かめる）。固定の VHD は、先頭からそのまま NTFS が並ぶので読める。
fn has_image_name(p: &std::path::Path) -> bool {
    p.extension().is_some_and(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "img" | "raw" | "dd" | "ntfs" | "vhd" | "bin"))
}

fn probe<R: Read + Seek>(r: &mut R, base: u64) -> bool {
    let mut b = [0u8; 512];
    read_at(r, base, &mut b, 512).is_ok() && geometry(&b).is_ok()
}

/// NTFS（か、NTFS を含むディスクイメージ）として一覧で開くか。
pub fn is_ntfs_path(p: &std::path::Path) -> bool {
    if !has_image_name(p) || p.is_dir() {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    probe(&mut f, 0) || crate::neo::extfs::partitions(&mut f).into_iter().any(|(_, off)| probe(&mut f, off))
}

/// イメージの中の NTFS（素の NTFS なら 1 つ、パーティション表があればそれぞれ `partN/` の下）。(前に付けるパス, 始まりの位置)
fn roots(p: &std::path::Path) -> Result<Vec<(String, u64)>, String> {
    let mut f = std::fs::File::open(p).map_err(|e| format!("{}\n{e}", p.display()))?;
    if probe(&mut f, 0) {
        return Ok(vec![(String::new(), 0)]);
    }
    let v: Vec<(String, u64)> = crate::neo::extfs::partitions(&mut f).into_iter().filter(|&(_, off)| probe(&mut f, off)).map(|(n, off)| (format!("part{n}/"), off)).collect();
    if v.is_empty() {
        return bad("NTFS ではありません", "Not an NTFS volume");
    }
    Ok(v)
}

/// イメージの全てを一覧にする。番号つき（中身を読むのに使う）。
fn list_with_ids(p: &std::path::Path) -> Result<Vec<(Entry, u64, u64)>, String> {
    let mut out = Vec::new();
    for (prefix, base) in roots(p)? {
        let f = std::fs::File::open(p).map_err(|e| format!("{}\n{e}", p.display()))?;
        let mut vol = Volume::open(f, base)?;
        if !prefix.is_empty() {
            out.push((Entry { path: prefix.clone(), is_dir: true, size: 0, packed: None }, 0, base));
        }
        for (mut e, no) in vol.list(&Default::default())? {
            e.path.insert_str(0, &prefix);
            out.push((e, no, base));
        }
    }
    out.sort_unstable_by(|a, b| a.0.path.cmp(&b.0.path));
    Ok(out)
}

/// イメージの全てのファイルを一覧にする。
pub fn list_file(p: &std::path::Path) -> Result<Vec<Entry>, String> {
    Ok(list_with_ids(p)?.into_iter().map(|(e, _, _)| e).collect())
}

/// 直近に開いたイメージの「パス → (番号, 始まりの位置)」（ファイルを開くたびに MFT を読み直さないため）。
type Index = std::collections::HashMap<String, (u64, u64)>;
static INDEX: std::sync::Mutex<Option<(std::path::PathBuf, Option<std::time::SystemTime>, std::sync::Arc<Index>)>> = std::sync::Mutex::new(None);

fn index_of(p: &std::path::Path) -> Result<std::sync::Arc<Index>, String> {
    let stamp = std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let Some((q, t, ix)) = INDEX.lock().unwrap().as_ref() {
        if q == p && *t == stamp {
            return Ok(ix.clone());
        }
    }
    let ix: Index = list_with_ids(p)?.into_iter().filter(|(e, _, _)| !e.is_dir).map(|(e, no, base)| (e.path, (no, base))).collect();
    let ix = std::sync::Arc::new(ix);
    *INDEX.lock().unwrap() = Some((p.to_path_buf(), stamp, ix.clone()));
    Ok(ix)
}

/// イメージの中のファイル 1 つの中身。`path` は `list_file` が返したパス。
pub fn read_path(p: &std::path::Path, path: &str, max: u64) -> Result<Vec<u8>, String> {
    let ix = index_of(p)?;
    let &(no, base) = ix.get(path).ok_or_else(|| crate::lang::tr("見つかりません", "Not found").to_string())?;
    let f = std::fs::File::open(p).map_err(|e| format!("{}\n{e}", p.display()))?;
    Volume::open(f, base)?.read_file(no, max)
}

/// 中のファイルを一時フォルダへ取り出す（開くため。読み取り専用）。
pub fn extract_to_temp(image: &std::path::Path, path: &str) -> Result<std::path::PathBuf, String> {
    crate::neo::extfs::write_temp(image, path, &read_path(image, path, crate::neo::extfs::MAX_FILE)?)
}

/// 全てのファイルの中身を順に `f(パス, 中身)` へ渡す（本文の検索）。`max_each` より大きい物・読めない物は飛ばす。
pub fn each_file(p: &std::path::Path, max_each: u64, f: &mut dyn FnMut(&str, Vec<u8>) -> bool) -> Result<(), String> {
    let all = list_with_ids(p)?;
    let mut vols: Vec<(u64, Volume<std::fs::File>)> = Vec::new();
    for (e, no, base) in all.into_iter().filter(|(e, _, _)| !e.is_dir && e.size <= max_each) {
        if !vols.iter().any(|(b, _)| *b == base) {
            let file = std::fs::File::open(p).map_err(|e| e.to_string())?;
            vols.push((base, Volume::open(file, base)?));
        }
        let vol = &mut vols.iter_mut().find(|(b, _)| *b == base).unwrap().1;
        if let Ok(data) = vol.read_file(no, max_each) {
            if !f(&e.path, data) {
                break;
            }
        }
    }
    Ok(())
}

/// MFT の中の位置（バイト）を、ボリュームの先頭からの位置にする。
fn vcn_to_offset(mft_runs: &[(u64, Vec<(Option<u64>, u64)>)], pos: u64, cluster: u64) -> Option<u64> {
    let want = pos / cluster;
    for (start, rs) in mft_runs {
        let mut v = *start;
        for &(lcn, n) in rs {
            if want >= v && want < v + n {
                return lcn.map(|l| (l + want - v) * cluster + pos % cluster);
            }
            v += n;
        }
    }
    None
}

/// レコードの表から、`list_dir` と同じ形の一覧を作る（パス順）。
fn to_entries(recs: &[Rec]) -> Vec<(Entry, u64)> {
    // フォルダのパス（根からの相対・末尾 `/`）を、親をたどって決める。たどれない物（親が消えた・メタファイルの中・リンクの中）は None
    #[derive(Clone)]
    enum P {
        Todo,
        Busy,
        No,
        Yes(String),
    }
    let mut dir_path: Vec<P> = vec![P::Todo; recs.len()];
    if (ROOT as usize) < recs.len() {
        dir_path[ROOT as usize] = P::Yes(String::new());
    }
    // 名前（長い名前が無ければ短い名前）の、最初の 1 つ。フォルダはハードリンクを持たないので、これがフォルダの名前と親
    let first = |i: usize| -> Option<&(u64, String)> { recs[i].names.first().or(recs[i].dos.as_ref()) };
    let ok = |i: usize| -> bool {
        let r = &recs[i];
        r.used && !r.link && (i as u64 >= FIRST_USER) && first(i).is_some_and(|(p, _)| *p as usize != i)
    };
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..recs.len() {
        if !ok(i) {
            continue;
        }
        let r = &recs[i];
        let names: Vec<&(u64, String)> = if r.names.is_empty() { r.dos.iter().collect() } else { r.names.iter().collect() };
        for (parent, name) in names {
            let parent = *parent as usize;
            if parent >= recs.len() {
                continue;
            }
            // 親のフォルダのパスを、たどって決める（再帰を使わない）
            stack.clear();
            stack.push(parent);
            while let Some(&d) = stack.last() {
                match &dir_path[d] {
                    P::Yes(_) | P::No => {
                        stack.pop();
                    }
                    P::Busy => {
                        // 親を調べ終えて戻ってきた
                        let (p, n) = first(d).map(|(p, n)| (*p as usize, n.as_str())).unwrap_or((usize::MAX, ""));
                        dir_path[d] = match dir_path.get(p) {
                            Some(P::Yes(pp)) => P::Yes(format!("{pp}{n}/")),
                            _ => P::No,
                        };
                        stack.pop();
                    }
                    P::Todo => {
                        let p = first(d).map_or(usize::MAX, |(p, _)| *p as usize);
                        if !ok(d) || !recs[d].dir || p >= recs.len() || stack.len() > 1024 {
                            dir_path[d] = P::No;
                            stack.pop();
                        } else {
                            dir_path[d] = P::Busy;
                            if matches!(dir_path[p], P::Todo) {
                                stack.push(p);
                            } else if matches!(dir_path[p], P::Busy) {
                                dir_path[p] = P::No; // 輪になっている（壊れている）
                            }
                        }
                    }
                }
            }
            let P::Yes(pp) = &dir_path[parent] else { continue };
            if name.contains('/') {
                continue; // `/` は区切りに使うので、そういう名前（POSIX の名前空間）は出さない
            }
            if r.dir {
                out.push((Entry { path: format!("{pp}{name}/"), is_dir: true, size: 0, packed: None }, i as u64));
                break; // フォルダの名前は 1 つ
            }
            out.push((Entry { path: format!("{pp}{name}"), is_dir: false, size: r.size, packed: Some(r.alloc) }, i as u64));
        }
    }
    // メタファイル（$Extend など）の中の物は親がたどれないので、上で除かれている
    out.sort_unstable_by(|a, b| a.0.path.cmp(&b.0.path));
    out.dedup_by(|a, b| a.0.path == b.0.path);
    out
}

/// ドライブのルート（`C:\`）なら、その文字。
pub fn drive_root(p: &std::path::Path) -> Option<char> {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = s.as_bytes();
    (b.len() >= 2 && b.len() <= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/')).then(|| b[0].to_ascii_uppercase() as char)
}

/// Windows で、ドライブ全体を MFT から読む（`\\.\C:` を開く。管理者の権限が要る）。読めなければ Err（呼び出し側がふつうの走査に戻る）。
#[cfg(target_os = "windows")]
pub fn list_drive(letter: char, progress: &std::sync::atomic::AtomicUsize) -> Result<crate::neo::archive::Scan, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    let path = format!(r"\\.\{letter}:");
    let f = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(&path).map_err(|e| format!("{path}\n{e}"))?;
    // 読み出しは read_at がセクタの倍数にそろえ、MFT は 4 MiB ずつ読むので、BufReader は挟まない（挟むと位置と長さがそろわなくなる）
    let all = Volume::open(f, 0)?.list(progress)?;
    Ok(scan_of(all))
}

/// MFT から読んだ一覧を、走査の結果の形にする（フォルダの ID は MFT の番号。根は 5 番）。
pub fn scan_of(all: Vec<(Entry, u64)>) -> crate::neo::archive::Scan {
    let mut dir_ids = vec![(String::new(), ROOT)];
    dir_ids.extend(all.iter().filter(|(e, _)| e.is_dir).map(|(e, no)| (e.path.clone(), *no)));
    crate::neo::archive::Scan { entries: all.into_iter().map(|(e, _)| e).collect(), dir_ids }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Vec<u8> {
        crate::neo::deflate::gunzip(include_bytes!("testdata/ntfs_small.img.gz"), 64 << 20).unwrap()
    }

    #[test]
    fn runs_decode_signed_offsets_and_sparse() {
        // 長さ 0x10 @ 0x100、長さ 4 @ -0x10（0xF0 は負）、穴 8
        let b = [0x21, 0x10, 0x00, 0x01, 0x11, 0x04, 0xF0, 0x01, 0x08, 0x00];
        assert_eq!(runs(&b), vec![(Some(0x100), 0x10), (Some(0xF0), 4), (None, 8)]);
    }

    #[test]
    fn scan_of_gives_folder_ids() {
        let mut c = std::io::Cursor::new(image());
        let sc = scan_of(Volume::open(&mut c, 0).unwrap().list(&Default::default()).unwrap());
        assert_eq!(sc.dir_ids[0], (String::new(), ROOT));
        assert!(sc.dir_ids.iter().any(|(p, id)| p == "docs/" && *id >= FIRST_USER));
        assert_eq!(sc.dir_ids.len(), 1 + sc.entries.iter().filter(|e| e.is_dir).count());
    }

    #[test]
    fn drive_roots_are_detected() {
        use std::path::Path;
        assert_eq!(drive_root(Path::new(r"C:\")), Some('C'));
        assert_eq!(drive_root(Path::new("d:")), Some('D'));
        assert_eq!(drive_root(Path::new(r"\\?\E:\")), Some('E'));
        assert_eq!(drive_root(Path::new(r"C:\Users")), None);
        assert_eq!(drive_root(Path::new("/home")), None);
    }

    #[test]
    fn rejects_non_ntfs() {
        let mut c = std::io::Cursor::new(vec![0u8; 8192]);
        assert!(list_volume(&mut c, 0, &Default::default()).is_err());
    }

    #[test]
    fn lists_the_test_image_like_a_directory_scan() {
        let img = image();
        let mut c = std::io::Cursor::new(img);
        let n = std::sync::atomic::AtomicUsize::new(0);
        let v = list_volume(&mut c, 0, &n).unwrap();
        assert!(n.load(std::sync::atomic::Ordering::Relaxed) > 0);
        let want: Vec<(String, u64)> = include_str!("testdata/ntfs_small.txt").lines().filter(|l| !l.is_empty()).map(|l| {
            let (s, p) = l.split_once('\t').unwrap();
            (p.to_string(), s.parse().unwrap())
        }).collect();
        // ntfs-3g（イメージを作った道具）のシンボリックリンクは Interix 形式（中身を持つふつうのファイル）で、
        // Windows からもふつうのファイルに見える。Linux から数えた期待値には無いので、比べる前に除く
        let got: Vec<(String, u64)> = v.iter().filter(|e| e.path != "dirlink" && e.path != "link.txt").map(|e| (e.path.clone(), e.size)).collect();
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g, w);
        }
        // ディスク上の大きさ: スパース（5 MiB の穴）はほぼ 0、大きなファイルはクラスタに切り上げ、小さなファイルは MFT の中で 0
        let disk = |p: &str| v.iter().find(|e| e.path == p).and_then(|e| e.packed).unwrap();
        assert!(disk("sparse.img") < 64 << 10, "{}", disk("sparse.img"));
        assert_eq!(disk("docs/big.bin"), 200_000u64.div_ceil(4096) * 4096);
        assert_eq!(disk("docs/a.txt"), 0);
        // ハードリンクは名前ごとに出る・日本語の名前・深い入れ子・大きな（非常駐の）ファイル・スパース・空のフォルダ
        for p in ["hardlink.txt", "docs/a.txt", "docs/深い/さらに深い/メモ.txt", "docs/big.bin", "sparse.img", "empty_dir/"] {
            assert!(v.iter().any(|e| e.path == p), "{p}");
        }
    }

    /// テスト用のイメージを一時フォルダへ `.img` で書く。
    fn write_img(name: &str, gz: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("neonote_{name}_{}.img", std::process::id()));
        std::fs::write(&p, crate::neo::deflate::gunzip(gz, 128 << 20).unwrap()).unwrap();
        p
    }

    #[test]
    fn reads_files_from_an_image() {
        let p = write_img("ntfs_small", include_bytes!("testdata/ntfs_small.img.gz"));
        assert_eq!(crate::neo::archive::image_kind(&p), Some(crate::neo::archive::ImageKind::Ntfs));
        assert_eq!(read_path(&p, "docs/a.txt", 1 << 20).unwrap(), b"hi\n");
        assert_eq!(read_path(&p, "hardlink.txt", 1 << 20).unwrap(), b"hi\n");
        assert_eq!(read_path(&p, "docs/深い/さらに深い/メモ.txt", 1 << 20).unwrap(), "日本語\n".as_bytes());
        let big = read_path(&p, "docs/big.bin", 1 << 20).unwrap();
        assert!(big.len() == 200_000 && big.iter().all(|&b| b == 0));
        let sparse = read_path(&p, "sparse.img", 16 << 20).unwrap();
        assert!(sparse.len() == 5 << 20 && sparse.iter().all(|&b| b == 0));
        assert!(read_path(&p, "sparse.img", 1 << 20).is_err()); // 上限を超える
        assert!(read_path(&p, "nope.txt", 1 << 20).is_err());
        assert_eq!(read_path(&p, "zero.bin", 1 << 20).unwrap(), b"");
        let x = extract_to_temp(&p, "docs/a.txt").unwrap();
        assert_eq!(std::fs::read(&x).unwrap(), b"hi\n");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn partitioned_fragmented_and_compressed() {
        let p = write_img("ntfs_part", include_bytes!("testdata/ntfs_part.img.gz"));
        assert_eq!(crate::neo::archive::image_kind(&p), Some(crate::neo::archive::ImageKind::Ntfs));
        // 一覧（名前が拡張レコードにあふれたハードリンク 80 個・$ATTRIBUTE_LIST を持つファイルを含む）
        let want: Vec<(String, u64)> = include_str!("testdata/ntfs_part.txt").lines().filter(|l| !l.is_empty()).map(|l| {
            let mut it = l.split('\t');
            let size: u64 = it.next().unwrap().parse().unwrap();
            (it.next().unwrap().to_string(), size)
        }).collect();
        let got: Vec<(String, u64)> = list_file(&p).unwrap().into_iter().map(|e| (e.path, e.size)).collect();
        assert_eq!(got, want);
        // 中身が 4 つのレコードに分かれた、細切れのファイル
        let frag = read_path(&p, "part1/frag.bin", 16 << 20).unwrap();
        assert_eq!(frag.len(), 1800 * 4096);
        for (i, chunk) in frag.chunks(4096).enumerate() {
            assert!(chunk.iter().enumerate().all(|(k, &b)| b as usize == (i * 7 + k) % 251), "block {i}");
        }
        assert_eq!(read_path(&p, "part1/plain.txt", 1 << 20).unwrap(), b"hello ntfs in a partition\n");
        assert_eq!(read_path(&p, "part1/links/a_rather_long_hard_link_name_number_079.txt", 1 << 20).unwrap(), b"hello ntfs in a partition\n");
        // NTFS の圧縮は読めない（理由を返す）
        assert!(read_path(&p, "part1/comp/c.txt", 1 << 20).unwrap_err().contains("圧縮"));
        // 本文の検索（読めた物だけ）
        let mut names = Vec::new();
        each_file(&p, 16 << 20, &mut |n, d| {
            if d.starts_with(b"hello") {
                names.push(n.to_string());
            }
            true
        }).unwrap();
        assert_eq!(names.len(), 81);
        let _ = std::fs::remove_file(&p);
    }
}
