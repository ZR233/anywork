use pl_output::OutputExcerpt;

#[test]
fn project_keeps_byte_budget_original_length_and_single_omission() {
    for (head, tail, gap) in [
        (
            "汉字边界".as_bytes()[..4].to_vec(),
            "汉字边界".as_bytes()[4..].to_vec(),
            0,
        ),
        (b"head".repeat(1000), b"tail".repeat(1000), 1_000_000),
        (vec![0xff, 0xfe, b'a'], vec![0xff, b'z'], 100),
    ] {
        let raw_length = head.len() + tail.len() + gap;
        let excerpt = OutputExcerpt::from_parts(head, tail, gap);
        for cap in 0..=128 {
            let visible = excerpt.clone().project(cap);
            assert!(visible.content.len() <= cap);
            assert_eq!(visible.original_length, raw_length);
            assert!(visible.content.matches("[output omitted]").count() <= 1);
        }
    }
}

#[test]
fn project_prefers_tail_seventy_percent_and_aligns_on_line_boundaries() {
    let lines: String = (0..60)
        .map(|idx| format!("line-{idx:02}: abcdefghijklmnopqrstuvwxyz0123456789\n"))
        .collect();
    let excerpt = OutputExcerpt::from_parts(lines.into_bytes(), Vec::new(), 0);
    let visible = excerpt.project(600);
    assert!(visible.was_truncated);
    assert!(visible.content.len() <= 600);
    let (head, tail) = visible
        .content
        .split_once("\n\n... [output omitted] ...\n\n")
        .expect("omission marker present");
    assert!(tail.len() > head.len(), "tail should receive larger budget");
    assert!(
        head.ends_with('\n'),
        "head should align on newline: {head:?}"
    );
    assert!(
        tail.starts_with("line-"),
        "tail should align on line start: {tail:?}"
    );
    assert!(tail.contains("line-59:"));
}
