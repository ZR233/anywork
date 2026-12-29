use orders::import_orders;

#[test]
fn reject_before_deduplication() {
    for (source, expected) in [
        ("  \n\t", (0, 0)),
        ("A,0,1\n A , 2 , 3 \nA,2,4\na,3,4\n", (18, 2)),
        (
            "A,+1,2\nB,2,+3\nC,2,0\nD,2,1,\nE,4\n,2,3\nÄ,2,4\nF-,2,4",
            (0, 8),
        ),
        (
            "A,18446744073709551615,2\nA,1,18446744073709551615\nB9,2,1",
            (u64::MAX as u128 + 2, 1),
        ),
    ] {
        assert_eq!(import_orders(source), expected, "{source:?}");
    }
}
