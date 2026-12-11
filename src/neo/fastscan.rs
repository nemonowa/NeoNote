// フォルダの走査の下回り: フォルダ 1 つの中身を速く読む・ディスクがシークするか（HDD か）を調べる・走査のスレッドの優先度。
// GUI なし・依存の追加なし（Windows の関数は kernel32 を直接呼ぶ）。
//
// Windows: フォルダを開き、`GetFileInformationByHandleEx(FileIdBothDirectoryInfo)` で 64 KiB ずつまとめて読む。
//   1 回の呼び出しで、名前・大きさ・ディスク上の大きさ・属性・ファイルの ID（変更ジャーナルが項目を指す番号）が取れる。
//   `std::fs::read_dir`（FindFirstFileW を 1 件ずつ）より呼び出しが少なく、短い名前（8.3）も作らせない。
//   この読み方ができないファイルシステム（一部のネットワーク・FAT）では、`read_dir` に戻る。
// ほか: `read_dir`。ID は inode、ディスク上の大きさはブロック数から。
// HDD（シークのあるディスク）では、走査を 1 本のスレッド・低い優先度にする。何本も同時に読むとヘッドが行き来して遅くうるさい
// （rustyfiles の nameindex と同じ判断）。
use std::path::Path;

/// フォルダの中の 1 項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub dir: bool,
    /// 実際の大きさ（フォルダは 0）。
    pub size: u64,
    /// ディスク上の大きさ（クラスタ単位に切り上げた、割り当てられた大きさ。圧縮・スパースなら小さい）。
    pub alloc: u64,
    /// ファイルの ID（NTFS のファイル参照番号の下 48 ビット・inode）。分からなければ 0。
    pub id: u64,
}

/// フォルダ `dir` の中を `out` へ足す。シンボリックリンク・ジャンクションと、名前を UTF-8 にできない項目は入れない。
/// 戻り値は飛ばした項目の数。フォルダを読めなければ Err。
pub fn list_one(dir: &Path, out: &mut Vec<Item>) -> Result<usize, ()> {
    #[cfg(target_os = "windows")]
    {
        match win::list_one(dir, out) {
            Ok(n) => return Ok(n),
            Err(win::Fallback::Unreadable) => return Err(()),
            Err(win::Fallback::Unsupported) => {} // この読み方ができないファイルシステム: read_dir へ
        }
    }
    list_std(dir, out)
}

/// `std::fs::read_dir` で読む（Windows で特別な読み方ができない時と、Windows 以外）。
fn list_std(dir: &Path, out: &mut Vec<Item>) -> Result<usize, ()> {
    let rd = std::fs::read_dir(dir).map_err(|_| ())?;
    let mut skipped = 0;
    for ent in rd {
        let Ok(ent) = ent else {
            skipped += 1;
            continue;
        };
        let Ok(ft) = ent.file_type() else {
            skipped += 1;
            continue;
        };
        if ft.is_symlink() || (!ft.is_dir() && !ft.is_file()) {
            continue;
        }
        let Ok(name) = ent.file_name().into_string() else {
            skipped += 1; // 名前を正しく書き戻せないので一覧に入れない
            continue;
        };
        if ft.is_dir() && is_virtual_mount(dir, &name) {
            continue;
        }
        let (size, alloc, id) = if ft.is_dir() {
            (0, 0, ino(&ent))
        } else {
            match ent.metadata() {
                Ok(m) => (m.len(), blocks(&m).unwrap_or(m.len()), ino(&ent)),
                Err(_) => (0, 0, 0),
            }
        };
        out.push(Item { name, dir: ft.is_dir(), size, alloc, id });
    }
    Ok(skipped)
}

/// Linux の `/proc` `/sys` `/dev` `/run`（中身が実際のファイルでない仮想のファイルシステム）か。
/// `/` を走査したときに入ると、`/proc/kcore` のような巨大に見えるファイルや、終わらない木を数えてしまう。
/// 別のファイルシステムが載っている（装置の番号が `/` と違う）時だけ飛ばす。
#[cfg(target_os = "linux")]
fn is_virtual_mount(dir: &Path, name: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    if dir != Path::new("/") || !matches!(name, "proc" | "sys" | "dev" | "run") {
        return false;
    }
    match (std::fs::metadata(dir), std::fs::metadata(dir.join(name))) {
        (Ok(a), Ok(b)) => a.dev() != b.dev(),
        _ => false,
    }
}
#[cfg(not(target_os = "linux"))]
fn is_virtual_mount(_: &Path, _: &str) -> bool {
    false
}

#[cfg(unix)]
fn ino(e: &std::fs::DirEntry) -> u64 {
    use std::os::unix::fs::DirEntryExt;
    e.ino()
}
#[cfg(not(unix))]
fn ino(_: &std::fs::DirEntry) -> u64 {
    0
}
#[cfg(unix)]
fn blocks(m: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(m.blocks() * 512)
}
#[cfg(not(unix))]
fn blocks(_: &std::fs::Metadata) -> Option<u64> {
    None
}

/// フォルダそのものの ID（走査の根の ID。変更ジャーナルの突き合わせに使う）。
pub fn dir_id(dir: &Path) -> u64 {
    #[cfg(target_os = "windows")]
    {
        win::dir_id(dir)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(dir).map(|m| m.ino()).unwrap_or(0)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = dir;
        0
    }
}

/// `p` のあるディスクがシークするか（HDD なら true・SSD なら false・分からなければ None）。
pub fn seek_penalty(p: &Path) -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        win::seek_penalty(p)
    }
    #[cfg(target_os = "linux")]
    {
        // /sys/dev/block/MAJ:MIN/queue/rotational（パーティションなら、その上のディスクの物）
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::metadata(p).ok()?.dev();
        let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
        let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
        let base = std::path::PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
        for q in [base.join("queue/rotational"), base.join("../queue/rotational")] {
            if let Ok(s) = std::fs::read_to_string(&q) {
                return Some(s.trim() == "1");
            }
        }
        None
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = p;
        None
    }
}

/// 走査のスレッドの優先度を下げる（画面の操作をいつも先に）。HDD ならディスクの読み出しも後回しにする（Windows の背景モード）。
pub fn lower_priority(spinning: bool) {
    #[cfg(target_os = "windows")]
    win::lower_priority(spinning);
    #[cfg(not(target_os = "windows"))]
    let _ = spinning;
}

#[cfg(target_os = "windows")]
mod win {
    use super::Item;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    type Handle = isize;
    const INVALID_HANDLE: Handle = -1;
    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ID_BOTH_DIRECTORY_INFO: u32 = 10;
    const FILE_ID_BOTH_DIRECTORY_RESTART_INFO: u32 = 11;
    const ERROR_NO_MORE_FILES: u32 = 18;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_NOT_SUPPORTED: u32 = 50;
    const ERROR_INVALID_FUNCTION: u32 = 1;
    const ATTR_DIRECTORY: u32 = 0x10;
    const ATTR_REPARSE: u32 = 0x400;
    const TAG_SYMLINK: u32 = 0xA000_000C;
    const TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
    const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

    #[repr(C)]
    struct ByHandleInfo {
        attributes: u32,
        // FILETIME は 4 バイト境界の 2 つ組（u64 にすると後ろがずれる）
        creation: [u32; 2],
        access: [u32; 2],
        write: [u32; 2],
        serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const u8, disp: u32, flags: u32, template: Handle) -> Handle;
        fn CloseHandle(h: Handle) -> i32;
        fn GetFileInformationByHandleEx(h: Handle, class: u32, buf: *mut u8, size: u32) -> i32;
        fn GetFileInformationByHandle(h: Handle, info: *mut ByHandleInfo) -> i32;
        fn GetLastError() -> u32;
        fn DeviceIoControl(h: Handle, code: u32, inb: *const u8, insize: u32, outb: *mut u8, outsize: u32, ret: *mut u32, ov: *mut u8) -> i32;
        fn GetVolumePathNameW(path: *const u16, out: *mut u16, len: u32) -> i32;
        fn GetCurrentThread() -> Handle;
        fn SetThreadPriority(h: Handle, prio: i32) -> i32;
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub enum Fallback {
        Unreadable,
        Unsupported,
    }

    struct Closer(Handle);
    impl Drop for Closer {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open_dir(dir: &Path, access: u32) -> Option<Closer> {
        let w = wide(dir);
        let h = unsafe { CreateFileW(w.as_ptr(), access, FILE_SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, 0) };
        (h != INVALID_HANDLE && h != 0).then_some(Closer(h))
    }

    fn rd32(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }
    fn rd64(b: &[u8], i: usize) -> u64 {
        u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
    }

    pub fn list_one(dir: &Path, out: &mut Vec<Item>) -> Result<usize, Fallback> {
        let h = open_dir(dir, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES).ok_or(Fallback::Unreadable)?;
        // 8 バイト境界にそろえた 64 KiB（FILE_ID_BOTH_DIR_INFO の中の 64 ビットの値のため）
        let mut words = vec![0u64; 8192];
        let mut skipped = 0;
        let mut first = true;
        loop {
            let class = if first { FILE_ID_BOTH_DIRECTORY_RESTART_INFO } else { FILE_ID_BOTH_DIRECTORY_INFO };
            let ok = unsafe { GetFileInformationByHandleEx(h.0, class, words.as_mut_ptr() as *mut u8, (words.len() * 8) as u32) };
            if ok == 0 {
                let e = unsafe { GetLastError() };
                if e == ERROR_NO_MORE_FILES {
                    return Ok(skipped);
                }
                if first && matches!(e, ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION) {
                    return Err(Fallback::Unsupported);
                }
                // 途中で読めなくなった: それまでの分は使うが、残りを読めなかったことを「飛ばした」に数える（黙って打ち切らない）
                return if first { Err(Fallback::Unreadable) } else { Ok(skipped + 1) };
            }
            first = false;
            let b: &[u8] = unsafe { std::slice::from_raw_parts(words.as_ptr() as *const u8, words.len() * 8) };
            let mut at = 0usize;
            loop {
                // FILE_ID_BOTH_DIR_INFO: 次の位置 0・大きさ 40・割り当て 48・属性 56・名前の長さ 60・EaSize（リンクの種類）64・ID 96・名前 104
                if at + 104 > b.len() {
                    break;
                }
                let next = rd32(b, at) as usize;
                let name_len = rd32(b, at + 60) as usize;
                if at + 104 + name_len > b.len() {
                    break;
                }
                let attrs = rd32(b, at + 56);
                let units: Vec<u16> = b[at + 104..at + 104 + name_len].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
                let is_dot = units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16];
                let link = attrs & ATTR_REPARSE != 0 && matches!(rd32(b, at + 64), TAG_SYMLINK | TAG_MOUNT_POINT);
                if !is_dot && !link {
                    match String::from_utf16(&units) {
                        Ok(name) => {
                            let dir = attrs & ATTR_DIRECTORY != 0;
                            let (size, alloc) = if dir { (0, 0) } else { (rd64(b, at + 40), rd64(b, at + 48)) };
                            out.push(Item { name, dir, size, alloc, id: rd64(b, at + 96) & 0xFFFF_FFFF_FFFF });
                        }
                        Err(_) => skipped += 1,
                    }
                }
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
    }

    pub fn dir_id(dir: &Path) -> u64 {
        let Some(h) = open_dir(dir, FILE_READ_ATTRIBUTES) else { return 0 };
        let mut info: ByHandleInfo = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(h.0, &mut info) } == 0 {
            return 0;
        }
        (((info.index_high as u64) << 32) | info.index_low as u64) & 0xFFFF_FFFF_FFFF
    }

    pub fn seek_penalty(p: &Path) -> Option<bool> {
        // `p` のあるボリュームの根（C:\）→ \\.\C:
        let w = wide(p);
        let mut root = vec![0u16; 1024];
        if unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
            return None;
        }
        let root = String::from_utf16_lossy(&root[..root.iter().position(|&c| c == 0).unwrap_or(0)]);
        let letter = root.strip_prefix(r"\\?\").unwrap_or(&root);
        let b = letter.as_bytes();
        if b.len() < 2 || b[1] != b':' {
            return None; // ネットワーク・マウントしたフォルダは分からない
        }
        let dev: Vec<u16> = format!(r"\\.\{}:", b[0] as char).encode_utf16().chain(Some(0)).collect();
        let h = unsafe { CreateFileW(dev.as_ptr(), 0, FILE_SHARE_ALL, std::ptr::null(), OPEN_EXISTING, 0, 0) };
        if h == INVALID_HANDLE || h == 0 {
            return None;
        }
        let h = Closer(h);
        // STORAGE_PROPERTY_QUERY { PropertyId, QueryType = 0, AdditionalParameters[1] } → DEVICE_SEEK_PENALTY_DESCRIPTOR { Version, Size, IncursSeekPenalty }
        let mut q = [0u8; 12];
        q[0..4].copy_from_slice(&STORAGE_DEVICE_SEEK_PENALTY_PROPERTY.to_le_bytes());
        let mut d = [0u8; 12];
        let mut got = 0u32;
        let ok = unsafe { DeviceIoControl(h.0, IOCTL_STORAGE_QUERY_PROPERTY, q.as_ptr(), q.len() as u32, d.as_mut_ptr(), d.len() as u32, &mut got, std::ptr::null_mut()) };
        (ok != 0 && got >= 9).then(|| d[8] != 0)
    }

    pub fn lower_priority(spinning: bool) {
        unsafe { SetThreadPriority(GetCurrentThread(), if spinning { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_PRIORITY_BELOW_NORMAL }) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_root_listing_leaves_out_proc_when_it_is_its_own_mount() {
        assert!(!is_virtual_mount(Path::new("/tmp"), "proc"));
        if is_virtual_mount(Path::new("/"), "proc") {
            let mut out = Vec::new();
            list_one(Path::new("/"), &mut out).unwrap();
            assert!(!out.iter().any(|i| i.name == "proc"));
        }
    }

    #[test]
    fn lists_a_folder_with_ids_and_sizes() {
        let dir = std::env::temp_dir().join(format!("neonote_fastscan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), vec![b'x'; 5000]).unwrap();
        std::fs::write(dir.join("日本語.txt"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("a.txt"), dir.join("link")).unwrap();
        let mut v = Vec::new();
        assert_eq!(list_one(&dir, &mut v), Ok(0));
        v.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<&str> = v.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "sub", "日本語.txt"]); // リンクは出さない
        assert_eq!((v[0].size, v[0].dir), (5000, false));
        assert!(v[0].alloc >= 4096 || cfg!(not(unix)));
        assert!(v[1].dir && v[1].size == 0);
        assert!(v.iter().all(|i| i.id != 0) || cfg!(not(unix)));
        assert_ne!(dir_id(&dir), 0);
        assert!(list_one(&dir.join("missing"), &mut v).is_err());
        let _ = seek_penalty(&dir); // 環境により None もある
        let _ = std::fs::remove_dir_all(&dir);
    }
}
