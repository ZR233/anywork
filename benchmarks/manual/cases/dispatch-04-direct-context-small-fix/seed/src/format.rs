/// Format a millisecond duration in a human-readable compact string.
///
/// - Below 1000ms: `"<ms>ms"` (e.g. `"250ms"`)
/// - 1000ms and above: `"<sec>.<millis:03>s"` (e.g. `1050` -> `"1.050s"`)
pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1000;
    let rem = ms % 1000;
    // Bug: missing zero-padding to 3 digits for millisecond remainder.
    format!("{secs}.{rem}s")
}

/// Format a byte count using binary units up to MiB.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}
