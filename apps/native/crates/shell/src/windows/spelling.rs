//! Spelling on Windows: the system's spell checker (`ISpellChecker`, the
//! one Windows' own text controls use), in the user's language, as
//! `NSSpellChecker` is on macOS. Ranges are UTF-16 units, as an
//! `NSString`'s. Words learned here go to the user's Windows dictionary,
//! shared with other apps, as macOS's Learn Spelling does.
use windows::Win32::Globalization::{
    CORRECTIVE_ACTION_NONE, GetUserDefaultLocaleName, ISpellChecker, ISpellCheckerFactory,
    SpellCheckerFactory,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::core::{HSTRING, PWSTR};

thread_local! {
    /// The checker for the user's language, made on first use; `None` when
    /// Windows has none for it (nor for US English).
    static CHECKER: Option<ISpellChecker> = checker();
}

fn checker() -> Option<ISpellChecker> {
    // SAFETY: COM calls on the main thread, which GPUI initialised for OLE;
    // the locale buffer is as long as the call is told.
    unsafe {
        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut name = [0u16; 85];
        let len = GetUserDefaultLocaleName(&mut name).max(1) as usize - 1;
        let user = String::from_utf16_lossy(&name[..len]);
        [user.as_str(), "en-US"].into_iter().find_map(|tag| {
            let tag = HSTRING::from(tag);
            factory
                .IsSupported(&tag)
                .is_ok_and(|b| b.as_bool())
                .then(|| factory.CreateSpellChecker(&tag).ok())
                .flatten()
        })
    }
}

/// The misspelled words of `text`, as UTF-16 ranges (start, end).
pub fn misspelled(text: &str) -> Vec<(usize, usize)> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    CHECKER.with(|checker| {
        let Some(checker) = checker else {
            return Vec::new();
        };
        let mut ranges = Vec::new();
        // SAFETY: COM calls on the thread that made the checker; each error
        // is read once and released by its wrapper.
        unsafe {
            let Ok(errors) = checker.Check(&HSTRING::from(text)) else {
                return ranges;
            };
            loop {
                let mut error = None;
                if errors.Next(&mut error).is_err() {
                    break;
                }
                let Some(error) = error else {
                    break;
                };
                if error.CorrectiveAction().is_ok_and(|a| a == CORRECTIVE_ACTION_NONE) {
                    continue;
                }
                if let (Ok(start), Ok(length)) = (error.StartIndex(), error.Length()) {
                    ranges.push((start as usize, (start + length) as usize));
                }
            }
        }
        ranges
    })
}

/// What `word` may have meant, best first.
pub fn guesses(word: &str) -> Vec<String> {
    CHECKER.with(|checker| {
        let Some(checker) = checker else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // SAFETY: COM calls on the checker's thread; each string the
        // enumerator hands over is read, then freed with the COM allocator.
        unsafe {
            let Ok(list) = checker.Suggest(&HSTRING::from(word)) else {
                return out;
            };
            loop {
                let mut one = [PWSTR::null()];
                let mut fetched = 0u32;
                if list.Next(&mut one, Some(&mut fetched)).is_err() || fetched == 0 {
                    break;
                }
                if let Ok(s) = one[0].to_string() {
                    out.push(s);
                }
                CoTaskMemFree(Some(one[0].0 as _));
            }
        }
        out
    })
}

/// Learn Spelling: `word` is never marked again.
pub fn learn(word: &str) {
    CHECKER.with(|checker| {
        if let Some(checker) = checker {
            // SAFETY: a COM call on the checker's thread.
            let _ = unsafe { checker.Add(&HSTRING::from(word)) };
        }
    });
}

/// Ignore Spelling: `word` is not marked again while Powermove runs.
pub fn ignore(word: &str) {
    CHECKER.with(|checker| {
        if let Some(checker) = checker {
            // SAFETY: a COM call on the checker's thread.
            let _ = unsafe { checker.Ignore(&HSTRING::from(word)) };
        }
    });
}

/// The UTF-16 range `start..end` of `text`, as a string.
pub fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[start.min(units.len())..end.min(units.len())])
}
