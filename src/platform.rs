// OS 別の処理（ブラウザ起動・フォルダを開く・シェル実行）をここに集める。
// Windows 側は Linux 上でビルド確認できていない（README 参照）。
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

pub const HOMEPAGE: &str = "https://nemonowa.github.io/";

pub fn is_http_url(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://"))
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// URL 用のパーセントエンコード（Java の URLEncoder 相当: 空白は `+`）。
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 選択文字列から開く URL を決める。URL ならそのまま、それ以外は Google 検索、空ならホームページ。
pub fn search_url(selected: &str) -> String {
    let s = selected.trim();
    if s.is_empty() {
        HOMEPAGE.to_string()
    } else if is_http_url(s) {
        s.to_string()
    } else {
        format!("https://www.google.com/search?q={}", percent_encode(s))
    }
}

/// 「フォントを選ぶ」ダイアログの初期フォルダ（ユーザーフォントのフォルダ）。
/// Windows: `%USERPROFILE%\AppData\Local\Microsoft\Windows\Fonts`（Java 版と同じ）、
/// macOS: `~/Library/Fonts`、それ以外: `~/.local/share/fonts`。無ければホーム。
pub fn font_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)?;
    Some(font_dir_in(&home))
}

fn font_dir_in(home: &Path) -> PathBuf {
    let dir = if cfg!(target_os = "windows") {
        home.join("AppData").join("Local").join("Microsoft").join("Windows").join("Fonts")
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Fonts")
    } else {
        home.join(".local").join("share").join("fonts")
    };
    if dir.is_dir() { dir } else { home.to_path_buf() }
}

fn spawn_detached(mut cmd: Command) -> io::Result<()> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    // 終了を待って回収だけする（画面は待たない）
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Windows では System32 の curl.exe を絶対パスで呼ぶ（同じフォルダや PATH の先に置かれた curl.exe を拾わない）。
fn curl_program() -> std::ffi::OsString {
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let p = Path::new(&root).join("System32").join("curl.exe");
            if p.is_file() {
                return p.into_os_string();
            }
        }
    }
    "curl".into()
}

/// OS の `curl` を、シェルを通さず窓を出さずに走らせる（依存を増やさないため、HTTP の部品は持たない）。
/// http(s) 以外・大きすぎるもの（32 MiB 超）・20 秒を超えるものは失敗にする。`out` が None なら中身を標準出力で受け取る。
fn curl(url: &str, out: Option<&Path>) -> io::Result<Vec<u8>> {
    curl_limited(url, out, 20, 32 << 20)
}

/// `curl` の、時間（秒）と大きさ（バイト）の上限を決めて走らせる形。
fn curl_limited(url: &str, out: Option<&Path>, max_secs: u32, max_bytes: u64) -> io::Result<Vec<u8>> {
    curl_run(url, out, max_secs, max_bytes, "=http,https")
}

/// `proto` は curl の --proto と --proto-redir に渡す（転送先で http に落とされないように、両方に同じものを渡す）。
fn curl_run(url: &str, out: Option<&Path>, max_secs: u32, max_bytes: u64, proto: &str) -> io::Result<Vec<u8>> {
    if !is_http_url(url) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, crate::lang::tr("http(s) の URL ではありません", "Not an http(s) URL")));
    }
    let mut cmd = Command::new(curl_program());
    cmd.args(["-fsSL", "--proto", proto, "--proto-redir", proto, "-A", "NeoNote"]);
    cmd.arg("--max-time").arg(max_secs.to_string()).arg("--max-filesize").arg(max_bytes.to_string());
    if let Some(dest) = out {
        cmd.arg("-o").arg(dest);
    }
    cmd.args(["--url", url]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let result = cmd.output().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            io::Error::new(io::ErrorKind::NotFound, crate::lang::tr("curl が見つかりません（インターネットから読むには curl が必要です）", "curl not found (curl is needed to read from the internet)"))
        } else {
            e
        }
    })?;
    if result.status.success() {
        Ok(result.stdout)
    } else {
        if let Some(dest) = out {
            let _ = std::fs::remove_file(dest);
        }
        let msg = String::from_utf8_lossy(&result.stderr).trim().to_string();
        Err(io::Error::other(if msg.is_empty() { crate::lang::tr("ダウンロードに失敗しました", "Download failed").to_string() } else { msg }))
    }
}

/// URL の画像を `dest` に保存する。
pub fn download(url: &str, dest: &Path) -> io::Result<()> {
    curl(url, Some(dest)).map(|_| ())
}

/// 新しい版の配布ファイルを `dest` に保存する（大きく遅いことがあるので、上限を広げる: 10 分・256 MiB）。
pub fn download_release(url: &str, dest: &Path) -> io::Result<()> {
    if !url.starts_with("https://") {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, crate::lang::tr("https の URL ではありません", "Not an https URL")));
    }
    curl_run(url, Some(dest), 600, 256 << 20, "=https").map(|_| ())
}

/// URL の中身を文字として読む。
pub fn fetch_text(url: &str) -> io::Result<String> {
    curl(url, None).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 既定のブラウザで URL を開く。シェルを通さないので `&` などを含んでも安全。
pub fn open_url(url: &str) -> io::Result<()> {
    if !is_http_url(url) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, if crate::lang::is_en() { format!("Not an http(s) URL: {url}") } else { format!("http(s) の URL ではありません: {url}") }));
    }
    #[cfg(target_os = "windows")]
    let cmd = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    };
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    spawn_detached(cmd)
}

/// Exec 行用に引用符で囲む。Desktop Entry 仕様では 2 段階: Exec の引用（`"` `` ` `` `$` `\` をバックスラッシュで逃がし、
/// `%` は `%%`）をしてから、値全体に文字列の逃がし（`\` → `\\`、改行・タブ → `\n` `\t`）をかける。
#[cfg(any(unix, test))]
fn desktop_exec_quote(s: &str) -> String {
    let mut exec = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                exec.push('\\');
                exec.push(c);
            }
            '%' => exec.push_str("%%"),
            _ => exec.push(c),
        }
    }
    exec.push('"');
    let mut out = String::with_capacity(exec.len());
    for c in exec.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(any(unix, test))]
fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=NeoNote\nComment=Light, fast, clickless plain text editor\nExec={} %F\nTerminal=false\nCategories=Utility;TextEditor;\nMimeType=text/plain;\n",
        desktop_exec_quote(&exe.to_string_lossy())
    )
}

/// デスクトップに NeoNote のショートカットを作り、作ったファイルの場所を返す。
/// Linux: `NeoNote.desktop` を書く。Windows: PowerShell で `.lnk` を作る。macOS は未対応。
pub fn make_shortcut() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    make_shortcut_for(&exe)
}

#[cfg(target_os = "windows")]
fn make_shortcut_for(exe: &Path) -> io::Result<PathBuf> {
    // 保存先のデスクトップは OS に聞く（OneDrive 配下に移されていても正しい）
    let script = format!(
        "$d=[Environment]::GetFolderPath('Desktop');$p=Join-Path $d 'NeoNote.lnk';\
         $s=(New-Object -ComObject WScript.Shell).CreateShortcut($p);\
         $s.TargetPath='{}';$s.WorkingDirectory='{}';$s.Save();Write-Output $p",
        exe.display().to_string().replace('\'', "''"),
        exe.parent().map(|p| p.display().to_string()).unwrap_or_default().replace('\'', "''")
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

#[cfg(target_os = "macos")]
fn make_shortcut_for(_exe: &Path) -> io::Result<PathBuf> {
    Err(io::Error::new(io::ErrorKind::Unsupported, crate::lang::tr("macOS ではまだ対応していません", "Not yet supported on macOS")))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn make_shortcut_for(exe: &Path) -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, crate::lang::tr("HOME が未設定です", "HOME is not set")))?;
    let desktop = home.join("Desktop");
    let dir = if desktop.is_dir() { desktop } else { home };
    write_desktop_entry(&dir, exe)
}

#[cfg(unix)]
fn write_desktop_entry(dir: &Path, exe: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("NeoNote.desktop");
    std::fs::write(&path, desktop_entry(exe))?;
    // 実行可能にしておく（デスクトップ環境によっては必要）
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// `values` を HKCU の `prefix` の下へ書く（`prefix` はテストで別の場所へ書くため。ふだんは空）。
#[cfg(windows)]
fn write_registry(prefix: &str, values: &[crate::neo::assoc::Value]) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegSetKeyValueW(root: isize, key: *const u16, name: *const u16, kind: u32, data: *const c_void, len: u32) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const REG_SZ: u32 = 1;
    let wide = |s: &str| -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain([0]).collect() };
    for v in values {
        let (key, name, data) = (wide(&format!("{prefix}{}", v.key)), wide(&v.name), wide(&v.data));
        // SAFETY: どれも 0 で終わる UTF-16 で、呼び出しの間は生きている。長さはバイト数（終わりの 0 を含む）
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
        if r != 0 {
            return Err(io::Error::from_raw_os_error(r));
        }
    }
    Ok(())
}

/// `types` のうち、まだ NeoNote の登録（種類ごとのアイコン付き）で開くようになっていない数。
#[cfg(windows)]
pub fn types_left(types: &[String]) -> usize {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shlwapi")]
    extern "system" {
        fn AssocQueryStringW(flags: u32, what: i32, assoc: *const u16, extra: *const u16, out: *mut u16, len: *mut u32) -> i32;
    }
    const ASSOCSTR_PROGID: i32 = 20;
    let now = |ext: &str| {
        let key: Vec<u16> = std::ffi::OsStr::new(&format!(".{ext}")).encode_wide().chain([0]).collect();
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: key は 0 で終わる。書き込みは len（文字数）まで
        let r = unsafe { AssocQueryStringW(0, ASSOCSTR_PROGID, key.as_ptr(), std::ptr::null(), buf.as_mut_ptr(), &mut len) };
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        (r == 0).then(|| String::from_utf16_lossy(&buf[..end]))
    };
    types.iter().filter(|e| now(e).as_deref() != Some(&crate::neo::assoc::id_of(e))).count()
}

#[cfg(not(windows))]
pub fn types_left(_types: &[String]) -> usize {
    0
}

/// `list` を HKCU の `prefix` の下から消す。もう無い物は、消えたのと同じに扱う。
#[cfg(windows)]
fn clean_registry(prefix: &str, list: &[crate::neo::assoc::Removal]) -> io::Result<()> {
    use crate::neo::assoc::Removal;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegDeleteTreeW(root: isize, key: *const u16) -> i32;
        fn RegDeleteKeyValueW(root: isize, key: *const u16, name: *const u16) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    let wide = |s: &str| -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain([0]).collect() };
    for x in list {
        // SAFETY: どれも 0 で終わる UTF-16 で、呼び出しの間は生きている
        let r = match x {
            Removal::Key(k) => unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&format!("{prefix}{k}")).as_ptr()) },
            Removal::Value(k, n) => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(&format!("{prefix}{k}")).as_ptr(), wide(n).as_ptr()) },
        };
        if r != 0 && r != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(r));
        }
    }
    Ok(())
}

/// NeoNote を、`types` のファイルを開くソフトの候補として Windows に登録し、`dropped` の登録を消す。
#[cfg(windows)]
pub fn register_types(types: &[String], dropped: &[String], icon: &dyn Fn(Option<&str>) -> String) -> io::Result<()> {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, a: *const c_void, b: *const c_void);
    }
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    if !types.is_empty() {
        let exe = std::env::current_exe()?;
        write_registry("", &crate::neo::assoc::values(&exe.to_string_lossy(), types, icon, crate::lang::is_en()))?;
    }
    clean_registry("", &crate::neo::assoc::removals(dropped, types.is_empty()))?;
    // エクスプローラーに、アイコンを読み直させる
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null()) };
    Ok(())
}

#[cfg(not(windows))]
pub fn register_types(types: &[String], dropped: &[String], icon: &dyn Fn(Option<&str>) -> String) -> io::Result<()> {
    let _ = (crate::neo::assoc::values("", types, icon, false), crate::neo::assoc::removals(dropped, false));
    Err(io::Error::new(io::ErrorKind::Unsupported, crate::lang::tr("Windows だけの機能です", "Windows only")))
}

/// Windows の「既定のアプリ」の、NeoNote の画面を開く。
pub fn open_default_apps() -> io::Result<()> {
    let mut c = Command::new("explorer");
    c.arg(format!("ms-settings:defaultapps?registeredAppUser={}", crate::neo::assoc::APP));
    spawn_detached(c)
}

/// フォルダをファイルマネージャで開く。
pub fn open_folder(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    spawn_detached(cmd)
}

/// ファイルマネージャで、そのファイル（フォルダ）を選んだ状態で開く。Windows 以外は、入っているフォルダを開く。
pub fn reveal(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        // 「/select,"パス"」とそのまま渡す。Command::arg は空白を含む引数を丸ごと " で囲むので、explorer が /select を読めず
        // ドキュメントのフォルダを開いてしまう。区切りも \ にそろえる（/ のままだと選べない）
        let p = path.to_string_lossy().replace('/', "\\");
        c.raw_arg(format!("/select,\"{p}\""));
        spawn_detached(c)
    }
    #[cfg(not(target_os = "windows"))]
    open_folder(path.parent().unwrap_or(path))
}

/// ファイル・フォルダをごみ箱へ移す（元に戻せる消し方）。Windows 以外は対応していない。
#[cfg(windows)]
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    #[allow(non_snake_case)]
    struct SHFILEOPSTRUCTW {
        hwnd: *mut std::ffi::c_void,
        wFunc: u32,
        pFrom: *const u16,
        pTo: *const u16,
        fFlags: u16,
        fAnyOperationsAborted: i32,
        hNameMappings: *mut std::ffi::c_void,
        lpszProgressTitle: *const u16,
    }
    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(op: *mut SHFILEOPSTRUCTW) -> i32;
    }
    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;
    // ゴミ箱に入らない（大きすぎる・ネットワークのドライブなど）ときは、完全に消す前に確かめる
    // （FOF_NOCONFIRMATION のこの場合だけを打ち消す。断ると fAnyOperationsAborted が立ち、下で失敗として返る）
    const FOF_WANTNUKEWARNING: u16 = 0x4000;
    // 終わりは NUL 2 つ（複数のパスを並べる形式）
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 {
        return Err(io::Error::other(format!("SHFileOperation: 0x{r:X}")));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn move_to_trash(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "trash is supported only on Windows"))
}

/// シェルの出力を文字にする。UTF-8 でなければ Windows-31J として読む（日本語の Windows の cmd の出力）。改行は LF にそろえる。
fn shell_text(b: &[u8]) -> String {
    use crate::neo::encoding::Encoding;
    Encoding::Utf8.decode(b).or_else(|_| Encoding::Windows31J.decode(b)).unwrap_or_else(|_| String::from_utf8_lossy(b).into_owned()).replace("\r\n", "\n")
}

/// コマンドを待つ上限（秒）。`ping -t` や `tail -f` のような終わらないコマンドでタブが戻らなくならないように。
const RUN_MAX_SECS: u64 = 300;
/// 受け取る出力の上限（標準出力と標準エラーの合計）。`yes` のようなコマンドでメモリを使い切らないように。
const RUN_MAX_BYTES: usize = 16 << 20;

/// 文字列をシェルのコマンドとして実行し、標準出力と標準エラーをまとめて返す（終わるまで待つ）。
/// `cwd` のフォルダで実行する。入力は渡さない（入力を待つコマンドはすぐ終わる）。
/// RUN_MAX_SECS を過ぎるか、出力が RUN_MAX_BYTES を超えたら、子のプロセスごと止めて、そこまでの出力に印を付けて返す。
/// GUI を塞がないよう、呼び出し側でスレッドに載せること。
pub fn run_shell(command: &str, cwd: &Path) -> io::Result<String> {
    run_shell_limited(command, cwd, std::time::Duration::from_secs(RUN_MAX_SECS), RUN_MAX_BYTES)
}

fn run_shell_limited(command: &str, cwd: &Path, max_time: std::time::Duration, max_bytes: usize) -> io::Result<String> {
    use std::io::Read;
    use std::sync::{atomic::{AtomicBool, AtomicUsize, Ordering}, mpsc, Arc};
    #[cfg(target_os = "windows")]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.arg("/c").raw_arg(command).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        c
    };
    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(command);
        c.process_group(0); // 止めるとき、シェルが起こした子もまとめて止められるように
        c
    };
    let mut child = cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let total = Arc::new(AtomicUsize::new(0));
    let over = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let reader = |mut r: Box<dyn Read + Send>, is_err: bool| {
        let (total, over, tx) = (total.clone(), over.clone(), tx.clone());
        thread::spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let before = total.fetch_add(n, Ordering::Relaxed);
                let room = max_bytes.saturating_sub(before);
                out.extend_from_slice(&buf[..n.min(room)]);
                if before + n > max_bytes {
                    over.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let _ = tx.send((is_err, out));
        });
    };
    if let Some(o) = child.stdout.take() {
        reader(Box::new(o), false);
    }
    if let Some(e) = child.stderr.take() {
        reader(Box::new(e), true);
    }
    drop(tx);
    let started = std::time::Instant::now();
    let mut stopped = None;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            // 出力の上限で読むのをやめると、管が閉じて子が自分で終わる（Unix の SIGPIPE）。止めたのと同じに扱う
            if over.load(Ordering::Relaxed) {
                stopped = Some(crate::lang::tr("出力が多すぎるため止めました", "Stopped: too much output"));
                break None;
            }
            break Some(st);
        }
        let why = if over.load(Ordering::Relaxed) {
            Some(crate::lang::tr("出力が多すぎるため止めました", "Stopped: too much output"))
        } else if started.elapsed() >= max_time {
            Some(crate::lang::tr("時間がかかりすぎるため止めました", "Stopped: took too long"))
        } else {
            None
        };
        if let Some(w) = why {
            kill_tree(&mut child);
            let _ = child.wait();
            stopped = Some(w);
            break None;
        }
        thread::sleep(std::time::Duration::from_millis(30));
    };
    // 出力を受け取る（子の子が出力をつかんだまま残っていても、待ち続けない）
    let (mut out, mut err) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        match rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok((false, b)) => out = b,
            Ok((true, b)) => err = b,
            Err(_) => break,
        }
    }
    let mut text = shell_text(&out);
    text.push_str(&shell_text(&err));
    if let Some(w) = stopped {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("[{w}]\n"));
    } else if let Some(st) = status.filter(|st| !st.success()) {
        if let Some(code) = st.code() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("[exit code {code}]\n"));
        }
    }
    Ok(text)
}

/// シェルと、シェルが起こした子を止める。
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let taskkill = std::env::var_os("SystemRoot").map(|r| Path::new(&r).join("System32").join("taskkill.exe")).filter(|p| p.is_file());
        if let Some(t) = taskkill {
            let _ = Command::new(t).args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(0x0800_0000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // process_group(0) で、シェルの番号がそのまま組の番号になっている
        let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
}

/// バイナリに埋め込んだ既定フォント（NeoFont）。OS は名前でフォントを選ぶので、インストールされた NeoFont と
/// 重ならないよう、中の名前は「NeoFont NeoNote」にしてある。差し替える時も、この名前にする。
static BUNDLED_FONT: &[u8] = include_bytes!("../assets/NeoFont.ttf");

/// NeoNote が自分で作るファイル（キャッシュ・取り出し・変換した画像など）を置くフォルダ。
/// 設定と同じフォルダ（`%APPDATA%\neonote`、持ち歩き用なら exe の隣の `neonote`）の `cache/<kind>`。
/// 設定のフォルダが決まらない時と、テストの時だけ OS の一時フォルダ（`neonote_<kind>`）を使う。
pub fn cache_dir(kind: &str) -> PathBuf {
    #[cfg(not(test))]
    if let Some(d) = crate::neo::config::path().and_then(|p| p.parent().map(|d| d.join("cache").join(kind))) {
        if std::fs::create_dir_all(&d).is_ok() {
            return d;
        }
    }
    let d = std::env::temp_dir().join(format!("neonote_{kind}"));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 埋め込みフォントをディスクに書き出して、そのパスを返す。
/// FLTK はメモリからフォントを読めない（ファイルのパスが要る）ため、`cache_dir("font")` に展開する。
/// 同じ内容が既にあれば書き直さない（2 回目以降の起動を速くする）。
pub fn bundled_font_path() -> io::Result<PathBuf> {
    bundled_font_in(&cache_dir("font"))
}

/// 起動時の掃除（起動を待たせないよう別のスレッドで）。
/// `cache/` の中で 1 日より古い物を消す（同時に動いている別のウィンドウの物を消さないよう、古さで決める）。
/// 以前の版が OS の一時フォルダに置いた物（neonote-font-<版>・neonote_preview・neonote_map・neonote-ext-<番号>・
/// URL から落とした画像 neonote-<番号>-<時刻>.*）も消す。
pub fn cleanup_cache() {
    std::thread::spawn(|| {
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        let old = |p: &Path| {
            std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e > day)
        };
        let remove = |p: &Path| {
            let _ = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        };
        let config_dir = crate::neo::config::path().and_then(|p| p.parent().map(Path::to_path_buf));
        // 動いているウィンドウ（待ち受けのファイルがある）の展開先 `extract/<番号>`・`download/<番号>-…` は、
        // 古くても消さない（何日も開いたままの窓が使っている）
        let mut live = config_dir.as_deref().map(crate::neo::ipc::registered_pids).unwrap_or_default();
        live.insert(std::process::id());
        let in_use = |name: &str| name.split(['-', '.']).next().and_then(|n| n.parse::<u32>().ok()).is_some_and(|pid| live.contains(&pid));
        if let Some(root) = config_dir.map(|d| d.join("cache")) {
            for kind in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                if kind.file_name() == "font" {
                    continue;
                }
                let per_process = kind.file_name() == "extract" || kind.file_name() == "download";
                for e in std::fs::read_dir(kind.path()).into_iter().flatten().flatten() {
                    if per_process && in_use(&e.file_name().to_string_lossy()) {
                        continue;
                    }
                    if old(&e.path()) {
                        remove(&e.path());
                    }
                }
            }
        }
        for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let legacy_font = name.starts_with("neonote-font-");
            let legacy = name == "neonote_preview" || name == "neonote_map" || is_legacy_temp_name(&name);
            if legacy_font || (legacy && old(&e.path())) {
                remove(&e.path());
            }
        }
    });
}

/// `neonote-ext-<数字>`・`neonote-<数字>-<数字>.<拡張子>`（以前の版が一時フォルダに置いた物）か。
fn is_legacy_temp_name(name: &str) -> bool {
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = name.strip_prefix("neonote-ext-") {
        return digits(rest);
    }
    let Some(rest) = name.strip_prefix("neonote-") else { return false };
    let stem = rest.split('.').next().unwrap_or("");
    let mut it = stem.split('-');
    matches!((it.next(), it.next(), it.next()), (Some(a), Some(b), None) if digits(a) && digits(b)) && rest.contains('.')
}

/// 同梱フォントを `dir` に置き、そのパスを返す。名前に版と大きさを入れ、同じ名前で同じ大きさのファイルがあれば
/// そのまま使う（起動のたびに約 10 MB を読んで比べない。書くのは一時ファイル→リネームなので、書きかけは残らない）。
fn bundled_font_in(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join(format!("NeoFont-{}-{}.ttf", env!("CARGO_PKG_VERSION"), BUNDLED_FONT.len()));
    if std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == BUNDLED_FONT.len() as u64) {
        return Ok(path);
    }
    // 前の版が置いたフォントは、しばらく使われていなければ消す（動いている古い版が読んでいるかもしれないので、すぐには消さない）
    let week = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let stale = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > week);
        if name.starts_with("NeoFont") && name.ends_with(".ttf") && e.path() != path && stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
    std::fs::create_dir_all(dir)?;
    // 一時ファイル→リネーム（同時に起動した別のプロセスに、書きかけを読ませない）
    let tmp = dir.join(format!("NeoFont.ttf.{}.tmp", std::process::id()));
    std::fs::write(&tmp, BUNDLED_FONT)?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        // 別プロセスが先に置いていた（Windows では上書きリネームが失敗しうる）なら、それを使う
        if !std::fs::metadata(&path).is_ok_and(|m| m.len() == BUNDLED_FONT.len() as u64) {
            return Err(e);
        }
    }
    Ok(path)
}

/// 時刻を、この PC の時間帯で `YYYY-MM-DD HH:MM` にする（日時の部品を足さないため、OS の関数を直接呼ぶ）。
pub fn local_datetime(t: std::time::SystemTime) -> String {
    let secs = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => return String::new(),
    };
    match local_fields(secs) {
        Some((y, mo, d, h, mi)) => format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"),
        None => String::new(),
    }
}

/// この PC の時間帯の、UTC からのずれ（秒。`secs` の時点。分の単位）。
pub fn local_offset(secs: i64) -> Option<i64> {
    let (y, mo, d, h, mi) = local_fields(secs)?;
    let local = crate::neo::textconv::days_from_civil(y as i64, mo, d) * 86_400 + h as i64 * 3600 + mi as i64 * 60;
    Some(local - secs.div_euclid(60) * 60)
}

#[cfg(windows)]
fn local_fields(secs: i64) -> Option<(i32, u32, u32, u32, u32)> {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToLocalFileTime(ft: *const FileTime, local: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
    }
    // FILETIME は 1601-01-01 からの 100 ナノ秒単位
    // 1601 年より前・遠すぎる未来は表せない（桁あふれで別の日時にしない）
    let ticks = u64::try_from(secs.checked_add(11_644_473_600)?).ok()?.checked_mul(10_000_000)?;
    let ft = FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
    let mut local = FileTime { low: 0, high: 0 };
    let mut st = SystemTime::default();
    let ok = unsafe { FileTimeToLocalFileTime(&ft, &mut local) != 0 && FileTimeToSystemTime(&local, &mut st) != 0 };
    ok.then_some((st.year as i32, st.month as u32, st.day as u32, st.hour as u32, st.minute as u32))
}

/// ウィンドウを、ほかのウィンドウより常に手前に出す（on）／戻す（off）。できたら true。
/// `handle` は FLTK の `raw_handle()`（Windows では HWND）。Windows 以外は今は対応していない（false）。
#[cfg(windows)]
pub fn set_topmost(handle: *mut std::ffi::c_void, on: bool) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn SetWindowPos(hwnd: *mut std::ffi::c_void, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    }
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    if handle.is_null() {
        return false;
    }
    unsafe { SetWindowPos(handle, if on { HWND_TOPMOST } else { HWND_NOTOPMOST }, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE) != 0 }
}

#[cfg(not(windows))]
pub fn set_topmost(_handle: *mut std::ffi::c_void, _on: bool) -> bool {
    false
}

/// 起動を頼んだ側（利用者が今操作したプロセス）から、頼まれた側が前面に出られるようにする（Windows）。
/// Windows は、前面を奪う動きを制限していて、これを呼ばないと、タスクバーが点滅するだけで前に出ない。
#[cfg(windows)]
pub fn allow_foreground_window() {
    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    const ASFW_ANY: u32 = u32::MAX;
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// プロセス `pid` の主の窓（見えていて、持ち主の無い一番上の窓）を前に出す（最小化されていれば戻す）。出せたら true。
/// ダブルクリックで起動された側は、利用者の操作で起動されたので前面を取る権利を持っている。頼んだ相手が自分で
/// 前に出ようとしても、その時には権利が切れていてタスクバーが点滅するだけのことがあるので、権利のある側から出す。
#[cfg(windows)]
pub fn bring_process_window_to_front(pid: u32) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindow(hwnd: isize, cmd: u32) -> isize;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    const GW_OWNER: u32 = 4;
    const SW_RESTORE: i32 = 9;
    struct Find {
        pid: u32,
        hwnd: isize,
    }
    extern "system" fn each(hwnd: isize, lparam: isize) -> i32 {
        // SAFETY: lparam は下で渡した &mut Find（EnumWindows が返るまで生きている）
        let f = unsafe { &mut *(lparam as *mut Find) };
        let mut owner_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut owner_pid) };
        if owner_pid == f.pid && unsafe { IsWindowVisible(hwnd) } != 0 && unsafe { GetWindow(hwnd, GW_OWNER) } == 0 {
            f.hwnd = hwnd;
            return 0; // 見つけた: 数えるのをやめる
        }
        1
    }
    let mut f = Find { pid, hwnd: 0 };
    unsafe { EnumWindows(each, &mut f as *mut Find as isize) };
    if f.hwnd == 0 {
        return false;
    }
    unsafe {
        if IsIconic(f.hwnd) != 0 {
            ShowWindow(f.hwnd, SW_RESTORE);
        }
        SetForegroundWindow(f.hwnd) != 0
    }
}

#[cfg(not(windows))]
pub fn bring_process_window_to_front(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn local_fields(secs: i64) -> Option<(i32, u32, u32, u32, u32)> {
    // struct tm の先頭 6 項目（秒・分・時・日・月・年）は どの OS でもこの並び。残りは余裕を持って確保する
    #[repr(C)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        rest: [i64; 8],
    }
    extern "C" {
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut tm = Tm { sec: 0, min: 0, hour: 0, mday: 0, mon: 0, year: 0, rest: [0; 8] };
    let r = unsafe { localtime_r(&secs, &mut tm) };
    (!r.is_null()).then(|| (tm.year + 1900, (tm.mon + 1) as u32, tm.mday as u32, tm.hour as u32, tm.min as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本物の関連付けには触らず、専用のキーの下に書いて読み返す（終わったら消す）。
    #[cfg(windows)]
    #[test]
    fn registry_values_are_written_as_text() {
        let root = format!(r"Software\NeoNoteTest{}", std::process::id());
        let vals = crate::neo::assoc::values(r"C:\あ b\neonote.exe", &["md".to_string()], &|e| format!("C:\\{}.ico", e.unwrap_or("x")), false);
        write_registry(&format!("{root}\\"), &vals).unwrap();
        let read = |key: &str| {
            let out = Command::new("reg").args(["query", &format!(r"HKCU\{root}\Software\{key}"), "/s"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let icon = read(r"Classes\NeoNote.md\DefaultIcon");
        let before = read(r"Classes\.md\OpenWithProgids");
        let dropped = clean_registry(&format!("{root}\\"), &crate::neo::assoc::removals(&["md".to_string()], true));
        let again = clean_registry(&format!("{root}\\"), &crate::neo::assoc::removals(&["md".to_string()], true));
        let after = read("");
        let _ = Command::new("reg").args(["delete", &format!(r"HKCU\{root}"), "/f"]).output();
        assert!(icon.contains("\"C:\\md.ico\""));
        assert!(before.contains("NeoNote.md"));
        assert!(dropped.is_ok() && again.is_ok());
        assert!(!after.contains("NeoNote.md") && !after.contains("Capabilities"), "{after}");
    }

    #[test]
    fn bundled_font_is_extracted_once_and_repaired() {
        let dir = std::env::temp_dir().join(format!("neonote_font_test_{}", std::process::id()));
        let p = bundled_font_in(&dir).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), BUNDLED_FONT);
        // 壊れていたら書き直す
        std::fs::write(&p, b"broken").unwrap();
        let p2 = bundled_font_in(&dir).unwrap();
        assert_eq!(std::fs::read(&p2).unwrap(), BUNDLED_FONT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_or_google_or_homepage() {
        assert_eq!(search_url("  https://example.com/a?b=1&c=2 "), "https://example.com/a?b=1&c=2");
        assert_eq!(search_url("httpfoo"), "https://www.google.com/search?q=httpfoo");
        assert_eq!(search_url("rust 日本語"), "https://www.google.com/search?q=rust+%E6%97%A5%E6%9C%AC%E8%AA%9E");
        assert_eq!(search_url("   "), HOMEPAGE);
        // 空白を含む「http…」は URL ではなく検索語として扱う
        assert!(search_url("http://a b").starts_with("https://www.google.com/search?q="));
    }

    #[test]
    fn font_dir_falls_back_to_home_when_missing() {
        let home = std::env::temp_dir().join("neonote_no_such_home_for_font_test");
        assert_eq!(font_dir_in(&home), home);
    }

    #[test]
    fn open_url_refuses_non_http() {
        assert!(open_url("file:///etc/passwd").is_err());
        assert!(open_url("calc.exe").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_captures_both_streams_and_exit_code() {
        assert_eq!(run_shell("echo hi", Path::new(".")).unwrap(), "hi\n");
        let t = run_shell("echo out; echo err 1>&2; exit 3", Path::new(".")).unwrap();
        assert!(t.contains("out") && t.contains("err") && t.contains("[exit code 3]"));
    }

    #[test]
    fn desktop_exec_is_quoted_and_escaped() {
        assert_eq!(desktop_exec_quote("/opt/my apps/neonote"), "\"/opt/my apps/neonote\"");
        // Exec の引用で \$ \" になり、文字列の逃がしで \ が \\ になる
        assert_eq!(desktop_exec_quote("/a/$b\"c"), r#""/a/\\$b\\"c""#);
        assert_eq!(desktop_exec_quote("/a\\b/100%"), r#""/a\\\\b/100%%""#);
        assert_eq!(desktop_exec_quote("/a\nb"), r#""/a\nb""#);
        let e = desktop_entry(Path::new("/opt/my apps/neonote"));
        assert!(e.contains("Exec=\"/opt/my apps/neonote\" %F\n") && e.starts_with("[Desktop Entry]\n"));
    }

    #[cfg(unix)]
    #[test]
    fn desktop_entry_file_is_written_executable() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("neonote-shortcut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = write_desktop_entry(&d, Path::new("/x/neonote")).unwrap();
        assert_eq!(p.file_name().unwrap(), "NeoNote.desktop");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(std::fs::read_to_string(&p).unwrap().contains("Exec=\"/x/neonote\" %F"));
    }
}

#[cfg(not(windows))]
pub fn allow_foreground_window() {}

#[cfg(all(test, not(target_os = "windows")))]
mod run_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn run_shell_stops_long_and_noisy_commands() {
        let dir = std::env::temp_dir();
        assert_eq!(run_shell_limited("echo hi", &dir, Duration::from_secs(10), 1 << 20).unwrap(), "hi\n");
        let t = std::time::Instant::now();
        let r = run_shell_limited("sleep 30", &dir, Duration::from_millis(300), 1 << 20).unwrap();
        assert!(t.elapsed() < Duration::from_secs(10), "止まらなかった");
        assert!(r.contains('['));
        let r = run_shell_limited("yes", &dir, Duration::from_secs(20), 1 << 16).unwrap();
        assert!(r.len() <= (1 << 16) + 200);
        assert!(r.trim_end().ends_with(']'));
        assert!(run_shell_limited("exit 3", &dir, Duration::from_secs(10), 1 << 20).unwrap().contains("[exit code 3]"));
    }
}
