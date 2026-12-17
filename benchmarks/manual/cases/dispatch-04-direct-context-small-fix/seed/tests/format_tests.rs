use fmt_util::format::{format_bytes, format_duration_ms};

#[test]
fn formats_sub_second_and_exact_seconds() {
    assert_eq!(format_duration_ms(0), "0ms");
    assert_eq!(format_duration_ms(250), "250ms");
    assert_eq!(format_duration_ms(1234), "1.234s");
}

#[test]
fn formats_byte_sizes() {
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KiB");
}
