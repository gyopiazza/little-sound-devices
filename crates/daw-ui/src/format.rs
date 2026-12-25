//! Levels and pan positions as text.

/// Format linear gain as decibels (`-inf`, `-6.0`, `+0.0`, `+3.5`).
pub fn format_db(gain: f32) -> String {
    if gain <= 0.0005 {
        "-inf".to_string()
    } else {
        let db = 20.0 * gain.log10();
        if db >= 0.0 {
            format!("+{db:.1}")
        } else {
            format!("{db:.1}")
        }
    }
}

/// Format stereo pan (`-1.0..=1.0`) as `50L`, `C`, `50R`.
pub fn format_pan(pan: f32) -> String {
    if pan.abs() < 0.02 {
        "C".to_string()
    } else if pan < 0.0 {
        format!("{}L", (-pan * 50.0).round() as i32)
    } else {
        format!("{}R", (pan * 50.0).round() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_db_and_pan() {
        assert_eq!(format_db(0.0), "-inf");
        assert_eq!(format_db(1.0), "+0.0");
        assert_eq!(format_pan(0.0), "C");
        assert_eq!(format_pan(-1.0), "50L");
        assert_eq!(format_pan(0.5), "25R");
    }
}
