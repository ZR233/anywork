// 只接受发布器的 v1 报告。观测单位是一次报告中的一个实测组，版本号不唯一。
export const series = {
  B: { name: "Anywork B", role: "自主协作", color: "#007f72", symbol: "circle" },
  S: { name: "Anywork S", role: "单智能体", color: "#316ed1", symbol: "diamond" },
  A: { name: "Codex", role: "", color: "#b56b00", symbol: "rect" },
  C: { name: "Anywork C", role: "自动选模", color: "#79569f", symbol: "triangle" },
  D: { name: "Anywork D", role: "自动选模", color: "#b24948", symbol: "roundRect" },
};

export function readIndex(index) {
  if (index.schemaVersion !== 1 || !Array.isArray(index.runs) ||
      index.runs.some(run => run.schemaVersion !== 1 ||
        run.variants.some(row => !series[row.variant] || !("wallMsMean" in row)))) {
    throw new Error("评测索引格式不匹配，请重新构建站点");
  }
  return [...index.runs].sort((a, b) =>
    Date.parse(a.recordedAt) - Date.parse(b.recordedAt) || a.runId.localeCompare(b.runId));
}

export const taskKey = run => JSON.stringify([run.suite, run.dataset, [...run.taskIds].sort()]);
export const modelKey = run => JSON.stringify([run.model, run.effort, run.attempts, run.passThreshold]);

export function groupRuns(runs, key) {
  const groups = new Map();
  for (const run of runs) {
    const id = key(run);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(run);
  }
  return [...groups.values()].sort((a, b) =>
    Date.parse(b.at(-1).recordedAt) - Date.parse(a.at(-1).recordedAt));
}

export function observations(runs, taskId = "") {
  const rows = [];
  for (const run of runs) {
    for (const variant of run.variants) {
      const stats = taskId ? variant.tasks.find(task => task.taskId === taskId) : variant;
      if (stats.scheduled > 0) rows.push({ run, variant, stats });
    }
  }
  return rows;
}

export function metricValue(stats, metric) {
  switch (metric) {
    case "reward": return stats.validRewardMean;
    case "cost": return stats.costs.referenceUsd === null ? null : Number(stats.costs.referenceUsd);
    case "time": return stats.wallMsMean;
    case "cache": return stats.tokens.cacheHitRate;
    case "tokens": return stats.tokens.total;
    case "delivery": return stats.deliveryRate;
    default: return stats.diagnostics[metric];
  }
}

// 各组独立取点。不填补缺测的轮次，也不从旧报告补齐当前轮次的未知指标。
export function histories(rows, metric) {
  return Object.keys(series).flatMap(key => {
    const samples = rows.filter(row => row.variant.variant === key);
    if (!samples.length) return [];
    const points = samples.map(({ run, stats }) => [run.runId, metricValue(stats, metric)]);
    return [{ key, latest: samples.at(-1), points }];
  });
}
