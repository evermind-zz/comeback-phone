//! Shared local timestamp formatting for UI and terminal logs.

/// Log timestamp format: `2026-12-10 12:34:56`.
pub const LOG_TIMESTAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Current local date and time in [`LOG_TIMESTAMP_FORMAT`].
pub fn log_timestamp_now() -> String {
    chrono::Local::now()
        .format(LOG_TIMESTAMP_FORMAT)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_has_expected_shape() {
        let ts = log_timestamp_now();
        let bytes = ts.as_bytes();
        assert_eq!(ts.len(), 19);
        assert_eq!(bytes[4], b'-');
        assert_eq!(bytes[7], b'-');
        assert_eq!(bytes[10], b' ');
        assert_eq!(bytes[13], b':');
        assert_eq!(bytes[16], b':');
        assert!(ts
            .chars()
            .enumerate()
            .all(|(i, c)| c.is_ascii_digit() || matches!(i, 4 | 7 | 10 | 13 | 16)));
    }
}
