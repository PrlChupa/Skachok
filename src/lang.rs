//! Два языка интерфейса: tr!("по-русски", "in English") возвращает нужную строку.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn english() -> bool {
    ENGLISH.load(Relaxed)
}

pub fn set_english(on: bool) {
    ENGLISH.store(on, Relaxed);
}

/// Русская Windows — русский, любая другая — английский.
pub fn use_system() {
    const RUSSIAN: u16 = 0x19;
    set_english(unsafe { GetUserDefaultUILanguage() } & 0x3FF != RUSSIAN);
}

#[macro_export]
macro_rules! tr {
    ($ru:literal, $en:literal $(, $arg:expr)*) => {
        if $crate::lang::english() { format!($en $(, $arg)*) } else { format!($ru $(, $arg)*) }
    };
}
