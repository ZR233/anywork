use super::*;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const OFFSET: u64 = 5 * 1024 * 1024 * 1024;
async fn fixture(executor: Executor) -> anyhow::Result<(tempfile::TempDir, dav::Server)> {
    let tmp = tempfile::tempdir()?;
    let mut file = tokio::fs::File::create(tmp.path().join("实验 + 1.dat")).await?;
    file.seek(std::io::SeekFrom::Start(OFFSET)).await?;
    file.write_all(b"abcdef").await?;
    file.flush().await?;
    drop(file);
    let root = executor
        .fs()
        .canonicalize(&executor.path(tmp.path().to_str().unwrap())?)
        .await?;
    Ok((
        tmp,
        dav::Server::start(executor, root, CancellationToken::new(), Arc::new(|| true)).await?,
    ))
}

#[tokio::test]
async fn revocable_view_enforces_auth_read_only_and_ranges() -> anyhow::Result<()> {
    let (tmp, dav) = fixture(Executor::local()?).await?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let url = format!("{}实验%20+%201.dat", dav.url);
    assert_eq!(client.get(&url).send().await?.status(), 403);
    assert_eq!(
        client
            .put(&url)
            .bearer_auth(&dav.token)
            .body("write")
            .send()
            .await?
            .status(),
        405
    );
    let response = client
        .get(&url)
        .bearer_auth(&dav.token)
        .header("Range", format!("bytes={}-{}", OFFSET + 1, OFFSET + 3))
        .send()
        .await?;
    assert_eq!(response.status(), 206);
    assert_eq!(response.bytes().await?.as_ref(), b"bcd");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", tmp.path().join("outside"))?;
        let response = client
            .get(format!("{}outside/hosts", dav.url))
            .bearer_auth(&dav.token)
            .send()
            .await?;
        assert!(!response.status().is_success());
    }
    assert_eq!(
        tmp.path().join("实验 + 1.dat").metadata()?.len(),
        OFFSET + 6
    );
    drop(dav);
    assert!(
        !client
            .get(url)
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires pinned Rclone via ANYWORK_TEST_RCLONE"]
async fn real_rclone_lists_and_seeks_without_driver() -> anyhow::Result<()> {
    let (client, server) = tokio::io::duplex(128 * 1024);
    let helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = Executor::remote(client).await?;
    let (_tmp, dav) = fixture(executor.clone()).await?;
    let bin = PathBuf::from(std::env::var("ANYWORK_TEST_RCLONE")?);
    for (args, expected) in [
        (vec!["lsf", "aw:"], "实验 + 1.dat"),
        (
            vec![
                "cat",
                "aw:实验 + 1.dat",
                "--offset",
                "5368709121",
                "--count",
                "3",
            ],
            "bcd",
        ),
    ] {
        let mut cmd = command(&bin, &dav);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = timeout(
            Duration::from_secs(20),
            spawn_background_command(&mut wrap_parent_bound_command(cmd))?.wait_with_output(),
        )
        .await??;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout)?.trim(), expected);
    }
    drop(dav);
    executor.close().await?;
    drop(executor);
    timeout(Duration::from_secs(5), helper).await???;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the bundled Rclone and an installed user-mode filesystem driver"]
async fn system_volume_shares_reads_and_retires_on_revocation() -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (client, server) = tokio::io::duplex(128 * 1024);
    let helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = Executor::remote(client).await?;
    let tmp = tempfile::tempdir()?;
    let name = "实验 + 1.txt";
    tokio::fs::write(tmp.path().join(name), b"from helper").await?;
    let root = executor
        .fs()
        .canonicalize(&executor.path(tmp.path().to_str().unwrap())?)
        .await?;
    let mounts = Mounts::default();
    let granted = Arc::new(AtomicBool::new(true));
    let active: Authority = {
        let granted = granted.clone();
        Arc::new(move || granted.load(Ordering::Acquire))
    };
    let (a, b) = tokio::try_join!(
        mounts.mount(executor.clone(), root.clone(), "a".into(), active.clone()),
        mounts.mount(executor.clone(), root.clone(), "b".into(), active)
    )?;
    assert_eq!(a, b);
    assert_eq!(tokio::fs::read(a.join(name)).await?, b"from helper");
    assert!(tokio::fs::write(a.join(name), b"overwrite").await.is_err());
    granted.store(false, Ordering::Release);
    timeout(Duration::from_secs(8), async {
        while a.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    assert!(mounts.mounted(&executor, &root).is_none());
    mounts.close();
    timeout(Duration::from_secs(5), mounts.drained()).await?;
    assert_eq!(
        tokio::fs::read(tmp.path().join(name)).await?,
        b"from helper"
    );
    executor.close().await?;
    drop(executor);
    timeout(Duration::from_secs(5), helper).await???;
    Ok(())
}

#[tokio::test]
async fn failed_attempt_is_shared_only_by_its_waiters() -> anyhow::Result<()> {
    let (client, server) = tokio::io::duplex(128 * 1024);
    let helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = Executor::remote(client).await?;
    let tmp = tempfile::tempdir()?;
    let root = executor.path(tmp.path().to_str().unwrap())?;
    let key = (executor.id(), root.as_str().to_owned());
    let mounts = Mounts::default();
    let active: Authority = Arc::new(|| true);
    let (publish, state) = watch::channel(State::Starting);
    let owners: Owners = Default::default();
    owners
        .lock()
        .unwrap()
        .insert("first".into(), active.clone());
    mounts.entries.lock().unwrap().insert(
        key.clone(),
        Volume {
            stop: CancellationToken::new(),
            owners,
            state,
            path: tmp.path().to_owned(),
        },
    );
    let request =
        |owner: &str| mounts.mount(executor.clone(), root.clone(), owner.into(), active.clone());
    let mut sibling = std::pin::pin!(request("second"));
    assert!(futures::poll!(&mut sibling).is_pending());
    publish.send_replace(State::Failed("first attempt failed"));

    // Admit the next owner before the original waiter observes the failure.
    // This current-thread test does not yield to the actual mount task.
    let mut next = std::pin::pin!(request("third"));
    assert!(futures::poll!(&mut next).is_pending());
    let mut shared = std::pin::pin!(request("fourth"));
    assert!(futures::poll!(&mut shared).is_pending());
    assert_eq!(
        sibling.await.unwrap_err().to_string(),
        "first attempt failed"
    );
    let reserved = {
        let entries = mounts.entries.lock().unwrap();
        assert_eq!(entries[&key].owners.lock().unwrap().len(), 2);
        entries[&key].path.clone()
    };
    assert_ne!(reserved, tmp.path());
    #[cfg(unix)]
    assert!(
        !reserved.exists(),
        "admission must not create the mount directory"
    );
    // The two new waiters consume one slot, leaving three other roots available.
    for i in 1..=4 {
        let other = executor.path(tmp.path().join(i.to_string()).to_str().unwrap())?;
        let attempt = mounts.mount(executor.clone(), other, "other".into(), active.clone());
        let mut attempt = std::pin::pin!(attempt);
        if i < 4 {
            assert!(futures::poll!(&mut attempt).is_pending());
        } else {
            assert_eq!(
                attempt.await.unwrap_err().to_string(),
                "Network drive limit reached"
            );
        }
    }
    mounts.close();
    mounts.drained().await;
    assert!(next.await.is_err());
    assert!(shared.await.is_err());
    #[cfg(unix)]
    assert!(!reserved.exists());
    executor.close().await?;
    timeout(Duration::from_secs(5), helper).await???;
    Ok(())
}
