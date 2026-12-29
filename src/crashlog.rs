// 落ちた時の記録。設定フォルダの `crash.txt` に、版・原因・直前の操作を書く（送信はしない）。
// 次の起動で `take` が読み、`crash-last.txt` に名前を変えて残す（1 件だけ）。
// Rust の異常終了（panic）はどの OS でも、FLTK などの中で落ちた物（不正なメモリ・0 除算など）は Windows だけ記録する。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const FILE: &str = "crash.txt";
const KEPT: &str = "crash-last.txt";

static DIR: OnceLock<PathBuf> = OnceLock::new();
/// もう書いた（記録の途中でまた落ちても、繰り返さない）。
static WRITTEN: AtomicBool = AtomicBool::new(false);

/// 記録を始める（起動の最初に 1 回）。設定フォルダが決まらなければ何もしない。
pub fn install() {
    let Some(dir) = crate::neo::config::path().and_then(|p| p.parent().map(Path::to_path_buf)) else { return };
    let _ = DIR.set(dir);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write(&info.to_string());
        before(info);
    }));
    #[cfg(windows)]
    native::install();
}

/// 記録の文。
fn report(cause: &str, when: &str, recent: &[String]) -> String {
    let mut s = format!("NeoNote {} (build {})\n{} {}\n{when}\n\n{cause}\n\n", crate::dev::VERSION, crate::dev::BUILD, std::env::consts::OS, std::env::consts::ARCH);
    s.push_str(crate::lang::tr("直前の動き（下が最後）:\n", "Last activity (latest at the bottom):\n"));
    for l in recent {
        s.push_str(l);
        s.push('\n');
    }
    s
}

fn write(cause: &str) {
    if WRITTEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(dir) = DIR.get() else { return };
    let when = crate::platform::local_datetime(std::time::SystemTime::now());
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(FILE), report(cause, &when, &crate::log::recent()));
}

/// 前回の記録があれば、その文と残した場所を返す（次からは返さない）。
pub fn take() -> Option<(String, PathBuf)> {
    take_from(DIR.get()?)
}

fn take_from(dir: &Path) -> Option<(String, PathBuf)> {
    let (new, kept) = (dir.join(FILE), dir.join(KEPT));
    if !new.is_file() {
        return None;
    }
    std::fs::rename(&new, &kept).ok()?; // いくつかのウィンドウが同時に起動しても、名前を変えられた 1 つだけが知らせる
    let b = std::fs::read(&kept).ok()?;
    Some((String::from_utf8_lossy(&b).into_owned(), kept))
}

#[cfg(windows)]
mod native {
    use std::ffi::c_void;

    /// EXCEPTION_RECORD の先頭（使う所だけ）。
    #[repr(C)]
    struct Record {
        code: u32,
        _flags: u32,
        _next: *mut Record,
        address: *mut c_void,
    }
    #[repr(C)]
    struct Pointers {
        record: *const Record,
        _context: *const c_void,
    }
    type Filter = unsafe extern "system" fn(*const Pointers) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetUnhandledExceptionFilter(f: Option<Filter>) -> Option<Filter>;
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }

    pub fn install() {
        unsafe {
            SetUnhandledExceptionFilter(Some(on_exception));
        }
    }

    /// 例外の名前（よくある物だけ）。
    pub fn name(code: u32) -> &'static str {
        match code {
            0xC000_0005 => "ACCESS_VIOLATION",
            0xC000_0094 => "INTEGER_DIVIDE_BY_ZERO",
            0xC000_00FD => "STACK_OVERFLOW",
            0xC000_001D => "ILLEGAL_INSTRUCTION",
            0xC000_0374 => "HEAP_CORRUPTION",
            _ => "EXCEPTION",
        }
    }

    unsafe extern "system" fn on_exception(p: *const Pointers) -> i32 {
        if !p.is_null() && !(*p).record.is_null() {
            let r = &*(*p).record;
            // 場所は exe の先頭からの距離で書く（起動のたびに置き場所が変わるため）
            let at = (r.address as usize).wrapping_sub(GetModuleHandleW(std::ptr::null()) as usize);
            super::write(&format!("{} (0x{:08x}) at exe+0x{at:x}", name(r.code), r.code));
        }
        0 // EXCEPTION_CONTINUE_SEARCH: Windows のふだんの処理（ダンプなど）に続ける
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_taken_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("neonote_crash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(take_from(&dir).is_none());
        let text = report("cause", "2026-12-29 10:00", &["open: a.txt".into(), "action: Save".into()]);
        assert!(text.contains(crate::dev::VERSION) && text.contains("cause") && text.trim_end().ends_with("action: Save"));
        std::fs::write(dir.join(FILE), &text).unwrap();
        let (got, kept) = take_from(&dir).unwrap();
        assert_eq!(got, text);
        assert!(kept.is_file());
        assert!(take_from(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
