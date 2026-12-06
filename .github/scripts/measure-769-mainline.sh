#!/usr/bin/env bash
set -euo pipefail

measure_dir=target/manual-gui/issue-769-verification
return_branch=codex/769-thread-observation
base_commit=b525e03f7014401940e8149c2b25564fe28b6328
fixture_files=(
  code/pl-studio-runtime/src/timeline/meta_bus.rs
  code/pl-studio-runtime/src/studio/runtime/thread_observation/live_owner.rs
  code/pl-studio-runtime/src/studio/runtime/thread_observation/registry.rs
  code/pl-studio-runtime/src/studio/runtime/thread_observation/registry/tests.rs
  code/pl-studio-runtime/src/studio/runtime/thread_observation/worker.rs
  code/pl-studio-runtime/src/studio/storage/calls.rs
  code/pl-studio-runtime/src/studio/storage/calls/agent_tests.rs
)

test "$(git symbolic-ref --short HEAD)" = "$return_branch"
test -z "$(git status --porcelain)"
git switch --detach "$base_commit"
restore_checkout() {
  if test -s "$measure_dir/mainline-fixture.patch"; then
    git apply --reverse --check "$measure_dir/mainline-fixture.patch" || return
    git apply --reverse "$measure_dir/mainline-fixture.patch" || return
  fi
  git switch "$return_branch"
}
trap restore_checkout EXIT
: > "$measure_dir/mainline-fixture.patch"
prepare_status=0
python3 "$measure_dir/prepare-mainline-measurement.py" || prepare_status=$?
git diff -- "${fixture_files[@]}" > "$measure_dir/mainline-fixture.patch"
test "$prepare_status" -eq 0
bash docker/linux/scripts/run.sh "$LINUX_BUILD_IMAGE" cargo test --locked -p pl-studio-runtime --lib --no-run > "$measure_dir/mainline-build.log" 2>&1
main_test=$(sed -n 's/.*Executable unittests.*(\(target\/[^)]*\)).*/\1/p' "$measure_dir/mainline-build.log")
test -x "$main_test"
/usr/bin/time -v "$main_test" --exact studio::runtime::thread_observation::registry::tests::agent_ledger_commit_only_runs_the_target_thread_projection_at_scale --nocapture > "$measure_dir/mainline-measurement.log" 2>&1
