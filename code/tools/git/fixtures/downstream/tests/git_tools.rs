use pl_tool_git::GitToolKind;

#[test]
fn declarations_expose_only_bounded_operations() {
    let names = GitToolKind::all()
        .iter()
        .map(|kind| {
            kind.definition();
            kind.name()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "git_init",
            "git_status",
            "git_diff",
            "git_add",
            "git_reset",
            "git_commit",
            "git_merge"
        ]
    );
    for kind in GitToolKind::all() {
        assert!(kind.decode(r#"{"cwd":"/tmp"}"#).is_err());
        assert!(kind.decode(r#"{"extra_args":["--hard"]}"#).is_err());
    }
    assert!(GitToolKind::Reset.decode("{}").is_err());
    assert!(
        GitToolKind::Diff
            .decode(r#"{"revisions":["one"]}"#)
            .is_err()
    );
    assert!(
        GitToolKind::Commit
            .decode(r#"{"message":"x","add":true}"#)
            .is_err()
    );
}
