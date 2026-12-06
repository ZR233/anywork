from pathlib import Path

root = Path("code/pl-studio-runtime/src")
fixture_path = root / "studio/runtime/thread_observation/registry/tests.rs"
marker = "#[tokio::test]\nasync fn agent_ledger_commit_only_runs_the_target_thread_projection_at_scale"

resource_helper = """
// Linux runner only. Process CPU is reported in kernel ticks and RSS in KiB.
fn observation_resources() -> Result<(u64, u64)> {
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    let (_, tail) = stat.rsplit_once(')').context("process status fields")?;
    let fields = tail.split_whitespace().collect::<Vec<_>>();
    let cpu = fields.get(11).context("user ticks")?.parse::<u64>()?
        + fields.get(12).context("system ticks")?.parse::<u64>()?;
    let status = std::fs::read_to_string("/proc/self/status")?;
    let rss = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|line| line.split_whitespace().next()).context("RSS")?.parse()?;
    Ok((cpu, rss))
}

"""

def instrument_meta_watch():
    path = root / "timeline/meta_bus.rs"
    src = path.read_text()
    old = "pub(super) fn subscribe_meta("
    assert src.count(old) == 1
    path.write_text(src.replace(old, "pub(crate) fn subscribe_meta("))

def instrument_fixture(test, candidate):
    arm = """            for (_, observation) in &observations {
                let bus = observation.state.bus.lock().unwrap().clone().context("resident metadata owner")?;
                let mut meta = bus.subscribe_meta();
                tokio::time::timeout(Duration::from_secs(30), meta.wait_for(|frame| {
                    frame.as_ref().and_then(|meta| meta.context_metrics.as_ref())
                        .is_some_and(|usage| !usage.has_incomplete_usage)
                })).await??;
            }
"""
    anchor = "            let others_before = passes();"
    assert test.count(anchor) == 1
    test = test.replace(anchor, arm + anchor)
    start = "            let started = Instant::now();"
    assert test.count(start) == 1
    if candidate:
        start_extra = "            let reads_before = runtime.statistics().measurement_reads();\n"
    else:
        start_extra = ""
    test = test.replace(start, start_extra + "            let resources_before = observation_resources()?;\n" + start)

    if candidate:
        boundary = "            assert_eq!(owner.snapshot_shared().observation_revision, expected_owner_revision);"
        window = """            let display_elapsed = started.elapsed();
            tokio::time::sleep_until((started + Duration::from_secs(1)).into()).await;
            let window_elapsed = started.elapsed();
            let resources_after = observation_resources()?;
            let usage_reads = runtime.statistics().measurement_reads() - reads_before;
"""
        test = test.replace(
            "unrelated_passes=0 elapsed_us={}",
            "unrelated_passes=0 usage_reads={usage_reads} elapsed_us={}",
        ).replace("started.elapsed().as_micros()", "display_elapsed.as_micros()")
    else:
        boundary = "            let unrelated_passes: usize ="
        window = """            tokio::time::sleep_until((started + Duration::from_secs(1)).into()).await;
            let window_elapsed = started.elapsed();
            let resources_after = observation_resources()?;
"""
    assert test.count(boundary) == 1
    test = test.replace(boundary, window + boundary)
    close = "\n            feed.close().await;"
    assert test.count(close) == 1
    test = test.replace(close, """
            eprintln!("resource window history={history} active={active} elapsed_us={} cpu_ticks={} rss_before_kib={} rss_after_kib={}",
                window_elapsed.as_micros(), resources_after.0 - resources_before.0,
                resources_before.1, resources_after.1);
""" + close)
    return test

if __name__ == "__main__":
    instrument_meta_watch()
    contents = fixture_path.read_text()
    begin = contents.index(marker)
    end = contents.index("#[tokio::test]", begin + len(marker))
    fixture_path.write_text(contents[:begin] + resource_helper + instrument_fixture(contents[begin:end], True) + contents[end:])
    statistics = root / "studio/runtime/statistics/mod.rs"
    contents = statistics.read_text()
    anchor = "impl StatisticsService {"
    assert contents.count(anchor) == 1
    statistics.write_text(contents.replace(anchor, anchor + """
    #[cfg(test)]
    pub(in crate::studio::runtime) fn measurement_reads(&self) -> u64 {
        self.inner.projection.reads()
    }
"""))
