// ファイルの関連付け（Windows）で、レジストリに書く内容を決める（GUI なし。書くのは `platform::register_types`）。
// 書くのは自分のユーザーの所（HKCU）だけ。どのソフトで開くかは Windows が決めるので、ここでは候補に加えるだけにする。
// ほかに候補の無い種類は、これだけで NeoNote に決まる。候補がほかにある種類は、利用者が Windows の画面で選ぶ。
// アイコンは `ui/typeicon.rs` が、設定フォルダの `filetypes/<拡張子>.ico` に作る。
use std::path::Path;

/// はじめの一覧に並べる種類（日本語の名前・英語の名前・拡張子）。設定ファイルに 1 行ずつ書き、利用者がそこから外す。
const GROUPS: &[(&str, &str, &str)] = &[
    ("文章", "text", "txt md log"),
    ("設定", "settings", "json xml yml yaml toml ini cfg conf properties"),
    ("表", "tables", "csv tsv xlsx xlsm ods db sqlite"),
    ("プログラム", "code", "html htm css js ts py java rs go c h cpp sql sh"),
    ("Minecraft", "Minecraft", "mcfunction mcmeta nbt dat mca schem schematic litematic neo"),
    ("圧縮", "archives", "zip jar tar gz tgz iso img cab"),
    ("文書", "documents", "pdf docx odt pptx odp epub"),
    ("画像", "images", "png jpg jpeg gif bmp webp tif tiff tga dds psd"),
    ("音声", "audio", "mp3 flac wav ogg m4a aac wma opus musicxml"),
    ("動画", "video", "mp4 m4v mov wmv avi mkv webm"),
    ("フォント", "fonts", "ttf otf ttc otc"),
];
/// 設定ファイルの行の名前。後ろに仲間の名前が付く（`assoc.画像=png jpg`）。
const KEY: &str = "assoc.";
/// 動かすためのファイル。開くソフトを替えると困るので、加えない。
const NEVER: &str = "exe com bat cmd ps1 vbs msi scr dll sys lnk url reg cpl hta msc";
/// 「既定のアプリ」の一覧に出す名前。
pub const APP: &str = "NeoNote";

/// HKCU の下に書く 1 つの値。
#[derive(Debug, PartialEq, Eq)]
pub struct Value {
    pub key: String,
    /// 空なら、そのキーの既定の値。
    pub name: String,
    pub data: String,
}

/// 関連付けに使える拡張子にそろえる（小文字。記号や長すぎる物、動かすためのファイルは None）。
pub fn clean(ext: &str) -> Option<String> {
    let e = ext.to_lowercase();
    let ok = !e.is_empty() && e.chars().count() <= 16 && e.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '+'));
    (ok && !NEVER.split_whitespace().any(|n| n == e)).then_some(e)
}

/// 設定ファイルの本文に書かれた、登録する種類。`#` を付けた行は外した物として数えない。
pub fn listed(config: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in config.lines() {
        let Some((_, v)) = line.trim().strip_prefix(KEY).and_then(|r| r.split_once('=')) else { continue };
        for e in v.split(|c: char| c.is_whitespace() || c == ',' || c == '、').filter_map(|w| clean(w.trim_start_matches(['.', '*']))) {
            if !out.contains(&e) {
                out.push(e);
            }
        }
    }
    out
}

/// 前に登録した種類（アイコンの名前で分かる）。
pub fn registered(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| clean(e.file_name().to_str()?.strip_suffix(".ico")?)).collect();
    v.sort();
    v
}

/// 設定ファイルの本文に、種類の一覧を入れる（もうあれば、外してある物も含めてそのまま）。
/// `current` は開いているファイル。はじめの一覧に無い種類なら加える。返すのは本文と、一覧の始まる行（1 始まり）。
pub fn with_list(config: &str, current: Option<&Path>, en: bool) -> (String, usize) {
    let is_row = |l: &str| l.trim_start_matches(['#', ' ', '\t']).starts_with(KEY);
    let mut lines: Vec<String> = config.lines().map(str::to_string).collect();
    if !lines.iter().any(|l| is_row(l)) {
        let note = if en { "# File types (Windows): delete the ones you do not want, or put # before a line, then save to register the rest" } else { "# 関連付け（Windows）: 要らない種類を消すか、行の先頭に # を付けて保存すると、残りをまとめて登録" };
        let mut add = vec![note.to_string()];
        add.extend(GROUPS.iter().map(|(ja, e, exts)| format!("{KEY}{}={exts}", if en { e } else { ja })));
        // 長く続く履歴の行より前に置く
        let history = |l: &String| ["recent", "history", "session", "session_active"].iter().any(|k| l.split_once('=').is_some_and(|(n, _)| n.trim() == *k));
        let at = lines.iter().position(history).unwrap_or(lines.len());
        lines.splice(at..at, add);
    }
    let known = |e: &String| GROUPS.iter().any(|g| g.2.split(' ').any(|x| x == e)) || listed(config).contains(e);
    if let Some(e) = current.and_then(|p| p.extension()).and_then(|e| clean(e.to_str()?)).filter(|e| !known(e)) {
        let head = format!("{KEY}{}=", if en { "added" } else { "追加" });
        match lines.iter_mut().find(|l| l.trim_start().starts_with(&head)) {
            Some(l) => *l = format!("{} {e}", l.trim_end()),
            None => {
                let at = lines.iter().rposition(|l| is_row(l)).map_or(lines.len(), |i| i + 1);
                lines.insert(at, format!("{head}{e}"));
            }
        }
    }
    let first = lines.iter().position(|l| is_row(l)).unwrap_or(0) + 1;
    (lines.join("\n") + "\n", first)
}

/// HKCU の下から消す物。
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    /// キーを中身ごと。
    Key(String),
    /// 1 つの値だけ（キーと名前）。
    Value(String, String),
}

/// その種類の NeoNote の印（ProgID）。
pub fn id_of(ext: &str) -> String {
    format!("{APP}.{ext}")
}

/// 外した種類の登録を消すための一覧。NeoNote が書いた物だけを消す。
pub fn removals(dropped: &[String], none_left: bool) -> Vec<Removal> {
    let caps = format!(r"Software\{APP}\Capabilities");
    let mut out = Vec::new();
    for e in dropped {
        out.push(Removal::Value(format!(r"Software\Classes\.{e}\OpenWithProgids"), id_of(e)));
        out.push(Removal::Value(format!(r"{caps}\FileAssociations"), format!(".{e}")));
        out.push(Removal::Key(format!(r"Software\Classes\{}", id_of(e))));
    }
    if none_left {
        out.push(Removal::Value(r"Software\RegisteredApplications".into(), APP.into()));
        out.push(Removal::Key(caps));
        out.push(Removal::Key(r"Software\Classes\Applications\neonote.exe\DefaultIcon".into()));
    }
    out
}

/// `exe` を関連付けの候補にするための値の一覧。`icon` は拡張子（None は種類の無い物）のアイコンの場所。
pub fn values(exe: &str, types: &[String], icon: &dyn Fn(Option<&str>) -> String, en: bool) -> Vec<Value> {
    let mut out = Vec::new();
    let mut put = |key: String, name: &str, data: String| out.push(Value { key, name: name.to_string(), data });
    let classes = r"Software\Classes";
    let caps = format!(r"Software\{APP}\Capabilities");
    let command = format!("\"{exe}\" \"%1\"");
    let icon = |ext: Option<&str>| format!("\"{}\"", icon(ext));
    // 「プログラムから開く」で exe を直接選んであるファイル
    let app = format!(r"{classes}\Applications\neonote.exe");
    put(format!(r"{app}\DefaultIcon"), "", icon(None));
    put(format!(r"{app}\shell\open\command"), "", command.clone());
    for ext in types {
        let id = id_of(ext);
        let upper = ext.to_uppercase();
        put(format!(r"{classes}\{id}"), "", if en { format!("{upper} File") } else { format!("{upper} ファイル") });
        put(format!(r"{classes}\{id}\DefaultIcon"), "", icon(Some(ext)));
        put(format!(r"{classes}\{id}\shell\open\command"), "", command.clone());
        put(format!(r"{classes}\.{ext}\OpenWithProgids"), &id, String::new());
        put(format!(r"{caps}\FileAssociations"), &format!(".{ext}"), id);
    }
    put(caps.clone(), "ApplicationName", APP.into());
    put(caps.clone(), "ApplicationDescription", if en { "Text and data editor" } else { "文字とデータの編集" }.into());
    put(r"Software\RegisteredApplications".into(), APP, caps);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_extension_can_be_added_but_not_programs() {
        assert_eq!(clean("NEO").as_deref(), Some("neo"));
        assert_eq!(clean("歌詞").as_deref(), Some("歌詞"));
        for bad in ["", "exe", "LNK", "a b", r"a\b", "abcdefghijklmnopq"] {
            assert_eq!(clean(bad), None, "{bad}");
        }
        assert!(GROUPS.iter().flat_map(|g| g.2.split(' ')).all(|t| clean(t).as_deref() == Some(t)));
    }

    #[test]
    fn list_goes_into_the_config_and_keeps_what_was_removed() {
        let (t, line) = with_list("wrap=true\nrecent=a\nhistory=b\n", None, false);
        assert!(t.starts_with("wrap=true\n# 関連付け"));
        assert!(t.ends_with("\nrecent=a\nhistory=b\n"));
        assert!(t.lines().nth(line - 1).unwrap().starts_with("assoc.文章=txt md"));
        assert!(listed(&t).len() > 80);
        // 外した物は、もう一度押しても戻らない（開いているファイルが、はじめの一覧の種類でも）
        let cut = t.replace("txt md log", "txt, .MD").replace("assoc.画像", "# assoc.画像");
        assert_eq!(with_list(&cut, Some(Path::new("a.png")), false).0, cut);
        let l = listed(&cut);
        assert_eq!(l[..2], ["txt", "md"]);
        assert!(!l.iter().any(|e| e == "png" || e == "log"));
    }

    #[test]
    fn open_file_adds_its_type_once() {
        let (t, _) = with_list("assoc.文章=txt\nrecent=a\n", Some(Path::new("x.BBModel")), false);
        assert_eq!(t, "assoc.文章=txt\nassoc.追加=bbmodel\nrecent=a\n");
        assert_eq!(with_list(&t, Some(Path::new("y.bbmodel")), false).0, t);
        assert!(with_list(&t, Some(Path::new("y.ust")), false).0.contains("assoc.追加=bbmodel ust\n"));
        assert_eq!(with_list(&t, Some(Path::new("y.exe")), false).0, t);
    }

    #[test]
    fn config_rewrite_keeps_the_list() {
        let (t, _) = with_list("wrap=true\n", None, false);
        let r = super::super::config::render(&t, &super::super::config::parse(&t));
        assert_eq!(listed(&r), listed(&t));
    }

    #[test]
    fn removals_touch_only_neonote_entries() {
        let r = removals(&["png".into()], false);
        assert_eq!(r.len(), 3);
        assert!(r.contains(&Removal::Value(r"Software\Classes\.png\OpenWithProgids".into(), "NeoNote.png".into())));
        assert!(r.contains(&Removal::Key(r"Software\Classes\NeoNote.png".into())));
        assert!(removals(&[], true).iter().all(|x| !matches!(x, Removal::Key(k) if k == r"Software" || k == r"Software\Classes")));
    }

    #[test]
    fn values_only_add_a_choice_and_never_take_over() {
        let v = values(r"C:\my apps\neonote.exe", &["json".into(), "neo".into()], &|e| format!(r"C:\set\{}.ico", e.unwrap_or("_plain")), false);
        let get = |k: &str, n: &str| v.iter().find(|x| x.key == k && x.name == n).map(|x| x.data.as_str());
        assert_eq!(get(r"Software\Classes\NeoNote.neo\DefaultIcon", ""), Some(r#""C:\set\neo.ico""#));
        assert_eq!(get(r"Software\Classes\NeoNote.json\shell\open\command", ""), Some(r#""C:\my apps\neonote.exe" "%1""#));
        assert_eq!(get(r"Software\NeoNote\Capabilities\FileAssociations", ".json"), Some("NeoNote.json"));
        assert_eq!(get(r"Software\Classes\.neo\OpenWithProgids", "NeoNote.neo"), Some(""));
        // 拡張子そのものの持ち主（ほかのソフトの設定）は書き換えない
        assert!(v.iter().all(|x| !(x.key.starts_with(r"Software\Classes\.") && !x.key.ends_with("OpenWithProgids"))));
    }
}
