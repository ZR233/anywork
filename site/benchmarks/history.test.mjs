import assert from "node:assert/strict";
import test from "node:test";
import { groupRuns, histories, metricValue, modelKey, observations, readIndex, taskKey } from "./history.js";

function report(day, scores) {
  return {
    schemaVersion: 1,
    runId: "run-" + day,
    recordedAt: "2026-12-" + day + "T12:00:00Z",
    suite: "dev", dataset: "test@1", taskIds: ["left", "right"],
    model: "main", effort: "low", attempts: 1, passThreshold: 1,
    variants: Object.entries(scores).map(([variant, value]) => ({
      variant, version: "1.0", scheduled: 2, validRewardMean: value, wallMsMean: 1500,
      tasks: [
        { taskId: "left", scheduled: 1, validRewardMean: value, wallMsMean: 1000 },
        { taskId: "right", scheduled: 1, validRewardMean: 0, wallMsMean: 2000 },
      ],
    })),
  };
}

const first = report(10, { A: 0, S: 0.2, B: 0.3 });
const next = report(11, { B: 0.4, S: 0.25 });
const last = report(12, { B: 0.5 });

test("按实测轮次排列，重复版本不合并，Codex 和 S 不向后补点", () => {
  const runs = readIndex({ schemaVersion: 1, runs: [last, first, next] });
  const groups = histories(observations(runs), "reward");
  const [b, s, a] = groups;
  assert.deepEqual(b.points, [["run-10", 0.3], ["run-11", 0.4], ["run-12", 0.5]]);
  assert.deepEqual(s.points, [["run-10", 0.2], ["run-11", 0.25]]);
  assert.deepEqual(a.points, [["run-10", 0]]);
  assert.deepEqual(groups.map(g => g.latest.run.runId), ["run-12", "run-11", "run-10"]);
  assert.equal(histories(observations([last]), "reward").length, 1);
  assert.equal(histories(observations([report(20, { A: 1 })]), "reward")[0].key, "A");
});

test("按组独立取点，缺席、未调度、未知值和零各不相同", () => {
  const skipped = report(13, { A: 0, B: null });
  skipped.variants[0].scheduled = 0;
  const [b, , a] = histories(observations([first, next, skipped, report(14, { A: 1 })]), "reward");
  assert.deepEqual(a.points, [["run-10", 0], ["run-14", 1]]);
  assert.deepEqual(b.points.at(-1), ["run-13", null]);
  assert.equal(metricValue({ costs: { referenceUsd: null, knownReferenceUsd: "3" } }, "cost"), null);
  assert.equal(metricValue({ costs: { referenceUsd: "0" } }, "cost"), 0);
  assert.equal(metricValue({ tokens: { cacheHitRate: null } }, "cache"), null);
});

test("切换测例时读取任务统计，未通过的任务仍有解题耗时", () => {
  const rows = observations([first, next, last], "right");
  assert.deepEqual(histories(rows, "time")[0].points.map(p => p[1]), [2000, 2000, 2000]);
  assert.equal(histories(rows, "reward")[0].latest.stats.validRewardMean, 0);
  assert.equal(histories(observations([first]), "time")[0].points[0][1], 1500);
});

test("任务顺序无关，数据集、任务集合、模型、强度、尝试数和阈值不同要分组", () => {
  const groups = groupRuns([first, { ...next, taskIds: ["right", "left"] },
    { ...next, taskIds: ["right"] }, { ...last, dataset: "test@2" }], taskKey);
  assert.equal(groups.length, 3);
  assert.equal(groups[0][0].dataset, "test@2");
  for (const change of [{ model: "other" }, { effort: "high" }, { attempts: 2 }, { passThreshold: 0.5 }]) {
    assert.notEqual(modelKey(first), modelKey({ ...first, ...change }));
  }
});

test("拒绝旧版索引及旧格式记录", () => {
  assert.throws(() => readIndex({ schemaVersion: 0, runs: [] }));
  assert.throws(() => readIndex({ schemaVersion: 1, runs: [{ ...first, schemaVersion: 0 }] }));
  assert.throws(() => readIndex({ schemaVersion: 1, runs: [{ ...first, variants: [{ variant: "B" }] }] }));
  assert.deepEqual(readIndex({ schemaVersion: 1, runs: [] }), []);
});
