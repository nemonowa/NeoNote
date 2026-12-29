// 上書き保存の前の控え（GUI なし）。保存で既存のファイルを置き換える直前に、元のファイルを 1 世代だけ
// `設定フォルダ/backup/<名前>~<パスの印>` へ写す（その起動で最初に上書きするときだけ）。元のフォルダ（データパックやワールド）には何も足さない。
// 設定ファイルの `backup=false` で切れる。大きすぎるファイル（`MAX_BYTES` 超）は控えない。
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
const DIR: &str = "backup";

static DEST: Mutex<Option<PathBuf>> = Mutex::new(None);
/// この起動で控えたファイル。控えるのは、そのファイルを最初に上書きするときだけ（自動保存で何度書いても、
/// NeoNote が触る前の中身が残る）。
static DONE: Mutex<Option<std::collections::HashSet<PathBuf>>> = Mutex::new(None);

/// 起動時に呼ぶ。`dir` は設定フォルダ。`enabled` が false か `dir` が無ければ控えない。
pub fn configure(dir: Option<&Path>, enabled: bool) {
    *DEST.lock().unwrap_or_else(|e| e.into_inner()) = dir.filter(|_| enabled).map(|d| d.join(DIR));
}

/// `target` の控えの置き場所（同じ名前の別のフォルダのファイルとぶつからないよう、フルパスの印を付ける）。
/// 印は FNV-1a の 64 ビット全部。標準の `DefaultHasher` は Rust の版で値が変わりうるので使わない
/// （変わると、同じファイルの控えが別の名前で増えていく）。大文字小文字を区別しない OS では小文字にそろえる。
pub fn path_for(backup_dir: &Path, target: &Path) -> PathBuf {
    let full = target.to_string_lossy();
    let full = if cfg!(any(windows, target_os = "macos")) { full.to_lowercase() } else { full.into_owned() };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in full.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    backup_dir.join(format!("{name}~{h:016x}"))
}

/// 上書きの直前に呼ぶ。控えに失敗しても保存は止めない（控えは安心のためで、保存の条件ではない）。控えた場所を返す。
pub fn before_overwrite(target: &Path) -> Option<PathBuf> {
    let dir = DEST.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let key = target.to_path_buf();
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if !done.get_or_insert_with(Default::default).insert(key) {
        return None;
    }
    drop(done);
    copy_to(&dir, target)
}

/// `target` の控えがあれば、その場所。
pub fn find(target: &Path) -> Option<PathBuf> {
    let dir = DEST.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    Some(path_for(&dir, target)).filter(|p| p.is_file())
}

/// `target` を控えの中身に戻す。今の中身は新しい控えになる（もう一度戻せば、元どおり）。
pub fn restore(target: &Path) -> std::io::Result<()> {
    let dir = DEST.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or(std::io::ErrorKind::NotFound)?;
    swap(&dir, target)?;
    // この起動の次の保存で、入れ替えたばかりの控えを上書きしない
    DONE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(target.to_path_buf());
    Ok(())
}

/// 今の中身を別の名前で書き終えてから元のファイルを替え、最後に控えの名前にする（どこで失敗しても、どちらの中身も残る）。
fn swap(dir: &Path, target: &Path) -> std::io::Result<()> {
    let bak = path_for(dir, target);
    let old = std::fs::read(&bak)?;
    let mut next = bak.clone().into_os_string();
    next.push(".new");
    let next = PathBuf::from(next);
    let had_current = target.exists();
    if had_current {
        std::fs::copy(target, &next)?;
    }
    if let Err(e) = super::document::write_atomic(target, &old) {
        let _ = std::fs::remove_file(&next);
        return Err(e);
    }
    if had_current {
        std::fs::rename(&next, &bak)?;
    }
    Ok(())
}

fn copy_to(dir: &Path, target: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(target).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    let dest = path_for(dir, target);
    std::fs::copy(target, &dest).ok()?;
    Some(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_generation_per_path() {
        let root = std::env::temp_dir().join(format!("neonote_bak_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("x/level.dat"), root.join("y/level.dat"));
        for p in [&a, &b] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        }
        std::fs::write(&a, "a1").unwrap();
        std::fs::write(&b, "b1").unwrap();
        let bak = root.join("bak");
        let pa = copy_to(&bak, &a).unwrap();
        let pb = copy_to(&bak, &b).unwrap();
        assert_ne!(pa, pb); // 同じ名前でも別の控え
        std::fs::write(&a, "a2").unwrap();
        copy_to(&bak, &a).unwrap();
        assert_eq!(std::fs::read_to_string(&pa).unwrap(), "a2"); // 1 世代だけ（上書き）
        assert!(copy_to(&bak, &root.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swapping_restores_the_old_content_and_keeps_the_current_one() {
        let root = std::env::temp_dir().join(format!("neonote_bak_swap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let (f, bak) = (root.join("a.txt"), root.join("bak"));
        assert!(swap(&bak, &f).is_err()); // 控えが無い
        std::fs::write(&f, "old").unwrap();
        let kept = copy_to(&bak, &f).unwrap();
        std::fs::write(&f, "new").unwrap();
        swap(&bak, &f).unwrap();
        assert_eq!((std::fs::read_to_string(&f).unwrap(), std::fs::read_to_string(&kept).unwrap()), ("old".into(), "new".into()));
        swap(&bak, &f).unwrap();
        assert_eq!((std::fs::read_to_string(&f).unwrap(), std::fs::read_to_string(&kept).unwrap()), ("new".into(), "old".into()));
        // 元のファイルが消えていても戻せて、控えはそのまま残る
        std::fs::remove_file(&f).unwrap();
        swap(&bak, &f).unwrap();
        assert_eq!((std::fs::read_to_string(&f).unwrap(), std::fs::read_to_string(&kept).unwrap()), ("old".into(), "old".into()));
        assert_eq!(std::fs::read_dir(&bak).unwrap().count(), 1); // 作業用のファイルを残さない
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_mark_is_stable_and_full_width() {
        // FNV-1a 64 の既知の値（"a" → af63dc4c8601ec8c）。版が変わっても同じ名前になる。
        let p = path_for(Path::new("bak"), Path::new("a"));
        assert_eq!(p, Path::new("bak").join("a~af63dc4c8601ec8c"));
    }
}
