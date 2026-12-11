use super::*;
use crate::studio::store::StudioStore;

#[tokio::test]
async fn fresh_home_initializes_current_layout_and_reopens_idempotently() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    prepare(&paths).await?;
    assert!(paths.layout_file().is_file());
    assert!(paths.database().is_file());
    assert!(paths.calls_database().is_file());
    let marker = tokio::fs::read(paths.layout_file()).await?;

    // Open through StudioStore::prepare_database and initialize authoritative companion files,
    // then confirm a second prepare() leaves layout.toml intact.
    StudioStore::open(&paths.database())
        .await?
        .product()
        .close()
        .await?;
    let runtime = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(temp.path().to_owned()),
        host: crate::StudioHostKind::Test,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    runtime.shutdown_runtime().await?;
    let updated_marker = tokio::fs::read(paths.layout_file()).await?;
    assert_eq!(updated_marker, marker);

    prepare(&paths).await?;
    assert_eq!(tokio::fs::read(paths.layout_file()).await?, updated_marker);
    Ok(())
}

#[tokio::test]
async fn pre_cutoff_v2_roots_and_unfinished_journal_fail_closed_preserving_files() -> Result<()> {
    for legacy in ["v2", "studio/v2"] {
        let temp = tempfile::tempdir()?;
        let paths = StudioPaths::from_home(temp.path().to_owned());
        let marker = temp.path().join(legacy).join("sentinel");
        tokio::fs::create_dir_all(marker.parent().unwrap()).await?;
        tokio::fs::write(&marker, b"preserved v2 bytes").await?;

        let error = prepare(&paths).await.expect_err("v2 root must fail closed");
        assert!(format!("{error:#}").contains("requires upgrading through an earlier release"));
        assert!(!paths.data_dir().exists());
        assert_eq!(tokio::fs::read(&marker).await?, b"preserved v2 bytes");
    }

    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    let journal = temp.path().join(JOURNAL);
    let journal_bytes = b"schemaVersion = 1\noperationId = 'layout-old'\nphase = 'building'\n";
    tokio::fs::write(&journal, journal_bytes).await?;
    let error = prepare(&paths)
        .await
        .expect_err("unfinished journal must fail closed");
    assert!(format!("{error:#}").contains("unfinished legacy layout migration"));
    assert!(!paths.data_dir().exists());
    assert_eq!(tokio::fs::read(&journal).await?, journal_bytes);
    Ok(())
}

#[tokio::test]
async fn unversioned_data_root_and_missing_authoritative_file_fail_closed() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    tokio::fs::create_dir_all(paths.data_dir()).await?;
    let extra = paths.data_dir().join("existing.bin");
    tokio::fs::write(&extra, b"preserve me").await?;
    let error = prepare(&paths)
        .await
        .expect_err("unversioned data dir must fail closed");
    assert!(format!("{error:#}").contains("no authoritative layout marker"));
    assert!(!paths.layout_file().exists());
    assert_eq!(tokio::fs::read(&extra).await?, b"preserve me");

    // A published layout marker with a missing authoritative file is rejected without reset.
    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    let runtime = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(temp.path().to_owned()),
        host: crate::StudioHostKind::Test,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    runtime.shutdown_runtime().await?;
    let marker = tokio::fs::read(paths.layout_file()).await?;
    tokio::fs::remove_file(paths.catalog_file()).await?;
    assert!(prepare(&paths).await.is_err());
    assert!(!paths.catalog_file().exists());
    assert_eq!(tokio::fs::read(paths.layout_file()).await?, marker);
    Ok(())
}

#[tokio::test]
async fn future_layout_and_storage_journal_versions_are_not_new_installations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    for content in [
        "schemaVersion=99\noperationId='layout-future'\n",
        "schemaVersion=2\noperationId='../escape'\n",
    ] {
        tokio::fs::create_dir_all(paths.data_dir()).await?;
        tokio::fs::write(paths.layout_file(), content).await?;
        assert!(prepare(&paths).await.is_err());
        assert_eq!(
            tokio::fs::read_to_string(paths.layout_file()).await?,
            content
        );
    }
    assert!(
        decode_journal("schemaVersion=99\noperationId='layout-future'\nphase='building'\n")
            .is_err()
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn linked_data_root_fails_without_following_symlink() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    let sentinel = outside.path().join("sentinel");
    tokio::fs::write(&sentinel, b"unrelated bytes").await?;
    std::os::unix::fs::symlink(outside.path(), paths.data_dir())?;
    assert!(prepare(&paths).await.is_err());
    assert!(!paths.layout_file().exists());
    assert_eq!(tokio::fs::read(&sentinel).await?, b"unrelated bytes");
    Ok(())
}
