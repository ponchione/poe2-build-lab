//! Module doc stays.

//// Banner comment stripped.

/// CLI help doc stays.
pub fn compute(x: i32) -> i32 {
    // inline comment stripped
    let url = "https://poe2db.tw//not-a-comment";
    let _ = url;
    // SAFETY: kept directive
    let y = x /* mid-line stripped */ + 1;
    y // trailing stripped
}
