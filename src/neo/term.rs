// Run の結果のタブを、ターミナルのように 1 行ずつ使うための決まり（GUI なし）。
// タブの最後の行が入力行（`<フォルダ>> コマンド`）。Enter でその行のコマンドを、そのタブのフォルダで 1 回だけ実行する。
// シェルは常駐させない（毎回 `cmd /c`・`sh -c` で起動して終わるのを待つ。入力は渡さない）。
// `cd` だけはシェルに渡さず、タブのフォルダを替える（1 回ごとに終わるシェルでは cd が残らないため）。
use std::path::{Path, PathBuf};

/// 入力行の先頭に出す印（`C:\work> `）。
pub fn prompt(cwd: &Path) -> String {
    format!("{}> ", cwd.display())
}

/// 最後の行からコマンドを取り出す。印が消されていたら行全体をコマンドとみなす。
/// 印が一部だけ書き換わっている（`/wor> ls` のように道筋の字が欠けた）ときも、印の部分は外す。
/// 外さないと `/wor> ls` がシェルに渡り、`>` が書き出し先の指定になって `ls` というファイルを上書きしてしまう。
pub fn command_of(line: &str, cwd: &Path) -> String {
    let p = prompt(cwd);
    if let Some(rest) = line.strip_prefix(p.as_str()) {
        return rest.trim().to_string();
    }
    if let Some((head, rest)) = line.split_once("> ") {
        if looks_like_damaged_prompt(head, &cwd.display().to_string()) {
            return rest.trim().to_string();
        }
    }
    line.trim().to_string()
}

/// `head`（最初の `> ` の前）が、壊れた印らしいか: 絶対パスの形で、`>` の直前に空白が無く、
/// 空白を含むなら今のフォルダと先頭の半分以上が同じ（`/bin/echo a > b` のようなコマンドは印とみなさない）。
fn looks_like_damaged_prompt(head: &str, cwd: &str) -> bool {
    let b = head.as_bytes();
    let absolute = head.starts_with(['/', '~', '\\']) || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'));
    if !absolute || head.ends_with(char::is_whitespace) {
        return false;
    }
    if !head.contains(char::is_whitespace) {
        return true;
    }
    let same = head.chars().zip(cwd.chars()).take_while(|(a, c)| a == c).count();
    same * 2 >= cwd.chars().count().max(1)
}

/// `cd` の行なら、移る先（`cd` だけなら None を包んで返す: いまのフォルダを知らせるだけ）。`cd` でなければ None。
/// Windows の `cd /d D:\x` の `/d` は読み飛ばす。引用符は外す。
pub fn cd_target(cmd: &str) -> Option<Option<String>> {
    let lower = cmd.to_ascii_lowercase();
    let rest = if lower == "cd" || lower == "chdir" {
        ""
    } else {
        let r = lower.strip_prefix("cd ").or_else(|| lower.strip_prefix("chdir "))?;
        &cmd[cmd.len() - r.len()..]
    };
    let rest = rest.trim();
    let rest = rest.strip_prefix("/d ").or_else(|| rest.strip_prefix("/D ")).unwrap_or(rest).trim();
    let rest = rest.trim_matches('"');
    Some((!rest.is_empty()).then(|| rest.to_string()))
}

/// 移る先を、いまのフォルダから決める（`~` は家のフォルダ）。フォルダが無ければ Err（知らせる文）。
pub fn resolve_cd(cwd: &Path, target: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let p = if target == "~" {
        home.map(Path::to_path_buf).ok_or_else(|| "~".to_string())?
    } else if let Some(rest) = target.strip_prefix("~/").or_else(|| target.strip_prefix("~\\")) {
        home.ok_or_else(|| target.to_string())?.join(rest)
    } else {
        cwd.join(target)
    };
    if !p.is_dir() {
        return Err(target.to_string());
    }
    // `..` などを畳む（見せる印が長くならないように）。畳めなければそのまま
    Ok(dunce_canonical(&p).unwrap_or(p))
}

/// Windows の正規化した道筋は `\\?\` が付くので外す。
fn dunce_canonical(p: &Path) -> Option<PathBuf> {
    let c = p.canonicalize().ok()?;
    let s = c.to_string_lossy();
    Some(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => c,
    })
}

/// 1 回の出力としてタブに入れる量の上限（バイト）。超えた分は捨てて印を付ける（`dir /s` などで固まらないように）。
pub const OUTPUT_MAX: usize = 4 << 20;

/// 出力が `max` バイトを超えていたら、文字の途中で切らずに縮め、捨てた量を書き添える。
pub fn cap_output(mut out: String, max: usize, en: bool) -> String {
    if out.len() <= max {
        return out;
    }
    let total = out.len();
    let mut cut = max;
    while !out.is_char_boundary(cut) {
        cut -= 1;
    }
    out.truncate(cut);
    let mib = |b: usize| b as f64 / (1 << 20) as f64;
    out.push_str(&if en { format!("\n... (output too long: showing {:.1} of {:.1} MiB)\n", mib(cut), mib(total)) } else { format!("\n…（出力が長いため {:.1} MiB のうち {:.1} MiB だけ表示）\n", mib(total), mib(cut)) });
    out
}

/// 出力の後ろに次の入力行を付けた文（出力が改行で終わっていなければ改行を足す）。
pub fn after_output(out: &str, cwd: &Path) -> String {
    let mut t = out.to_string();
    if !t.is_empty() && !t.ends_with('\n') {
        t.push('\n');
    }
    t.push_str(&prompt(cwd));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_command_after_the_prompt() {
        let cwd = Path::new("/work");
        assert_eq!(prompt(cwd), "/work> ");
        assert_eq!(command_of("/work> ls -l ", cwd), "ls -l");
        assert_eq!(command_of("echo hi", cwd), "echo hi", "印が消されていたら行全体");
        assert_eq!(command_of("/work> ", cwd), "");
        // 印の字が欠けても、印の部分はシェルに渡さない（`>` で ls というファイルを作らない）
        assert_eq!(command_of("/wor> ls", cwd), "ls");
        assert_eq!(command_of("C:\\wor> dir", cwd), "dir");
        // 書き出しを使うコマンドはそのまま
        assert_eq!(command_of("echo a > b", cwd), "echo a > b");
        assert_eq!(command_of("/bin/echo a > b", cwd), "/bin/echo a > b");
    }

    #[test]
    fn recognizes_cd() {
        assert_eq!(cd_target("dir"), None);
        assert_eq!(cd_target("cdx"), None);
        assert_eq!(cd_target("cd"), Some(None));
        assert_eq!(cd_target("cd .."), Some(Some("..".into())));
        assert_eq!(cd_target("CD /d D:\\My Files"), Some(Some("D:\\My Files".into())));
        assert_eq!(cd_target("cd \"a b\""), Some(Some("a b".into())));
        assert_eq!(cd_target("chdir sub"), Some(Some("sub".into())));
    }

    #[test]
    fn resolves_cd_inside_existing_folders() {
        let dir = std::env::temp_dir().join(format!("neonote-term-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let base = dunce_canonical(&dir).unwrap();
        assert_eq!(resolve_cd(&base, "sub", None).unwrap(), base.join("sub"));
        assert_eq!(resolve_cd(&base.join("sub"), "..", None).unwrap(), base);
        assert!(resolve_cd(&base, "none", None).is_err());
        assert_eq!(resolve_cd(&base, "~", Some(&base)).unwrap(), base);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn caps_long_output_on_a_char_boundary() {
        assert_eq!(cap_output("abc".into(), 10, false), "abc");
        let s = cap_output("あいう".into(), 4, true); // 「あ」は 3 バイト: 4 バイト目は文字の途中
        assert!(s.starts_with("あ\n... (output too long"), "{s}");
    }

    #[test]
    fn appends_the_next_prompt() {
        let cwd = Path::new("/w");
        assert_eq!(after_output("a", cwd), "a\n/w> ");
        assert_eq!(after_output("a\n", cwd), "a\n/w> ");
        assert_eq!(after_output("", cwd), "/w> ");
    }
}
