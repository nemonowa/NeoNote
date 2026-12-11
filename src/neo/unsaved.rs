// 未保存の変更の控え（GUI なし）。終了したときと、ときどき（app.rs の UNSAVED_SECS ごと）に、
// 未保存のタブの本文を設定フォルダの `unsaved/` へ書き、次に引数なしで起動したときに戻す（メモ帳の「続きから」）。
//
// 形式: `unsaved/index.txt` に 1 行 1 タブで `番号<TAB>元のファイルのパス`（名前の無いタブは空）、
//       続けて `<TAB>文字コード<TAB>BOM(0/1)<TAB>CRLF(0/1)`（無い行は、開いたときの自動判定に任せる）、
//       本文は `unsaved/<番号>.txt`（UTF-8）。書くたびに目次を書き直し、前から変わっていない本文はそのまま使い、
//       使わなくなった本文のファイルは消す。
// 読めない行・本文の無い行は飛ばす（控えが壊れていても、起動は止めない）。
use crate::neo::encoding::Encoding;
use std::{
    io,
    path::{Path, PathBuf},
};

pub const DIR_NAME: &str = "unsaved";
const INDEX: &str = "index.txt";
/// 控える本文の上限（バイト）。これより大きいタブは控えない。
pub const MAX_TEXT: usize = 20 * 1024 * 1024;
/// 控えるタブの数の上限。
pub const MAX_ENTRIES: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 元のファイル（名前の無いタブは None）。
    pub path: Option<PathBuf>,
    pub text: String,
    /// 保存に使う文字コード・BOM・改行（手で選んだものを、戻したときに自動判定で失わないように）。
    pub format: Option<Format>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub encoding: Encoding,
    pub bom: bool,
    pub crlf: bool,
}

fn encoding_from_label(s: &str) -> Option<Encoding> {
    [Encoding::Utf8, Encoding::Windows31J, Encoding::EucJp, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Iso8859_1, Encoding::UsAscii].into_iter().find(|e| e.label() == s)
}

/// 控えを書き直す。`entries` が空なら、控えを消す。戻り値は控えたタブの数（先頭から。MAX_ENTRIES を超えた分は控えない）。
/// 本文は書くたびに新しい名前で書き、目次を書き換えてから古い本文を消す。途中で落ちても、古い目次が新しい本文を指すことはない。
#[cfg(test)]
pub fn save(config_dir: &Path, entries: &[Entry]) -> io::Result<usize> {
    save_reusing(config_dir, entries, &[]).map(|stems| stems.len())
}

/// `save` と同じ。ただし `reuse[i]` に前回の本文の名前（`save_reusing` の戻り値）があれば、その本文は書き直さずに使う
/// （その時の `entries[i].text` は見ない）。戻り値は控えた本文の名前（先頭から）。
/// 使うはずの本文のファイルが無くなっていれば NotFound を返す（呼び出し側は、全部の本文を渡して書き直す）。
pub fn save_reusing(config_dir: &Path, entries: &[Entry], reuse: &[Option<String>]) -> io::Result<Vec<String>> {
    let dir = config_dir.join(DIR_NAME);
    if entries.is_empty() {
        clear(config_dir)?;
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(&dir)?;
    let generation = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut index = String::new();
    let mut keep = vec![INDEX.to_string()];
    let mut stems = Vec::new();
    for (i, e) in entries.iter().take(MAX_ENTRIES).enumerate() {
        // 1 行に書けないパス（タブ・改行を含む、UTF-8 でない）は、本文だけを名前の無いタブとして控える（本文は失わない）
        let path = match &e.path {
            Some(p) => match p.to_str() {
                Some(s) if !s.contains(['\t', '\n', '\r']) => s.to_string(),
                _ => String::new(),
            },
            None => String::new(),
        };
        let stem = match reuse.get(i).cloned().flatten() {
            Some(old) if !old.contains(['/', '\\', '\t', '\n']) => {
                if !dir.join(format!("{old}.txt")).is_file() {
                    return Err(io::Error::new(io::ErrorKind::NotFound, format!("{old}.txt")));
                }
                old
            }
            _ => {
                let stem = format!("{generation:x}-{i}");
                write_atomic(&dir.join(format!("{stem}.txt")), e.text.as_bytes())?;
                stem
            }
        };
        keep.push(format!("{stem}.txt"));
        let fmt = e.format.map(|f| format!("\t{}\t{}\t{}", f.encoding.label(), u8::from(f.bom), u8::from(f.crlf))).unwrap_or_default();
        index.push_str(&format!("{stem}\t{path}{fmt}\n"));
        stems.push(stem);
    }
    write_atomic(&dir.join(INDEX), index.as_bytes())?;
    // 前に書いた分の、使わなくなった本文を消す
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for f in rd.flatten() {
            let n = f.file_name().to_string_lossy().to_string();
            if !keep.contains(&n) && (n.ends_with(".txt") || n.ends_with(".tmp")) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    Ok(stems)
}

/// 控えを読む。無い・読めないときは空。
pub fn load(config_dir: &Path) -> Vec<Entry> {
    let dir = config_dir.join(DIR_NAME);
    let Ok(index) = std::fs::read_to_string(dir.join(INDEX)) else { return Vec::new() };
    let mut out = Vec::new();
    for line in index.lines().take(MAX_ENTRIES) {
        let mut fields = line.split('\t');
        let (Some(n), Some(path)) = (fields.next(), fields.next()) else { continue };
        let format = match (fields.next().and_then(encoding_from_label), fields.next(), fields.next()) {
            (Some(encoding), Some(bom), Some(crlf)) => Some(Format { encoding, bom: bom == "1", crlf: crlf == "1" }),
            _ => None,
        };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            continue;
        }
        let Ok(bytes) = std::fs::read(dir.join(format!("{n}.txt"))) else { continue };
        if bytes.len() > MAX_TEXT {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        out.push(Entry { path: (!path.is_empty()).then(|| PathBuf::from(path)), text, format });
    }
    out
}

/// 控えを消す（無ければ何もしない）。
pub fn clear(config_dir: &Path) -> io::Result<()> {
    let dir = config_dir.join(DIR_NAME);
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::neo::document::write_atomic(path, bytes)
}

#[cfg(test)]
mod reuse_tests {
    use super::*;

    #[test]
    fn unchanged_bodies_are_reused_and_a_missing_one_is_an_error() {
        let d = std::env::temp_dir().join(format!("neonote-unsaved-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let a = Entry { path: None, text: "first".into(), format: None };
        let b = Entry { path: None, text: "second".into(), format: None };
        let stems = save_reusing(&d, &[a.clone(), b.clone()], &[]).unwrap();
        // 1 つ目は本文を渡さずに前の本文を使い、2 つ目は書き直す
        let b2 = Entry { text: "second v2".into(), ..b };
        let blank = Entry { text: String::new(), ..a.clone() };
        let stems2 = save_reusing(&d, &[blank.clone(), b2.clone()], &[Some(stems[0].clone()), None]).unwrap();
        assert_eq!(stems2[0], stems[0]);
        assert_eq!(load(&d), vec![a, b2]);
        // 使うはずの本文が消えていたらエラー（空の本文で上書きしない）
        std::fs::remove_file(d.join(DIR_NAME).join(format!("{}.txt", stems2[0]))).unwrap();
        assert_eq!(save_reusing(&d, &[blank], &[Some(stems2[0].clone())]).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_round_trips_and_old_index_still_loads() {
        let d = temp("fmt");
        let a = Entry { path: Some(PathBuf::from("/a/sjis.txt")), text: "x".into(), format: Some(Format { encoding: Encoding::Windows31J, bom: false, crlf: true }) };
        let b = Entry { path: None, text: "y".into(), format: Some(Format { encoding: Encoding::Utf8, bom: true, crlf: false }) };
        save(&d, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(load(&d), vec![a, b]);
        // 前の形式（番号とパスだけ）の目次も読める
        let dir = d.join(DIR_NAME);
        std::fs::write(dir.join("old-0.txt"), "z").unwrap();
        std::fs::write(dir.join(INDEX), "old-0\t/a/c.txt\n").unwrap();
        assert_eq!(load(&d), vec![Entry { path: Some(PathBuf::from("/a/c.txt")), text: "z".into(), format: None }]);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("neonote-unsaved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn round_trip_and_shrink() {
        let d = temp("rt");
        let a = Entry { path: Some(PathBuf::from("/a/b.txt")), text: "あいう\n".into(), format: None };
        let b = Entry { path: None, text: "memo".into(), format: None };
        save(&d, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(load(&d), vec![a.clone(), b]);
        // 減ったら、使わなくなった本文は消える
        save(&d, std::slice::from_ref(&a)).unwrap();
        assert_eq!(load(&d), vec![a]);
        assert!(!d.join(DIR_NAME).join("1.txt").exists());
        // 空なら控えごと消える
        save(&d, &[]).unwrap();
        assert!(!d.join(DIR_NAME).exists());
        assert!(load(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unwritable_path_keeps_text_and_count_is_returned() {
        let d = temp("tabpath");
        let a = Entry { path: Some(PathBuf::from("/a\tb.txt")), text: "keep".into(), format: None };
        assert_eq!(save(&d, std::slice::from_ref(&a)).unwrap(), 1);
        assert_eq!(load(&d), vec![Entry { path: None, text: "keep".into(), format: None }]);
        let many: Vec<Entry> = (0..MAX_ENTRIES + 3).map(|i| Entry { path: None, text: i.to_string(), format: None }).collect();
        assert_eq!(save(&d, &many).unwrap(), MAX_ENTRIES);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn broken_index_is_skipped() {
        let d = temp("broken");
        let u = d.join(DIR_NAME);
        std::fs::create_dir_all(&u).unwrap();
        std::fs::write(u.join(INDEX), "x\t/a\nnope\n0\t\n1\t/missing\n").unwrap();
        std::fs::write(u.join("0.txt"), "ok").unwrap();
        assert_eq!(load(&d), vec![Entry { path: None, text: "ok".into(), format: None }]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
