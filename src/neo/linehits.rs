// フォルダ・zip の本文の検索で、一致した行を並べたタブの中身（GUI なし）。
// 1 行 1 件で `道筋:行:桁: 本文`。行と桁は 1 始まり、桁は文字単位（Ctrl+G の `12:5` と同じ数え方）。
// タブの行を選ぶと、その行を読み直して（`parse`）ファイルを開く。

/// 並べる件数の上限。
pub const MAX_HITS: usize = 5_000;
/// 1 行に出す本文の長さ（文字）。長い行は一致した所の近くだけを出す。
const MAX_CHARS: usize = 200;
/// 長い行で、一致した所の前に残す文字数。
const LEAD: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub line: usize,
    pub col: usize,
    pub text: String,
}

/// `text` の中の、`needle` を含む行（1 行につき最初の一致だけ、最大 `max` 件）。大文字小文字は検索バーと同じ決まり。
pub fn of_text(path: &str, text: &str, needle: &str, max: usize) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    let (mut line, mut start) = (1, 0); // 今の行の番号と、その先頭の位置
    for (at, _) in super::replace::find_all_smart(text, needle) {
        let head = text[start..at].rfind('\n').map(|i| start + i + 1);
        if let Some(h) = head {
            line += text[start..h].matches('\n').count();
            start = h;
        } else if out.last().is_some_and(|h| h.line == line) {
            continue; // 同じ行の 2 つ目
        }
        if out.len() >= max {
            break;
        }
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let col = text[start..at].chars().count();
        out.push(Hit { path: path.to_string(), line, col: col + 1, text: shown(&text[start..end], col) });
    }
    out
}

/// 行の本文を 1 行に収める。`col` は一致した所の前の文字数。
fn shown(line: &str, col: usize) -> String {
    let skip = if col + LEAD > MAX_CHARS { col - LEAD } else { 0 };
    let mut it = line.chars().skip(skip);
    let body: String = it.by_ref().take(MAX_CHARS).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let (pre, post) = (if skip > 0 { "…" } else { "" }, if it.next().is_some() { "…" } else { "" });
    format!("{pre}{}{post}", body.trim())
}

/// タブの本文。`cut` は、上限で打ち切ったか。
pub fn render(hits: &[Hit], needle: &str, cut: bool, en: bool) -> String {
    let files = hits.iter().map(|h| &h.path).collect::<std::collections::HashSet<_>>().len();
    let mut s = if en {
        format!("\"{needle}\": {}{} lines in {files} files\nDouble-click a line (or press Enter) to open it\n\n", if cut { "first " } else { "" }, hits.len())
    } else {
        format!("「{needle}」{}{} 行（{files} ファイル）\n行をダブルクリック（または Enter）で、その場所を開く\n\n", if cut { "最初の " } else { "" }, hits.len())
    };
    for h in hits {
        s.push_str(&format!("{}:{}:{}: {}\n", h.path, h.line, h.col, h.text));
    }
    s
}

/// タブの 1 行から (道筋, 行, 桁) を読む。一致の行でなければ None。
pub fn parse(row: &str) -> Option<(&str, usize, usize)> {
    let mut from = 0;
    while let Some(i) = row[from..].find(':').map(|i| from + i) {
        let mut it = row[i + 1..].splitn(3, ':');
        if let (Some(l), Some(c), Some(rest)) = (it.next(), it.next(), it.next()) {
            if let (Ok(l), Ok(c)) = (l.parse::<usize>(), c.parse::<usize>()) {
                if i > 0 && l > 0 && c > 0 && (rest.is_empty() || rest.starts_with(' ')) {
                    return Some((&row[..i], l, c));
                }
            }
        }
        from = i + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_hit_per_line_with_line_and_column() {
        let got = of_text("a.txt", "beta\r\nx\n\n\tあ BETA beta\nlast Beta", "beta", 10);
        let at: Vec<_> = got.iter().map(|h| (h.line, h.col, h.text.as_str())).collect();
        assert_eq!(at, [(1, 1, "beta"), (4, 4, "あ BETA beta"), (5, 6, "last Beta")]);
        assert_eq!(of_text("a", "beta BETA", "BETA", 10)[0].col, 6); // 大文字を含めば区別する
        assert_eq!(of_text("a", "x\nx\nx", "x", 2).len(), 2);
        assert!(of_text("a", "", "x", 2).is_empty());
    }

    #[test]
    fn positions_match_goto() {
        let t = "あい\n  うえ x\n";
        let h = &of_text("a", t, "x", 9)[0];
        assert_eq!(super::super::goto::offset(t, h.line, Some(h.col)), t.find('x').unwrap());
    }

    #[test]
    fn long_lines_are_cut_around_the_hit() {
        let t = format!("{}needle{}", "a".repeat(5000), "b".repeat(5000));
        let h = &of_text("a", &t, "needle", 9)[0];
        assert!(h.text.contains("needle") && h.text.starts_with('…') && h.text.ends_with('…'));
        assert!(h.text.chars().count() <= MAX_CHARS + 2);
        assert_eq!(h.col, 5001);
    }

    #[test]
    fn rows_read_back_and_headings_do_not() {
        let hits = vec![
            Hit { path: "data/a b/x.json".into(), line: 12, col: 3, text: "key: 1:2: z".into() },
            Hit { path: "a:b.txt".into(), line: 1, col: 1, text: String::new() },
        ];
        let s = render(&hits, "1:2: q", false, true);
        let got: Vec<_> = s.lines().skip(3).filter_map(parse).collect();
        assert_eq!(got, [("data/a b/x.json", 12, 3), ("a:b.txt", 1, 1)]);
        for row in ["", "abc", "12:3", "a:0:1: x", ":1:1: x", "a:1:1x"] {
            assert_eq!(parse(row), None, "{row}");
        }
    }
}
