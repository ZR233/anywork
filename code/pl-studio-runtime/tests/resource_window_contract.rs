use base64::{Engine as _, engine::general_purpose::STANDARD};
use pl_studio_runtime::resource_store::{FileResourceStore, spill_oversized_json_leaves};
use serde_json::json;

#[tokio::test]
async fn text_binary_and_empty_resource_windows() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().join("resources");
    let store = FileResourceStore::new(root.clone());
    assert!(store.store_bytes_if_non_empty(b"", "text/plain")?.is_none());
    assert!(!root.exists());
    let reference = store
        .store_bytes_if_non_empty("aé中😀z".as_bytes(), "text/plain")?
        .unwrap();
    for (requested, aligned, expected) in [
        (2, 1, "é"),
        (4, 3, "中"),
        (5, 3, "中"),
        (7, 6, "😀"),
        (8, 6, "😀"),
        (9, 6, "😀"),
    ] {
        let window = store
            .read_range(&reference.resource_id, Some("text/plain"), requested, 1)
            .await?;
        assert_eq!(
            (window.offset, window.text.as_deref()),
            (aligned, Some(expected))
        );
    }
    let binary = store
        .store_bytes_if_non_empty(&[0, 1, 2, 254, 255], "application/octet-stream")?
        .unwrap();
    let window = store
        .read_range(&binary.resource_id, Some("application/octet-stream"), 1, 3)
        .await?;
    assert_eq!(STANDARD.decode(window.bytes_base64.unwrap())?, [1, 2, 254]);
    assert!(!window.eof);
    Ok(())
}

#[test]
fn spill_boundaries_preserve_structure_and_choose_largest_leaf() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = FileResourceStore::new(directory.path().join("resources"));
    let mut at_limit = json!({"content": "a".repeat(32 * 1024)});
    assert!(spill_oversized_json_leaves(&mut at_limit, &store)?.is_empty());
    let mut above = json!({"outer": [{"content": "b".repeat(32 * 1024 + 1)}]});
    let refs = spill_oversized_json_leaves(&mut above, &store)?;
    assert_eq!(refs.len(), 1);
    assert_eq!(
        above["outer"][0]["content"]["resourceId"],
        refs[0].resource_id
    );
    let mut aggregate = json!({"outer": {"largest": "a".repeat(30_000), "medium": "b".repeat(25_000), "small": "c".repeat(15_000)}, "toolData": {"opaque": "z".repeat(33_000)}});
    let refs = spill_oversized_json_leaves(&mut aggregate, &store)?;
    assert!(!refs.is_empty());
    assert_eq!(
        aggregate["outer"]["largest"]["resourceId"],
        refs[0].resource_id
    );
    assert_eq!(
        aggregate["toolData"]["opaque"].as_str().unwrap().len(),
        33_000
    );
    assert!(aggregate["outer"].is_object());
    Ok(())
}
