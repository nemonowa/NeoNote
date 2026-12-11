// 大きなフォルダ・ドライブの一覧を保存しておき、次に開いた時はすぐ出す。そのあと最新にして差し替える。GUI なし。
//
// 保存する物: 詰めた一覧（`archive::List`）・フォルダの ID（`archive::Scan::dir_ids`）・変更ジャーナルの位置（Windows・NTFS）。
// 最新にする方法:
//   - Windows で、保存した時の変更ジャーナルがまだ続いていれば、その位置から後の記録を読み、
//     「中身が変わったフォルダ」だけを読み直す（`refresh_dirs`）。ドライブ全体でも、たいてい 1 秒かからない。
//     記録を読むのに管理者の権限は要らない（FSCTL_READ_UNPRIVILEGED_USN_JOURNAL。rustyfiles の索引と同じ考え方）。
//   - それ以外（ジャーナルが無い・途切れた・変わったフォルダが多すぎる・Windows 以外）は、全体をもう一度読む。
// 保存するのは項目が `MIN_ENTRIES` 以上の一覧だけ（小さなフォルダは読む方が早い）。古い物から消して `MAX_FILES` 個まで。
use crate::neo::archive::{self, Entry, List, Listing, Scan};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const MIN_ENTRIES: usize = 20_000;
const MAX_FILES: usize = 8;
const MAGIC: &[u8; 8] = b"NNSCAN01";
/// 変わったフォルダがこれより多ければ、1 つずつ読み直すより全体を読む方が早い。
pub const MAX_CHANGED_DIRS: usize = 20_000;

/// 保存した一覧。
pub struct Cached {
    pub list: List,
    pub dir_ids: Vec<(String, u64)>,
    /// 保存した時の変更ジャーナル（ID, 次の位置）。
    pub journal: Option<(u64, i64)>,
}

fn cache_dir() -> Option<PathBuf> {
    Some(crate::neo::config::path()?.parent()?.join("scans"))
}

/// 根のパスごとのファイル名（大文字小文字・末尾の区切りの違いは同じ物にする）。
fn file_for(dir: &Path, root: &Path) -> PathBuf {
    let key = root.to_string_lossy().trim_end_matches(['/', '\\']).to_lowercase();
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    dir.join(format!("{h:016x}.bin"))
}

fn write_cache(w: &mut dyn Write, root: &Path, c: &Cached) -> std::io::Result<()> {
    let s = |w: &mut dyn Write, t: &str| -> std::io::Result<()> {
        w.write_all(&(t.len() as u32).to_le_bytes())?;
        w.write_all(t.as_bytes())
    };
    w.write_all(MAGIC)?;
    s(w, &root.to_string_lossy())?;
    match c.journal {
        Some((id, next)) => {
            w.write_all(&[1])?;
            w.write_all(&id.to_le_bytes())?;
            w.write_all(&next.to_le_bytes())?;
        }
        None => w.write_all(&[0])?,
    }
    c.list.write_to(w)?;
    w.write_all(&(c.dir_ids.len() as u64).to_le_bytes())?;
    for (p, id) in &c.dir_ids {
        s(w, p)?;
        w.write_all(&id.to_le_bytes())?;
    }
    Ok(())
}

fn read_cache(r: &mut dyn Read, root: &Path) -> Option<Cached> {
    fn n<const K: usize>(r: &mut dyn Read) -> Option<[u8; K]> {
        let mut b = [0u8; K];
        r.read_exact(&mut b).ok()?;
        Some(b)
    }
    fn s(r: &mut dyn Read) -> Option<String> {
        let len = u32::from_le_bytes(n::<4>(r)?) as usize;
        if len > 1 << 16 {
            return None;
        }
        let mut b = vec![0u8; len];
        r.read_exact(&mut b).ok()?;
        String::from_utf8(b).ok()
    }
    if &n::<8>(r)? != MAGIC || s(r)? != root.to_string_lossy() {
        return None;
    }
    let journal = match n::<1>(r)?[0] {
        1 => Some((u64::from_le_bytes(n::<8>(r)?), i64::from_le_bytes(n::<8>(r)?))),
        _ => None,
    };
    let list = List::read_from(r)?;
    let k = u64::from_le_bytes(n::<8>(r)?) as usize;
    if k > list.len() + 1 {
        return None;
    }
    let mut dir_ids = Vec::with_capacity(k);
    for _ in 0..k {
        dir_ids.push((s(r)?, u64::from_le_bytes(n::<8>(r)?)));
    }
    Some(Cached { list, dir_ids, journal })
}

/// 保存した一覧を読む（無い・壊れている・別の根の物なら None）。
pub fn load(root: &Path) -> Option<Cached> {
    let f = std::fs::File::open(file_for(&cache_dir()?, root)).ok()?;
    read_cache(&mut std::io::BufReader::with_capacity(1 << 20, f), root)
}

/// 一覧を保存する（小さな一覧は保存せず、前の物があれば消す）。書きかけを残さないよう、別の名前に書いてから置き換える。
pub fn save(root: &Path, c: &Cached) -> Result<(), String> {
    let dir = cache_dir().ok_or("no config dir")?;
    save_in(&dir, root, c)
}

fn save_in(dir: &Path, root: &Path, c: &Cached) -> Result<(), String> {
    let path = file_for(dir, root);
    if c.list.len() < MIN_ENTRIES {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp");
    {
        let f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut w = std::io::BufWriter::with_capacity(1 << 20, f);
        write_cache(&mut w, root, c).map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    // 古い物から消して、MAX_FILES 個まで
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.into_iter().skip(MAX_FILES) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// 保存した一覧 `old` のうち、フォルダ `dirs`（相対パス・根は `""`）の直下だけを読み直した一覧。
/// 消えた項目（フォルダならその中も）を除き、新しい項目（フォルダならその中も）を足し、残った項目の大きさを新しくする。
/// 読み直せないフォルダ（消えた）は、その親も変わっているはずなので、そちらに任せる。
pub fn refresh_dirs<L: Listing + ?Sized>(root: &Path, old: &L, old_ids: &[(String, u64)], dirs: &[String], on_disk: bool) -> Scan {
    use crate::neo::fastscan;
    let mut remove_exact: HashSet<String> = HashSet::new();
    let mut remove_under: Vec<String> = Vec::new();
    let mut update: HashMap<String, (u64, Option<u64>)> = HashMap::new();
    let mut add: Vec<Entry> = Vec::new();
    let mut add_ids: Vec<(String, u64)> = Vec::new();
    // 直下の項目を知るため、変わったフォルダごとに古い一覧の子を集める（一覧を 1 度だけたどる）
    let wanted: HashSet<&str> = dirs.iter().map(String::as_str).collect();
    let mut old_kids: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    old.visit(&mut |p, d, _, _| {
        let t = p.trim_end_matches('/');
        let parent = match t.rfind('/') {
            Some(i) => &p[..=i],
            None => "",
        };
        if wanted.contains(parent) {
            old_kids.entry(parent.to_string()).or_default().push((p[parent.len()..].trim_end_matches('/').to_string(), d));
        }
        true
    });
    // 同じ名前で作り直したフォルダを見分けるため、前のフォルダの ID を引けるようにする
    let id_of: HashMap<&str, u64> = old_ids.iter().map(|(p, id)| (p.as_str(), *id)).collect();
    let same_dir = |rel: &str, now: u64| -> bool {
        match id_of.get(rel) {
            Some(&before) if before != 0 && now != 0 => before == now,
            _ => true, // ID が分からなければ、同じフォルダとみなす（今までどおり）
        }
    };
    for d in dirs {
        let mut items = Vec::new();
        if fastscan::list_one(&root.join(d), &mut items).is_err() {
            continue;
        }
        let now: HashMap<&str, &fastscan::Item> = items.iter().map(|i| (i.name.as_str(), i)).collect();
        let before = old_kids.get(d.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let had: HashMap<&str, bool> = before.iter().map(|(n, dir)| (n.as_str(), *dir)).collect();
        // 名前も種類も同じだが、ID の違うフォルダ（消して作り直した）は、消えた＋足したとして扱う
        let replaced: HashSet<&str> = items.iter().filter(|it| it.dir && had.get(it.name.as_str()) == Some(&true) && !same_dir(&format!("{d}{}/", it.name), it.id)).map(|it| it.name.as_str()).collect();
        for (name, was_dir) in before {
            match now.get(name.as_str()) {
                Some(it) if it.dir == *was_dir && !replaced.contains(name.as_str()) => {
                    if !it.dir {
                        update.insert(format!("{d}{name}"), (it.size, on_disk.then_some(it.alloc)));
                    }
                }
                _ => {
                    // 消えた（か、フォルダとファイルが入れ替わった）
                    if *was_dir {
                        remove_exact.insert(format!("{d}{name}/"));
                        remove_under.push(format!("{d}{name}/"));
                    } else {
                        remove_exact.insert(format!("{d}{name}"));
                    }
                }
            }
        }
        for it in &items {
            if had.get(it.name.as_str()) == Some(&it.dir) && !replaced.contains(it.name.as_str()) {
                continue;
            }
            if it.dir {
                let rel = format!("{d}{}/", it.name);
                add.push(Entry { path: rel.clone(), is_dir: true, size: 0, packed: None });
                add_ids.push((rel.clone(), it.id));
                // 新しいフォルダは中も読む
                if let Ok(sub) = archive::scan_dir(&root.join(&rel), on_disk) {
                    add.extend(sub.entries.into_iter().map(|mut e| {
                        e.path.insert_str(0, &rel);
                        e
                    }));
                    add_ids.extend(sub.dir_ids.into_iter().filter(|(p, _)| !p.is_empty()).map(|(p, id)| (format!("{rel}{p}"), id)));
                }
            } else {
                add.push(Entry { path: format!("{d}{}", it.name), is_dir: false, size: it.size, packed: on_disk.then_some(it.alloc) });
            }
        }
    }
    // 消すフォルダの中: 外側の物だけ残し、並べて二分探索で「どれかの中か」を調べる
    remove_under.sort();
    let mut outer: Vec<String> = Vec::new();
    for p in remove_under {
        if !outer.last().is_some_and(|q| p.starts_with(q.as_str())) {
            outer.push(p);
        }
    }
    let gone = |p: &str| -> bool {
        if remove_exact.contains(p) {
            return true;
        }
        let i = outer.partition_point(|q| q.as_str() <= p);
        i > 0 && p.starts_with(outer[i - 1].as_str())
    };
    let mut entries = Vec::with_capacity(old.count() + add.len());
    old.visit(&mut |p, d, size, packed| {
        if !gone(p) {
            let (size, packed) = update.get(p).copied().unwrap_or((size, packed));
            entries.push(Entry { path: p.to_string(), is_dir: d, size, packed });
        }
        true
    });
    entries.extend(add);
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    entries.dedup_by(|a, b| a.path == b.path);
    let mut dir_ids: Vec<(String, u64)> = old_ids.iter().filter(|(p, _)| p.is_empty() || !gone(p)).cloned().collect();
    dir_ids.extend(add_ids);
    dir_ids.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    dir_ids.dedup_by(|a, b| a.0 == b.0);
    Scan { entries, dir_ids }
}

/// 変更ジャーナルが「変わった」と言うフォルダの ID を、保存した一覧の相対パスにする（一覧の外のフォルダは捨てる）。
pub fn dirs_for_ids(dir_ids: &[(String, u64)], changed: &HashSet<u64>) -> Vec<String> {
    let mut v: Vec<String> = dir_ids.iter().filter(|(_, id)| *id != 0 && changed.contains(id)).map(|(p, _)| p.clone()).collect();
    v.sort();
    v.dedup();
    v
}

/// 変更ジャーナル（Windows・NTFS）。`p` のあるボリュームの (ID, 次の位置)。
pub fn journal(p: &Path) -> Option<(u64, i64)> {
    #[cfg(target_os = "windows")]
    {
        usn::query(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = p;
        None
    }
}

/// 変更ジャーナルの `from` から後に、中身が変わったフォルダの ID と、読み終えた位置。読めない・途切れた・多すぎれば None。
pub fn changed_since(p: &Path, id: u64, from: i64) -> Option<(HashSet<u64>, i64)> {
    #[cfg(target_os = "windows")]
    {
        usn::changed(p, id, from, MAX_CHANGED_DIRS)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (p, id, from);
        None
    }
}

#[cfg(target_os = "windows")]
mod usn {
    use std::collections::HashSet;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    type Handle = isize;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00F4;
    const FSCTL_READ_UNPRIVILEGED_USN_JOURNAL: u32 = 0x0009_03AB;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const u8, disp: u32, flags: u32, template: Handle) -> Handle;
        fn CloseHandle(h: Handle) -> i32;
        fn DeviceIoControl(h: Handle, code: u32, inb: *const u8, insize: u32, outb: *mut u8, outsize: u32, ret: *mut u32, ov: *mut u8) -> i32;
    }

    struct Closer(Handle);
    impl Drop for Closer {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// `p`（フォルダ）を属性だけで開く。ボリュームのどのハンドルでもジャーナルを読める。
    fn open(p: &Path) -> Option<Closer> {
        let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let h = unsafe { CreateFileW(w.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, 0) };
        (h != -1 && h != 0).then_some(Closer(h))
    }

    /// USN_JOURNAL_DATA_V0: UsnJournalID 0・FirstUsn 8・NextUsn 16（全部で 56 バイト）。(ID, 最初, 次)
    fn query_raw(h: &Closer) -> Option<(u64, i64, i64)> {
        let mut out = [0u8; 56];
        let mut got = 0u32;
        let ok = unsafe { DeviceIoControl(h.0, FSCTL_QUERY_USN_JOURNAL, std::ptr::null(), 0, out.as_mut_ptr(), out.len() as u32, &mut got, std::ptr::null_mut()) };
        if ok == 0 || got < 24 {
            return None;
        }
        Some((u64::from_le_bytes(out[0..8].try_into().unwrap()), i64::from_le_bytes(out[8..16].try_into().unwrap()), i64::from_le_bytes(out[16..24].try_into().unwrap())))
    }

    pub fn query(p: &Path) -> Option<(u64, i64)> {
        let h = open(p)?;
        query_raw(&h).map(|(id, _, next)| (id, next))
    }

    pub fn changed(p: &Path, id: u64, from: i64, max: usize) -> Option<(HashSet<u64>, i64)> {
        let h = open(p)?;
        let (now_id, first, next) = query_raw(&h)?;
        if now_id != id || from < first || from > next {
            return None; // 別のジャーナルになった・保存した後の記録が消えた
        }
        // READ_USN_JOURNAL_DATA_V1: StartUsn 0・ReasonMask 8・ReturnOnlyOnClose 12・Timeout 16・BytesToWaitFor 24・
        //   UsnJournalID 32・MinMajorVersion 40・MaxMajorVersion 42（全部で 48 バイト）
        let mut req = [0u8; 48];
        req[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        req[32..40].copy_from_slice(&id.to_le_bytes());
        req[40..42].copy_from_slice(&2u16.to_le_bytes());
        req[42..44].copy_from_slice(&2u16.to_le_bytes());
        let mut buf = vec![0u8; 1 << 16];
        let mut dirs = HashSet::new();
        let mut at = from;
        while at < next {
            req[0..8].copy_from_slice(&at.to_le_bytes());
            let mut got = 0u32;
            let ok = unsafe { DeviceIoControl(h.0, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, req.as_ptr(), req.len() as u32, buf.as_mut_ptr(), buf.len() as u32, &mut got, std::ptr::null_mut()) };
            if ok == 0 || got < 8 {
                return None;
            }
            let got = got as usize;
            let after = i64::from_le_bytes(buf[0..8].try_into().unwrap());
            // USN_RECORD_V2: RecordLength 0・MajorVersion 4・ParentFileReferenceNumber 16
            let mut off = 8;
            while off + 24 <= got {
                let len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
                if len == 0 || off + len > got {
                    break;
                }
                if u16::from_le_bytes(buf[off + 4..off + 6].try_into().unwrap()) == 2 {
                    dirs.insert(u64::from_le_bytes(buf[off + 16..off + 24].try_into().unwrap()) & 0xFFFF_FFFF_FFFF);
                    if dirs.len() > max {
                        return None;
                    }
                }
                off += len;
            }
            if after <= at {
                break;
            }
            at = after;
        }
        Some((dirs, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("neonote_scancache_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn paths(v: &[Entry]) -> Vec<(String, u64)> {
        v.iter().map(|e| (e.path.clone(), e.size)).collect()
    }

    #[test]
    fn saves_and_loads_and_rejects_broken_files() {
        let root = tmp("root");
        let store = tmp("store");
        let v: Vec<Entry> = (0..MIN_ENTRIES + 5).map(|i| Entry { path: format!("d{}/ファイル{i:06}", i % 7), is_dir: false, size: i as u64, packed: Some(4096) }).collect();
        let mut v = v;
        v.sort_by(|a, b| a.path.cmp(&b.path));
        let c = Cached { list: List::from_vec(v.clone()), dir_ids: vec![(String::new(), 1), ("d0/".into(), 2)], journal: Some((7, 12345)) };
        save_in(&store, &root, &c).unwrap();
        let f = file_for(&store, &root);
        let back = read_cache(&mut std::fs::File::open(&f).unwrap(), &root).unwrap();
        assert_eq!(back.list.to_vec(), v);
        assert_eq!(back.dir_ids, c.dir_ids);
        assert_eq!(back.journal, Some((7, 12345)));
        // 別の根・壊れた中身は読まない
        assert!(read_cache(&mut std::fs::File::open(&f).unwrap(), &root.join("x")).is_none());
        let mut bytes = std::fs::read(&f).unwrap();
        let n = bytes.len();
        bytes[n / 2] ^= 0xFF;
        bytes[n / 3] ^= 0x80;
        let _ = read_cache(&mut bytes.as_slice(), &root); // 落ちないこと（None でも、運良く読めても良い）
        assert!(read_cache(&mut &bytes[..n / 2], &root).is_none());
        // 小さな一覧は保存しない（前の物も消す）
        save_in(&store, &root, &Cached { list: List::from_vec(v[..10].to_vec()), dir_ids: vec![], journal: None }).unwrap();
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&store);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_recreated_with_the_same_name_loses_its_old_contents() {
        let root = tmp("recreate");
        let w = |p: &str| {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        };
        w("a/d/old.txt");
        // 消す前の ID が使い回されないよう、別のフォルダを残しておく
        w("a/keep/k.txt");
        let before = archive::scan_dir(&root, false).unwrap();
        std::fs::rename(root.join("a/d"), root.join("moved")).unwrap();
        w("a/d/new.txt");
        let after = archive::scan_dir(&root, false).unwrap();
        let r = refresh_dirs(&root, &List::from_vec(before.entries.clone()), &before.dir_ids, &["a/".to_string()], false);
        let got = paths(&r.entries);
        assert!(!got.iter().any(|p| p.0.ends_with("old.txt")), "{got:?}");
        assert!(got.iter().any(|p| p.0.ends_with("new.txt")), "{got:?}");
        let want: Vec<_> = paths(&after.entries).into_iter().filter(|p| !p.0.starts_with("moved")).collect();
        assert_eq!(got, want);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refreshing_changed_folders_matches_a_new_scan() {
        let root = tmp("refresh");
        let w = |p: &str, n: usize| {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, vec![b'x'; n]).unwrap();
        };
        w("a/keep.txt", 10);
        w("a/grow.txt", 10);
        w("a/gone.txt", 10);
        w("a/old_dir/x/y.txt", 5);
        w("b/untouched.txt", 3);
        let before = archive::scan_dir(&root, false).unwrap();
        // 変える: 大きさが変わる・消える・フォルダごと消える・新しいフォルダ（中に入れ子）・新しいファイル
        w("a/grow.txt", 999);
        std::fs::remove_file(root.join("a/gone.txt")).unwrap();
        std::fs::remove_dir_all(root.join("a/old_dir")).unwrap();
        w("a/new_dir/deep/z.txt", 7);
        w("a/new.txt", 1);
        let after = archive::scan_dir(&root, false).unwrap();
        // 変わったのは a/ の直下だけ（変更ジャーナルならそう言う）
        let r = refresh_dirs(&root, &List::from_vec(before.entries.clone()), &before.dir_ids, &["a/".to_string()], false);
        assert_eq!(paths(&r.entries), paths(&after.entries));
        assert_eq!(r.dir_ids.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), after.dir_ids.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
        // ID から相対パスへ
        let a_id = before.dir_ids.iter().find(|(p, _)| p == "a/").unwrap().1;
        assert_eq!(dirs_for_ids(&before.dir_ids, &[a_id, 999_999_999].into_iter().collect()), vec!["a/".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
