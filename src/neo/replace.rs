// 検索・全置換。GUI 非依存。どちらも全文を 1 パスで走査する。

/// `needle` の重ならない出現位置を、バイト範囲 (start, end) で返す。
/// 返す位置は UTF-8 の文字境界なので、そのまま TextBuffer の位置に使える。
pub fn find_all(text: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    text.match_indices(needle).map(|(i, m)| (i, i + m.len())).collect()
}

/// Ctrl+F 用の検索（スマートケース）。`needle` に ASCII の大文字が 1 つでもあれば大文字小文字を区別し、
/// 無ければ ASCII の大文字小文字を無視する。操作は増やさない（大文字で打てば区別、小文字で打てば無視）。
/// ASCII だけを畳むので、文字のバイト長が変わらず、返す位置は `text` にそのまま使える。
/// ASCII 以外（É と é、全角英字など）は畳まない。
///
/// 全文の小文字化コピーは作らない（大きな文書でメモリと時間を食うため）。`needle` の先頭 1 バイトが
/// 出てくる位置（大文字・小文字の両方）だけを拾い、残りをその場で比べる。
/// 位置が文字境界になる理由: `needle` は UTF-8 として正しく、先頭は文字の先頭バイトなので、
/// 継続バイトの途中から一致が始まることはなく、全バイトが一致すれば終わりも文字の境目になる。
pub fn find_all_smart(text: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.bytes().any(|b| b.is_ascii_uppercase()) {
        return find_all(text, needle);
    }
    let (t, n) = (text.as_bytes(), needle.as_bytes());
    let mut hits = Vec::new();
    if n.is_empty() || n.len() > t.len() {
        return hits;
    }
    // `needle` に ASCII の大文字は無いので、`n` の各バイトはすでに畳んである。text 側だけ畳んで比べる
    let (first, first_upper) = (n[0], n[0].to_ascii_uppercase());
    let last_start = t.len() - n.len();
    let mut i = 0;
    while i <= last_start {
        match t[i..=last_start].iter().position(|&b| b == first || b == first_upper) {
            Some(offset) => i += offset,
            None => break,
        }
        if t[i + 1..i + n.len()].iter().zip(&n[1..]).all(|(a, b)| a.to_ascii_lowercase() == *b) {
            hits.push((i, i + n.len()));
            i += n.len(); // 重ならない出現だけ数える（find_all と同じ）
        } else {
            i += 1;
        }
    }
    hits
}

/// スマートケースの判定に使う「大文字を含むか」。正規表現では `\S` `\W` `\D` `\B` `\P{..}` のような
/// バックスラッシュの後の文字と `\p{Lu}` の中括弧の中は、探す文字ではないので数えない。
pub fn has_upper(pattern: &str, is_regex: bool) -> bool {
    if !is_regex {
        return pattern.bytes().any(|b| b.is_ascii_uppercase());
    }
    let b = pattern.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            let next = b.get(i + 1).copied();
            i += 2;
            // \p{...} \P{...} \x{...} \u{...} の中括弧を飛ばす
            if matches!(next, Some(b'p' | b'P' | b'x' | b'u')) && b.get(i) == Some(&b'{') {
                while i < b.len() && b[i] != b'}' {
                    i += 1;
                }
                i += 1;
            }
            continue;
        }
        if b[i].is_ascii_uppercase() {
            return true;
        }
        i += 1;
    }
    false
}

/// 正規表現・単語単位の検索。`pattern` が不正なら、利用者に見せる説明を Err で返す。
/// `regex` が false なら `pattern` は文字どおりの文字列として扱う（単語単位だけ使いたいとき）。
/// 空の一致（`a*` が何も無い所に一致するなど）は、置換で無限に増えるため数えない。
/// 返す位置は UTF-8 の文字境界で、`find_all` と同じく、そのまま TextBuffer の位置に使える。
/// `regex` crate は入力の長さに対して線形時間で動くので、危険なパターンを弾く処理は要らない。
/// 同じ条件で続けて探す（1 文字打つごと・次へ・置換）ときに作り直さないよう、最後に作ったものを覚えておく。
fn build_regex(pattern: &str, is_regex: bool, ignore_case: bool, whole_word: bool) -> Result<regex::Regex, String> {
    type Key = (String, bool, bool, bool);
    thread_local! {
        static LAST: std::cell::RefCell<Option<(Key, regex::Regex)>> = const { std::cell::RefCell::new(None) };
    }
    let key: Key = (pattern.to_string(), is_regex, ignore_case, whole_word);
    if let Some(re) = LAST.with(|l| l.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, re)| re.clone())) {
        return Ok(re);
    }
    let re = compile_regex(pattern, is_regex, ignore_case, whole_word)?;
    LAST.with(|l| *l.borrow_mut() = Some((key, re.clone())));
    Ok(re)
}

fn compile_regex(pattern: &str, is_regex: bool, ignore_case: bool, whole_word: bool) -> Result<regex::Regex, String> {
    let body = if is_regex { pattern.to_string() } else { regex::escape(pattern) };
    let src = if !whole_word {
        body
    } else if is_regex {
        format!(r"\b(?:{body})\b")
    } else {
        // 文字どおりの検索: 端が文字（英数字・_）のときだけ、その外側が文字でないことを求める。
        // 端が記号（#foo、foo()）なら、そちら側は隣が何でもよい（\b だと記号の前後で一致しなくなる）
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let head = if word(pattern.chars().next()) { r"\b{start-half}" } else { "" };
        let tail = if word(pattern.chars().next_back()) { r"\b{end-half}" } else { "" };
        format!("{head}(?:{body}){tail}")
    };
    // エディタの検索では ^ と $ は行の頭と行末（文書全体の頭と末尾だけだと、行ごとの置換ができない）
    regex::RegexBuilder::new(&src).case_insensitive(ignore_case).multi_line(true).size_limit(10 * 1024 * 1024).build().map_err(|e| e.to_string())
}

pub fn find_all_regex(text: &str, pattern: &str, is_regex: bool, ignore_case: bool, whole_word: bool) -> Result<Vec<(usize, usize)>, String> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    let re = build_regex(pattern, is_regex, ignore_case, whole_word)?;
    Ok(re.find_iter(text).filter(|m| !m.is_empty()).map(|m| (m.start(), m.end())).collect())
}

/// 一致ごとの置換後の文字列つき。`is_regex` のとき `with` の `$1`・`${name}`・`$$` を展開する
/// （文字どおりの `$` は `$$`）。そうでなければ `with` をそのまま使う。
pub fn regex_replacements(text: &str, pattern: &str, is_regex: bool, ignore_case: bool, whole_word: bool, with: &str) -> Result<Vec<(usize, usize, String)>, String> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    let re = build_regex(pattern, is_regex, ignore_case, whole_word)?;
    let mut out = Vec::new();
    for caps in re.captures_iter(text) {
        let m = caps.get(0).expect("group 0");
        if m.is_empty() {
            continue;
        }
        let mut s = String::new();
        if is_regex {
            caps.expand(with, &mut s);
        } else {
            s.push_str(with);
        }
        out.push((m.start(), m.end(), s));
    }
    Ok(out)
}

/// `(start, end)` の一致 1 つだけの置換後の文字列（「置換」1 回で全部の置換文字列を作らないため）。
/// その位置から探して同じ範囲に一致しなければ None。前後の文脈（`\b` など）は本文全体で判断する。
pub fn replacement_at(text: &str, pattern: &str, is_regex: bool, ignore_case: bool, whole_word: bool, with: &str, at: (usize, usize)) -> Result<Option<String>, String> {
    if pattern.is_empty() || at.0 >= at.1 || at.1 > text.len() || !text.is_char_boundary(at.0) {
        return Ok(None);
    }
    let re = build_regex(pattern, is_regex, ignore_case, whole_word)?;
    let Some(caps) = re.captures_at(text, at.0) else { return Ok(None) };
    let m = caps.get(0).expect("group 0");
    if (m.start(), m.end()) != at {
        return Ok(None);
    }
    let mut s = String::new();
    if is_regex {
        caps.expand(with, &mut s);
    } else {
        s.push_str(with);
    }
    Ok(Some(s))
}

/// `regex_replacements` の結果を本文に適用する。
pub fn apply_replacements(text: &str, reps: &[(usize, usize, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (s, e, with) in reps {
        out.push_str(&text[last..*s]);
        out.push_str(with);
        last = *e;
    }
    out.push_str(&text[last..]);
    out
}

/// `target` を全て `with` に置き換える。1 つも無ければ None。
/// 戻り値は (新しい文字列, 置換した個数)。
pub fn replace_all(text: &str, target: &str, with: &str) -> Option<(String, usize)> {
    if target.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut n = 0;
    for (i, m) in text.match_indices(target) {
        out.push_str(&text[last..i]);
        out.push_str(with);
        last = i + m.len();
        n += 1;
    }
    if n == 0 {
        return None;
    }
    out.push_str(&text[last..]);
    Some((out, n))
}

#[cfg(test)]
/// `hits`（`find_all` / `find_all_smart` の結果。昇順で重ならない）の箇所を全て `with` に置き換えた文字列。
pub fn apply_replace(text: &str, hits: &[(usize, usize)], with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for &(s, e) in hits {
        out.push_str(&text[last..s]);
        out.push_str(with);
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_and_dollar_match_each_line() {
        assert_eq!(find_all_regex("ab\nac\nb", "^a", true, false, false).unwrap(), vec![(0, 1), (3, 4)]);
        let r = regex_replacements("x1\nx2\n", "$", true, false, false, ";").unwrap();
        assert!(r.is_empty(), "空の一致は数えない");
        let r = regex_replacements("x1\nx2", "(x\\d)$", true, false, false, "$1;").unwrap();
        assert_eq!(r.iter().map(|t| t.2.as_str()).collect::<Vec<_>>(), vec!["x1;", "x2;"]);
    }

    #[test]
    fn apply_replace_swaps_each_hit_and_keeps_the_rest() {
        let t = "abc ABC aBc x";
        let hits = find_all_smart(t, "abc");
        assert_eq!(apply_replace(t, &hits, "-"), "- - - x");
        assert_eq!(apply_replace(t, &[], "-"), t);
        let t = "あいうあい";
        assert_eq!(apply_replace(t, &find_all(t, "あい"), ""), "う");
    }

    #[test]
    fn smart_case_lowercase_needle_ignores_ascii_case() {
        assert_eq!(find_all_smart("abc ABC aBc", "abc"), vec![(0, 3), (4, 7), (8, 11)]);
    }

    #[test]
    fn smart_case_uppercase_in_needle_is_exact() {
        assert_eq!(find_all_smart("abc ABC aBc", "ABC"), vec![(4, 7)]);
        assert_eq!(find_all_smart("abc ABC aBc", "aBc"), vec![(8, 11)]);
    }

    #[test]
    fn smart_case_offsets_are_valid_after_multibyte() {
        let t = "あいう Hello えお hello";
        let hits = find_all_smart(t, "hello");
        assert_eq!(hits.len(), 2);
        for (s, e) in hits {
            assert!(t.is_char_boundary(s) && t.is_char_boundary(e));
            assert!(t[s..e].eq_ignore_ascii_case("hello"));
        }
    }

    #[test]
    fn smart_case_does_not_fold_non_ascii() {
        assert_eq!(find_all_smart("É é", "é"), vec![(3, 5)]);
    }

    /// コピーを作る前の実装。新しい実装が、これと同じ結果を返すことの基準にする。
    fn reference_smart(text: &str, needle: &str) -> Vec<(usize, usize)> {
        if needle.bytes().any(|b| b.is_ascii_uppercase()) {
            return find_all(text, needle);
        }
        find_all(&text.to_ascii_lowercase(), needle)
    }

    #[test]
    fn smart_case_matches_the_copying_version_on_tricky_inputs() {
        let texts = ["", "a", "aAaAaA", "AAAA", "aaa", "あaAあAaい", "É é É", "xXyY", "ﬁ FI fi", "日本語 TEXT text Text", "abcABCabc"];
        let needles = ["a", "aa", "aaa", "ab", "abc", "あa", "é", "xy", "text", "日本", "fi", "z", "aaaa", "ab c"];
        for t in texts {
            for n in needles {
                assert_eq!(find_all_smart(t, n), reference_smart(t, n), "text={t:?} needle={n:?}");
            }
        }
        assert!(find_all_smart("abc", "").is_empty());
        assert!(find_all_smart("ab", "abc").is_empty());
    }

    #[test]
    fn smart_case_matches_the_copying_version_on_pseudo_random_text() {
        // 外部の乱数部品は使わず、決まった種の線形合同法で作る（毎回同じ入力になる）
        let alphabet: Vec<char> = "aAbB cC\nあいÉé".chars().collect();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for _ in 0..300 {
            let len = next() % 60;
            let text: String = (0..len).map(|_| alphabet[next() % alphabet.len()]).collect();
            let n_len = 1 + next() % 3;
            let needle: String = (0..n_len).map(|_| alphabet[next() % alphabet.len()]).collect::<String>().to_ascii_lowercase();
            assert_eq!(find_all_smart(&text, &needle), reference_smart(&text, &needle), "text={text:?} needle={needle:?}");
        }
    }

    #[test]
    fn find_is_non_overlapping_and_on_char_boundaries() {
        assert_eq!(find_all("aaaa", "aa"), vec![(0, 2), (2, 4)]);
        let t = "あいあ";
        let hits = find_all(t, "あ");
        assert_eq!(hits, vec![(0, 3), (6, 9)]);
        assert!(hits.iter().all(|&(s, e)| t.is_char_boundary(s) && t.is_char_boundary(e)));
        assert!(find_all("abc", "").is_empty());
    }

    #[test]
    fn replace_all_in_one_pass_does_not_rescan_replacement() {
        // Java 版は置換後を再走査していたが、ここでは置換結果の中は見ない
        assert_eq!(replace_all("ab ab", "ab", "abab"), Some(("abab abab".into(), 2)));
        assert_eq!(replace_all("あ-あ", "あ", ""), Some(("-".into(), 2)));
        assert_eq!(replace_all("abc", "x", "y"), None);
        assert_eq!(replace_all("abc", "", "y"), None);
    }
        #[test]
    fn regex_finds_non_empty_matches_on_char_boundaries() {
        let t = "abc123 あい45 xyz6";
        assert_eq!(find_all_regex(t, r"[0-9]+", true, false, false).unwrap(), vec![(3, 6), (13, 15), (19, 20)]);
        for (s, e) in find_all_regex(t, "あ.", true, false, false).unwrap() {
            assert!(t.is_char_boundary(s) && t.is_char_boundary(e));
        }
        assert!(find_all_regex("bbb", "a*", true, false, false).unwrap().is_empty()); // 空の一致は数えない
        assert!(find_all_regex("abc", "", true, false, false).unwrap().is_empty());
    }

        #[test]
    fn regex_case_and_whole_word_options() {
        assert_eq!(find_all_regex("Cat cat CAT concat", "cat", true, true, true).unwrap().len(), 3);
        assert_eq!(find_all_regex("Cat cat CAT concat", "cat", true, true, false).unwrap().len(), 4);
        assert_eq!(find_all_regex("Cat cat CAT", "cat", true, false, false).unwrap(), vec![(4, 7)]);
        assert_eq!(find_all_regex("a.b axb", r"a\.b", true, false, true).unwrap(), vec![(0, 3)]);
    }

        #[test]
    fn regex_errors_are_returned_not_panicked() {
        assert!(find_all_regex("x", "(", true, false, false).is_err());
        assert!(find_all_regex("x", "[a-", true, false, false).is_err());
        // 入力に対して線形時間: 古典的な危険パターンでも固まらない
        let evil = "a".repeat(5000) + "!";
        let t = std::time::Instant::now();
        assert!(find_all_regex(&evil, "(a+)+$", true, false, false).unwrap().is_empty());
        assert!(t.elapsed().as_secs() < 2);
    }

    #[test]
    fn one_replacement_matches_the_full_list() {
        let t = "2026-11-09 and 1999-01-02 x";
        let all = regex_replacements(t, r"(\d+)-(\d+)", true, false, false, "$2/$1").unwrap();
        for (s, e, w) in &all {
            assert_eq!(replacement_at(t, r"(\d+)-(\d+)", true, false, false, "$2/$1", (*s, *e)).unwrap().as_deref(), Some(w.as_str()));
        }
        assert_eq!(replacement_at(t, r"(\d+)-(\d+)", true, false, false, "$2/$1", (1, 8)).unwrap(), None);
        // 単語単位の \b は前の文字も見る
        assert_eq!(replacement_at("concat cat", "cat", false, false, true, "dog", (3, 6)).unwrap(), None);
        assert_eq!(replacement_at("concat cat", "cat", false, false, true, "dog", (7, 10)).unwrap().as_deref(), Some("dog"));
        assert!(replacement_at("x", "(", true, false, false, "", (0, 1)).is_err());
    }

    #[test]
    fn whole_word_works_when_the_needle_ends_in_a_symbol() {
        assert_eq!(find_all_regex("x #tag y", "#tag", false, false, true).unwrap(), vec![(2, 6)]);
        assert_eq!(find_all_regex("a#tag #tags", "#tag", false, false, true).unwrap(), vec![(1, 5)]);
        assert_eq!(find_all_regex("call foo() foo", "foo()", false, false, true).unwrap(), vec![(5, 10)]);
        assert_eq!(find_all_regex("xfoo()", "foo()", false, false, true).unwrap(), vec![]);
    }

    #[test]
    fn smart_case_ignores_escapes_in_regex() {
        assert!(!has_upper(r"\S+\W\D\B", true));
        assert!(!has_upper(r"\p{Lu}\x{41}", true));
        assert!(has_upper(r"\sFoo", true));
        assert!(has_upper(r"\S", false)); // 正規表現でなければ文字どおり
        assert!(!has_upper(r"a\\", true));
    }

    #[test]
    fn word_only_treats_pattern_literally() {
        // regex でなければ `.` は文字どおりの点
        assert_eq!(find_all_regex("a.b axb a.bc", "a.b", false, false, true).unwrap(), vec![(0, 3)]);
        assert_eq!(find_all_regex("cat concat", "cat", false, true, true).unwrap(), vec![(0, 3)]);
        // 日本語は単語の区切りが無いので、前後が文字だと一致しない（Unicode の \b）
        assert_eq!(find_all_regex("猫 猫です", "猫", false, false, true).unwrap(), vec![(0, 3)]);
    }

    #[test]
    fn replacements_expand_capture_groups_only_in_regex_mode() {
        let t = "2026-11-09 and 1999-01-02";
        let r = regex_replacements(t, r"(\d+)-(\d+)-(\d+)", true, false, false, "$3/$2/$1").unwrap();
        assert_eq!(apply_replacements(t, &r), "09/11/2026 and 02/01/1999");
        let r = regex_replacements("a.b", "a.b", false, false, false, "$1").unwrap();
        assert_eq!(apply_replacements("a.b", &r), "$1"); // 文字どおり
        let r = regex_replacements("x", "x", true, false, false, "$$").unwrap();
        assert_eq!(apply_replacements("x", &r), "$");
        assert!(regex_replacements("x", "(", true, false, false, "").is_err());
        assert_eq!(apply_replacements("abc", &[]), "abc");
    }
}
