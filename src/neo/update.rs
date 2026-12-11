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
    /// 配布ファイルの URL と、GitHub が出す SHA-256（`digest`）。digest の無い物は入れない。
    pub digests: Vec<(String, [u8; 32])>,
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
    let digests = asset_objects(json)
        .into_iter()
        .filter_map(|o| {
            let url = string_field(o, "browser_download_url").filter(|u| u.starts_with(&prefix))?;
            let hex = string_field(o, "digest")?.strip_prefix("sha256:")?.to_ascii_lowercase();
            Some((url, parse_sha256(&hex)?))
        })
        .collect();
    Some(Latest { tag, page, notes, title, assets, digests })
}

/// `"assets": [ {...}, {...} ]` の各要素（オブジェクト）の文字の範囲。中の文字列の { } は数えない。
fn asset_objects(json: &str) -> Vec<&str> {
    let Some(a) = json.find("\"assets\"") else { return Vec::new() };
    let Some(open) = json[a..].find('[').map(|p| a + p) else { return Vec::new() };
    let b = json.as_bytes();
    let (mut depth, mut in_str, mut esc, mut start) = (0usize, false, false, 0usize);
    let mut out = Vec::new();
    for (i, &c) in b.iter().enumerate().skip(open + 1) {
        if in_str {
            match (esc, c) {
                (true, _) => esc = false,
                (false, b'\\') => esc = true,
                (false, b'"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    out.push(&json[start..=i]);
                }
            }
            b']' if depth == 0 => break,
            _ => {}
        }
    }
    out
}

fn parse_sha256(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// 配布ファイルの SHA-256（GitHub の digest）。無ければ None（そのときは落として入れ替えない）。
pub fn sha256_of(l: &Latest, url: &str) -> Option<[u8; 32]> {
    l.digests.iter().find(|(u, _)| u == url).map(|(_, d)| *d)
}

/// SHA-256（FIPS 180-4）。落とした配布ファイルを確かめるためだけに使う（依存を増やさない）。
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, c) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*c);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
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
        // 「更新する」と「更新しない」は互いを含まないので、そのまま探してよい。
        // 知らせを出した後に言語を切り替えても押せるよう、今の言語で見つからなければもう一方の言葉でも探す
        let found = [en, !en].into_iter().find_map(|e| {
            let label = link_label(link, e);
            line.find(label).map(|p| (start + p, start + p + label.len(), link))
        });
        out.extend(found);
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
        assert_eq!(parse_latest(j), Some(Latest { tag: "v2.1.78".into(), page: "https://github.com/nemonowa/NeoNote/releases/tag/v2.1.78".into(), notes: String::new(), title: String::new(), assets: Vec::new(), digests: Vec::new() }));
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
        let empty = Latest { tag: "v2".into(), page: "p".into(), notes: " ".into(), title: String::new(), assets: Vec::new(), digests: Vec::new() };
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
        let l = Latest { tag: "v9".into(), page: "p".into(), notes: "更新する の説明".into(), title: "大きな更新".into(), assets: Vec::new(), digests: Vec::new() };
        for en in [false, true] {
            let t = announcement(&l, "v1", en);
            let found = links(&t, en);
            assert_eq!(found.len(), 2);
            assert_eq!(&t[found[0].0..found[0].1], if en { "Update now" } else { "更新する" });
            assert_eq!(found[0].2, Link::Update);
            assert_eq!(&t[found[1].0..found[1].1], if en { "Not now" } else { "更新しない" });
            // 知らせを出した後で言語を切り替えても、同じ 2 つが押せる
            assert_eq!(links(&t, !en), found);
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
    fn sha256_matches_known_values_and_digests_pair_with_assets() {
        let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(sha256(&[b'a'; 1000])), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
        let d = "ab".repeat(32);
        let j = format!(r#"{{"tag_name":"v9","assets":[
            {{"name":"a {{x}}","uploader":{{"login":"u"}},"digest":"sha256:{d}","browser_download_url":"https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-windows-x64.exe"}},
            {{"name":"b","digest":null,"browser_download_url":"https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-linux-x64.zip"}}]}}"#);
        let l = parse_latest(&j).unwrap();
        assert_eq!(l.digests.len(), 1);
        assert_eq!(sha256_of(&l, "https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-windows-x64.exe"), Some([0xab; 32]));
        assert_eq!(sha256_of(&l, "https://github.com/nemonowa/NeoNote/releases/download/v9/neonote-v9-linux-x64.zip"), None);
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
