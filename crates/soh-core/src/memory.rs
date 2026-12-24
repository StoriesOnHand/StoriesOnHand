//! Process memory accounting from Linux `/proc/self/status`.
//!
//! Used by the periodic memory log line and the `/health` payload so RSS
//! growth is visible to monitoring instead of showing up only as an OOM kill.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct MemoryStats {
    /// Resident set size in KiB (`VmRSS`).
    pub rss_kb: u64,
    /// Peak resident set size in KiB (`VmHWM`).
    pub peak_rss_kb: u64,
    /// OS thread count.
    pub threads: u64,
}

impl MemoryStats {
    pub fn rss_mb(&self) -> f64 {
        (self.rss_kb as f64 / 1024.0 * 10.0).round() / 10.0
    }

    pub fn peak_rss_mb(&self) -> f64 {
        (self.peak_rss_kb as f64 / 1024.0 * 10.0).round() / 10.0
    }
}

fn leading_number(value: &str) -> u64 {
    value
        .trim()
        .split_whitespace()
        .next()
        .and_then(|token| token.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Current process memory and thread count. Returns zeroes when
/// `/proc/self/status` is unavailable (non-Linux builds).
pub fn stats() -> MemoryStats {
    let mut out = MemoryStats::default();
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return out;
    };
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            out.rss_kb = leading_number(value);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            out.peak_rss_kb = leading_number(value);
        } else if let Some(value) = line.strip_prefix("Threads:") {
            out.threads = leading_number(value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_values_and_reads_self() {
        assert_eq!(leading_number("  123456 kB\n"), 123456);
        assert_eq!(leading_number(" 8\n"), 8);
        assert_eq!(leading_number("garbage"), 0);
        let s = stats();
        // Linux always reports a non-zero RSS for a running process.
        #[cfg(target_os = "linux")]
        assert!(s.rss_kb > 0 && s.threads >= 1, "{s:?}");
    }
}
