from pathlib import Path
import subprocess
from window_769 import instrument_fixture, instrument_meta_watch, resource_helper

# Copy the same test workload onto the clean, detached baseline. This script never commits.
expected = 'b525e03f7014401940e8149c2b25564fe28b6328'
head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
assert head == expected
assert not subprocess.check_output(['git', 'status', '--porcelain'], text=True)
root = Path('code/pl-studio-runtime/src/studio')
workers = root / 'runtime/thread_observation/worker.rs'
live_owner = root / 'runtime/thread_observation/live_owner.rs'
registry = root / 'runtime/thread_observation/registry.rs'
tests = root / 'runtime/thread_observation/registry/tests.rs'

def replace(path, before, after):
    src = path.read_text()
    assert src.count(before) == 1, (path, before)
    path.write_text(src.replace(before, after))

candidate = subprocess.check_output(
    ['git', 'show', 'codex/769-thread-observation:' + tests.as_posix()], text=True
)
marker = '#[tokio::test]\nasync fn agent_ledger_commit_only_runs_the_target_thread_projection_at_scale'
start = candidate.index(marker)
next_test = candidate.index('#[tokio::test]', start + len(marker))
test = candidate[start:next_test]
test = test.replace('updates.next_shared()', 'updates.next()')
test = test.replace('owner.snapshot_shared()', 'owner.snapshot()')
test = test.replace(
    '''.map(|(_, observation)| (
                        observation.state.projection_passes.load(Ordering::Relaxed),
                        observation.state.display_passes.load(Ordering::Relaxed),
                    ))''',
    '.map(|(_, observation)| observation.state.projection_passes.load(Ordering::Relaxed))',
)
assert 'display_passes' not in test
assert len(test) > 6000
start = test.index('            assert_eq!(passes(), others_before')
end = test.index('            assert_eq!(runtime.sessions.observed_threads().len(), active);', start)
test = test[:start] + '''            let display_elapsed = started.elapsed();
            for progress in &mut baseline_progress {
                tokio::time::timeout(Duration::from_secs(5), progress.changed()).await??;
            }
            let unrelated_passes: usize = passes().iter().zip(others_before).map(|(after, before)| after.saturating_sub(before)).sum();
            let target_passes = target_passes().saturating_sub(target_before);
''' + test[end:]
test = test.replace(
    'let others_before = passes();',
    '''let others_before = passes();
            let mut baseline_progress = observations.iter()
                .filter(|(id, _)| id != target)
                .map(|(_, observer)| observer.state.progress.subscribe())
                .collect::<Vec<_>>();
            for progress in &mut baseline_progress {
                drop(progress.borrow_and_update());
            }'''
)
test = test.replace(
    'let started = Instant::now();',
    '''let reads_before = super::super::live_owner::BASELINE_USAGE_READS.load(Ordering::Relaxed);
            let clones_before = super::super::worker::BASELINE_SNAPSHOT_CLONES.load(Ordering::Relaxed);
            let started = Instant::now();'''
)
test = test.replace(
    'let target_passes = target_passes().saturating_sub(target_before);',
    '''let target_passes = target_passes().saturating_sub(target_before);
            let usage_reads = super::super::live_owner::BASELINE_USAGE_READS.load(Ordering::Relaxed) - reads_before;
            let snapshot_clones = super::super::worker::BASELINE_SNAPSHOT_CLONES.load(Ordering::Relaxed) - clones_before;'''
)
test = test.replace('started.elapsed().as_micros()', 'display_elapsed.as_micros()')
test = test.replace(
    'unrelated_passes=0 elapsed_us={}',
    'unrelated_passes={unrelated_passes} target_passes={target_passes} usage_reads={usage_reads} snapshot_clones={snapshot_clones} elapsed_us={}'
)
test = resource_helper + instrument_fixture(test, False)
instrument_meta_watch()
replace(
    tests,
    '#[tokio::test]\nasync fn source_selection_follows_a_replaced_observation_without_reading_current',
    test + '#[tokio::test]\nasync fn source_selection_follows_a_replaced_observation_without_reading_current',
)
replace(
    workers,
    'pub(super) struct WorkerState {',
    'pub(super) struct WorkerState {\n    #[cfg(test)]\n    pub(super) projection_passes: std::sync::atomic::AtomicUsize,',
)
source = workers.read_text()
assert source.count('worker.thread.snapshot()') >= 5
source = source.replace('worker.thread.snapshot()', '''{
    #[cfg(test)]
    BASELINE_SNAPSHOT_CLONES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    worker.thread.snapshot()
}''')
workers.write_text(source)
replace(
    workers,
    'pub(super) struct WorkerState {',
    '''#[cfg(test)]
pub(super) static BASELINE_SNAPSHOT_CLONES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub(super) struct WorkerState {''',
)
replace(
    live_owner,
    'impl LiveOwner {',
    '''#[cfg(test)]
pub(super) static BASELINE_USAGE_READS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl LiveOwner {''',
)
replace(
    live_owner,
    '            match self.calls.thread_usage(&self.thread.id).await {',
    '''            #[cfg(test)]
            BASELINE_USAGE_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match self.calls.thread_usage(&self.thread.id).await {''',
)
replace(registry, 'let state = Arc::new(WorkerState {', 'let state = Arc::new(WorkerState {\n            #[cfg(test)]\n            projection_passes: Default::default(),')
replace(
    workers,
    '    loop {\n        let usage_version =',
    '    loop {\n        #[cfg(test)]\n        worker.state.projection_passes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n        let usage_version =',
)
replace(
    root / 'storage/calls.rs',
    'mod agent_tests;',
    'mod agent_tests;\n#[cfg(test)]\npub(crate) use agent_tests::native_event as native_call_fixture;',
)
replace(
    root / 'storage/calls/agent_tests.rs',
    'fn native_event(',
    'pub(crate) fn native_event(',
)
