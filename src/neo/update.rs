// 新しい版の確認（GUI なし）。GitHub の「最新のリリース」の JSON から版の名前と配布ページを読み、いまの版と比べる。
// 下書き・プレリリースは GitHub が「最新」に含めないので、公開した版だけが対象になる。

/// GitHub のリポジトリ（所有者/名前）。
pub const REPO: &str = "nemonowa/NeoNote";

/// 最新のリリースを返す API。
pub fn api_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

/// リリースの一覧のページ（確認に失敗したときに開く）。
pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    /// タグの名前（`v2.1.78` など）。
    pub tag: String,
    /// そのリリースのページ。
    pub page: String,
    /// リリースの説明（更新内容）。無ければ空。
    pub notes: String,
    /// リリースのタイトル（GitHub のリリースの名前）。無ければ空。
    pub title: String,
    /// 配布ファイルの URL（このリポジトリのリリースの物だけ）。
    pub assets: Vec<String>,
}

/// API の JSON から、タグと配布ページを読む。リリースが無い・形が違うときは None。
pub fn parse_latest(json: &str) -> Option<Latest> {
    let tag = string_field(json, "tag_name")?;
    // `html_url` は作者などにもあるので、リリース自身のもの（/releases/tag/ を含む）を探す
    let page = all_string_fields(json, "html_url").into_iter().find(|u| u.contains("/releases/tag/")).unwrap_or_else(releases_page);
    let notes = string_field(json, "body").unwrap_or_default();
    // リリースの `name` は、配布ファイルの `name`（"assets" の中）より前にある。null のときに配布ファイルの名前を拾わないよう、"assets" より前だけを見る
    let head = json.find("\"assets\"").map_or(json, |p| &json[..p]);
    let title = string_field(head, "name").unwrap_or_default().trim().to_string();
    // 落とすのは、このリポジトリのリリースの配布ファイルだけ（ほかの場所の URL は使わない）
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    let assets = all_string_fields(json, "browser_download_url").into_iter().filter(|u| u.starts_with(&prefix)).collect();
    Some(Latest { tag, page, notes, title, assets })
}

/// この OS で、落として入れ替えられる配布ファイル（いまは Windows の exe だけ。macOS・Linux は zip なので配布ページを開く）。
pub fn asset_to_install(l: &Latest) -> Option<&str> {
    if !cfg!(windows) {
        return None;
    }
    l.assets.iter().map(String::as_str).find(|u| u.ends_with("-windows-x64.exe"))
}

/// 入れ替えた後に残す、前の版の exe（次に起動した時に消す）。
pub fn old_exe_path(exe: &std::path::Path) -> std::path::PathBuf {
    exe.with_extension("exe.old")
}

/// 落としている途中の新しい版の exe。
pub fn new_exe_path(exe: &std::path::Path) -> std::path::PathBuf {
    exe.with_extension("exe.new")
}

/// 知らせのタブの中の、押せる文字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// 落として入れ替え、起動し直す。
    Update,
    /// このタブを閉じる（後で、と同じ）。
    NotNow,
}

fn link_label(link: Link, en: bool) -> &'static str {
    match (link, en) {
        (Link::Update, false) => "更新する",
        (Link::Update, true) => "Update now",
        (Link::NotNow, false) => "更新しない",
        (Link::NotNow, true) => "Not now",
    }
}

/// 知らせのタブの文の中で、押せる文字の場所（バイトの範囲）。見出しの次の行だけを見る（本文の同じ言葉は押せない）。
pub fn links(text: &str, en: bool) -> Vec<(usize, usize, Link)> {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else { return Vec::new() };
    let start = first.len();
    let Some(line) = lines.next() else { return Vec::new() };
    let mut out = Vec::new();
    for link in [Link::Update, Link::NotNow] {
        // 「更新する」と「更新しない」は互いを含まないので、そのまま探してよい
        let label = link_label(link, en);
        if let Some(p) = line.find(label) {
            out.push((start + p, start + p + label.len(), link));
        }
    }
    out
}

fn string_field(json: &str, key: &str) -> Option<String> {
    all_string_fields(json, key).into_iter().next()
}

fn hex4(chars: &mut std::str::Chars) -> Option<u32> {
    let h: String = chars.by_ref().take(4).collect();
    if h.len() != 4 {
        return None;
    }
    u32::from_str_radix(&h, 16).ok()
}

/// 知らせのタブの見出し: リリースのタイトル（版の名前を含まなければ版を添える）。タイトルが無ければ版。
pub fn heading(l: &Latest) -> String {
    match l.title.as_str() {
        "" => format!("NeoNote {}", l.tag),
        t if t.contains(l.tag.as_str()) => format!("NeoNote {t}"),
        t => format!("{t}（NeoNote {}）", l.tag),
    }
}

/// 新しい版の知らせのタブに入れる文。リリースのタイトルと説明文（GitHub に書いたまま）を主に出す:
/// 1 行目 見出し（タイトル）、2 行目 押せる「更新する／更新しない」、その下に説明文、最後に版と配布ページ。
pub fn announcement(l: &Latest, current: &str, en: bool) -> String {
    let (up, no) = (link_label(Link::Update, en), link_label(Link::NotNow, en));
    let mut t = format!("# {}\n{up}　　{no}\n\n", heading(l));
    let notes = l.notes.trim();
    if !notes.is_empty() {
        t.push_str(notes);
        t.push_str("\n\n");
    }
    t.push_str(&if en {
        format!("---\nNew version: {}　Current version: {}\nRelease page: {}\n", l.tag, current, l.page)
    } else {
        format!("---\n新しい版: {}　いまの版: {}\nリリースのページ: {}\n", l.tag, current, l.page)
    });
    t
}

/// `"key": "値"` の値を、出てくる順にすべて（エスケープを戻す）。
fn all_string_fields(json: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(p) = rest.find(&pat) {
        rest = &rest[p + pat.len()..];
        let r = rest.trim_start();
        let Some(r) = r.strip_prefix(':') else { continue };
        let Some(r) = r.trim_start().strip_prefix('"') else { continue };
        let mut v = String::new();
        let mut chars = r.chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => match chars.next() {
                    Some(e @ ('"' | '\\' | '/')) => v.push(e),
                    Some('n') => v.push('\n'),
                    Some('t') => v.push('\t'),
                    Some('r' | 'b' | 'f') => {}
                    Some('u') => {
                        let Some(mut cp) = hex4(&mut chars) else { continue };
                        // サロゲートの組（絵文字など）
                        if (0xD800..0xDC00).contains(&cp) {
                            let mut look = chars.clone();
                            if look.next() == Some('\\') && look.next() == Some('u') {
                                if let Some(lo) = hex4(&mut look).filter(|lo| (0xDC00..0xE000).contains(lo)) {
                                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                    chars = look;
                                }
                            }
                        }
                        v.extend(char::from_u32(cp));
                    }
                    Some(e) => {
                        v.push('\\');
                        v.push(e);
                    }
                    None => break,
                },
                c => v.push(c),
            }
        }
        if closed {
            out.push(v);
        }
    }
    out
}

/// 版の数字（`v2.1.78` → [2, 1, 78]）。数字で始まらない部分（`-beta` など）は無視する。
fn numbers(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .map_while(|p| p.parse::<u64>().ok())
        .collect()
}

/// `latest` が `current` より新しいか。
pub fn is_newer(latest: &str, current: &str) -> bool {
    let (a, b) = (numbers(latest), numbers(current));
    if a.is_empty() {
        return false;
    }
    let n = a.len().max(b.len());
    let get = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    for i in 0..n {
        match get(&a, i).cmp(&get(&b, i)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tag_and_release_page() {
        let j = r#"{"url":"https://api.github.com/x","html_url":"https:\/\/github.com\/nemonowa\/NeoNote\/releases\/tag\/v2.1.78","tag_name":"v2.1.78",
            "author":{"html_url":"https://github.com/nemonowa"}}"#;
        assert_eq!(parse_latest(j), Some(Latest { tag: "v2.1.78".into(), page: "https://github.com/nemonowa/NeoNote/releases/tag/v2.1.78".into(), notes: String::new(), title: String::new(), assets: Vec::new() }));
        let j2 = r#"{"author":{"html_url":"https://github.com/nemonowa"},"tag_name" : "v3"}"#;
        assert_eq!(parse_latest(j2).unwrap().page, releases_page());
        assert_eq!(parse_latest(r#"{"message":"Not Found"}"#), None);
        assert_eq!(parse_latest(r#"{"tag_name":"v1"#), None); // 途中で切れた
    }

    #[test]
    fn reads_release_notes() {
        let j = r###"{"tag_name":"v2","body":"## 変更\r\n- **速く** \"x\" 😀\r\n\r\n- b\r\n"}"###;
        let l = parse_latest(j).unwrap();
        assert_eq!(l.notes, "## 変更\n- **速く** \"x\" 😀\n\n- b\n");
        let t = announcement(&l, "v1", false);
        assert!(t.starts_with("# NeoNote v2\n更新する　　更新しない\n\n## 変更\n- **速く** \"x\" 😀\n\n- b\n\n---\n"), "{t}");
        assert!(t.contains("新しい版: v2　いまの版: v1"));
        let empty = Latest { tag: "v2".into(), page: "p".into(), notes: " ".into(), title: String::new(), assets: Vec::new() };
        assert_eq!(announcement(&empty, "v1", true), "# NeoNote v2\nUpdate now　　Not now\n\n---\nNew version: v2　Current version: v1\nRelease page: p\n");
        assert_eq!(parse_latest(r#"{"tag_name":"v2"}"#).unwrap().notes, "");
    }

    #[test]
    fn reads_the_release_title() {
        // タイトルは、配布ファイルの name ではなくリリース自身の name
        let j = r#"{"tag_name":"v3","name":"大きな更新","assets":[{"name":"neonote.exe"}],"body":"b"}"#;
        let l = parse_latest(j).unwrap();
        assert_eq!(l.title, "大きな更新");
        assert_eq!(heading(&l), "大きな更新（NeoNote v3）");
        // タイトルが null なら、配布ファイルの name を拾わない
        let l = parse_latest(r#"{"tag_name":"v3","name":null,"assets":[{"name":"neonote.exe"}]}"#).unwrap();
        assert_eq!(l.title, "");
        assert_eq!(heading(&l), "NeoNote v3");
        // タイトルが版の名前そのもの（いまのリリースの付け方）
        let l = parse_latest(r#"{"tag_name":"v2.1.85","name":"v2.1.85"}"#).unwrap();
        assert_eq!(heading(&l), "NeoNote v2.1.85");
    }

    #[test]
    fn finds_links_only_on_the_second_line() {
        let l = Latest { tag: "v9".into(), page: "p".into(), notes: "更新する の説明".into(), title: "大きな更新".into(), assets: Vec::new() };
        for en in [false, true] {
            let t = announcement(&l, "v1", en);
            let found = links(&t, en);
            assert_eq!(found.len(), 2);
            assert_eq!(&t[found[0].0..found[0].1], if en { "Update now" } else { "更新する" });
            assert_eq!(found[0].2, Link::Update);
            assert_eq!(&t[found[1].0..found[1].1], if en { "Not now" } else { "更新しない" });
        }
        assert!(links("", false).is_empty());
    }

    #[test]
    fn keeps_only_this_repositorys_assets() {
        let j = r#"{"tag_name":"v9","assets":[
            {"browser_download_url":"https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-windows-x64.exe"},
            {"browser_download_url":"https://evil.example/neonote-v9-windows-x64.exe"},
            {"browser_download_url":"https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-linux-x64.zip"}]}"#;
        let l = parse_latest(j).unwrap();
        assert_eq!(l.assets.len(), 2);
        if cfg!(windows) {
            assert_eq!(asset_to_install(&l), Some("https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-windows-x64.exe"));
        } else {
            assert_eq!(asset_to_install(&l), None);
        }
        assert_eq!(old_exe_path(std::path::Path::new("a/neonote.exe")), std::path::PathBuf::from("a/neonote.exe.old"));
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("v2.1.78", "v2.1.77"));
        assert!(is_newer("v2.2", "v2.1.99"));
        assert!(is_newer("2.10.0", "v2.9.9"));
        assert!(!is_newer("v2.1.77", "v2.1.77"));
        assert!(!is_newer("v2.1.76", "v2.1.77"));
        assert!(!is_newer("v2.1.77", "v999.99.9")); // 表示用の開発版の番号と比べると、何も新しくならない（だから比べるのは dev::VERSION）
        assert!(!is_newer("latest", "v2.1.77"));
    }
}
