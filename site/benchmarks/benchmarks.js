(() => {
  "use strict";

  const INDEX_URL = "./data/index.json";
  const REPO_COMMIT_BASE = "https://github.com/ZR233/anywork/commit/";

  const SERIES_META = {
    "anywork:B": { label: "Anywork B", color: "#514039", badge: "is-anywork-b" },
    "anywork:C": { label: "Anywork C", color: "#9a6b38", badge: "is-anywork-c" },
    "anywork:D": { label: "Anywork D", color: "#3e755a", badge: "is-anywork-d" },
    "anywork:S": { label: "Anywork S · 单智能体", color: "#765189", badge: "is-anywork-s" },
    "codex:A": { label: "Codex", color: "#49748b", badge: "is-codex" },
  };

  const state = {
    runs: [],
    detailCache: new Map(),
    expandedKeys: new Set(),
    suite: "all",
    taskSet: "",
    model: "all",
    effort: "all",
    axis: "time",
    costBasis: "reference",
    metric: "deliveryRate",
    compareAnyworkKey: "",
    compareCodexKey: "",
    compareDim: "tokens",
    diagVariant: "all",
  };

  let trendChart = null;
  let compareChart = null;
  let compareRequest = 0;
  let diagChart = null;

  function seriesKey(entry) {
    if (entry.variant === "A") {
      return "codex:A";
    }
    return `anywork:${entry.variant}`;
  }

  function seriesMeta(entry) {
    const key = seriesKey(entry);
    return (
      SERIES_META[key] || {
        label: `${entry.agent} ${entry.variant}`,
        color: "#6c5e53",
        badge: "is-codex",
      }
    );
  }

  function entryKey(run, variant) {
    return `${run.runId}::${variant.variant}`;
  }

  function parseDecimal(value) {
    if (value === null || value === undefined || value === "") {
      return null;
    }
    const num = Number(value);
    return Number.isFinite(num) ? num : null;
  }

  function getCostValue(costs, basis) {
    // Only complete amounts are comparable in charts and deltas.
    return parseDecimal(
      basis === "standard" ? costs?.standardUsd ?? costs?.baselineReportedUsd : costs?.referenceUsd
    );
  }

  function formatCost(costs, basis) {
    const total = getCostValue(costs, basis);
    if (total !== null) {
      return formatUsd(total);
    }
    const known = parseDecimal(
      basis === "standard" ? costs?.knownStandardUsd : costs?.knownReferenceUsd
    );
    return known === null ? "—" : `已知 ${formatUsd(known)}`;
  }

  function formatPct(value, digits = 1) {
    if (typeof value !== "number" || !Number.isFinite(value)) {
      return "—";
    }
    return `${(value * 100).toFixed(digits)}%`;
  }

  function formatUsd(value) {
    if (value === null || value === undefined || !Number.isFinite(value)) {
      return "—";
    }
    if (value === 0) {
      return "$0";
    }
    if (value < 0.01) {
      return `$${value.toFixed(4)}`;
    }
    return `$${value.toFixed(2)}`;
  }

  function formatDuration(ms) {
    if (typeof ms !== "number" || !Number.isFinite(ms)) {
      return "—";
    }
    const sec = ms / 1000;
    if (sec < 60) {
      return `${sec.toFixed(1)}s`;
    }
    const min = Math.floor(sec / 60);
    const rem = Math.round(sec % 60);
    return `${min}m ${rem}s`;
  }

  function formatTokens(n) {
    if (typeof n !== "number" || !Number.isFinite(n)) {
      return "—";
    }
    if (n >= 1_000_000) {
      return `${(n / 1_000_000).toFixed(2)}M`;
    }
    if (n >= 1_000) {
      return `${(n / 1_000).toFixed(1)}k`;
    }
    return String(Math.round(n));
  }

  function formatDateCompact(iso) {
    if (typeof iso !== "string") {
      return "—";
    }
    const match = /^\d{4}-(\d{2}-\d{2})T(\d{2}:\d{2})/.exec(iso);
    return match ? `${match[1]} ${match[2]}` : iso;
  }

  function formatDateShort(iso) {
    if (typeof iso !== "string") {
      return "—";
    }
    const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(iso);
    return match ? `${match[1]}-${match[2]}-${match[3]} ${match[4]}:${match[5]}` : iso;
  }

  function formatVersionLabel(v) {
    if (!v.version) {
      return v.variant;
    }
    return v.variant === "A" ? v.version : `v${v.version.replace(/^v/, "")}`;
  }

  function escapeHtml(text) {
    return String(text ?? "")
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");
  }

  function flattenEntries(runs) {
    const rows = [];
    for (const run of runs) {
      for (const variant of run.variants || []) {
        rows.push({ run, variant, key: entryKey(run, variant) });
      }
    }
    rows.sort((a, b) => a.run.recordedAt.localeCompare(b.run.recordedAt));
    return rows;
  }

  function matchingRuns() {
    return state.runs.filter((run) => {
      if (state.suite !== "all" && run.suite !== state.suite) {
        return false;
      }
      if (state.model !== "all" && run.model !== state.model) {
        return false;
      }
      if (state.effort !== "all") {
        const eff = run.effort || "default";
        if (eff !== state.effort) {
          return false;
        }
      }
      return true;
    });
  }

  // A dev suite can change datasets. Keep comparisons on one exact set of tasks.
  function taskSetKey(run) {
    return JSON.stringify([run.dataset, [...run.taskIds].sort()]);
  }

  function filteredRuns() {
    return matchingRuns().filter((run) => taskSetKey(run) === state.taskSet);
  }

  function syncTaskSets() {
    const select = document.getElementById("tasks-select");
    const groups = new Map();
    // The index is ordered by recordedAt, oldest first.
    for (const run of matchingRuns().reverse()) {
      const key = taskSetKey(run);
      if (!groups.has(key)) {
        groups.set(key, run);
      }
    }
    if (!groups.has(state.taskSet)) {
      state.taskSet = groups.keys().next().value || "";
    }
    select.replaceChildren();
    select.disabled = !groups.size;
    for (const [key, run] of groups) {
      const option = document.createElement("option");
      option.value = key;
      option.textContent = run.taskIds.length === 1
        ? run.taskIds[0]
        : `${run.dataset} · ${run.taskIds.length} 项`;
      option.title = [run.dataset, ...run.taskIds].join(" · ");
      select.appendChild(option);
    }
    select.value = state.taskSet;
  }

  function populateSelect(selectEl, options, currentValue, allLabel) {
    const fragment = document.createDocumentFragment();
    const allOpt = document.createElement("option");
    allOpt.value = "all";
    allOpt.textContent = allLabel;
    fragment.appendChild(allOpt);
    for (const item of options) {
      const opt = document.createElement("option");
      opt.value = item.value;
      opt.textContent = item.label;
      fragment.appendChild(opt);
    }
    selectEl.innerHTML = "";
    selectEl.appendChild(fragment);
    selectEl.value = options.some((o) => o.value === currentValue) ? currentValue : "all";
  }

  function syncToolbarOptions() {
    const models = Array.from(new Set(state.runs.map((r) => r.model).filter(Boolean))).sort();
    const efforts = Array.from(
      new Set(state.runs.map((r) => r.effort || "default"))
    ).sort();
    populateSelect(
      document.getElementById("model-select"),
      models.map((m) => ({ value: m, label: m })),
      state.model,
      "全部"
    );
    populateSelect(
      document.getElementById("effort-select"),
      efforts.map((e) => ({ value: e, label: e })),
      state.effort,
      "全部"
    );
  }

  function setDeltaBadge(container, deltaText, sentiment) {
    container.innerHTML = "";
    if (!deltaText) {
      return;
    }
    const span = document.createElement("span");
    span.className = `delta-badge ${sentiment}`;
    span.textContent = deltaText;
    container.appendChild(span);
  }

  function renderKpis(entries) {
    const anyworkEntries = entries.filter((e) => e.variant.variant !== "A");
    const latestAny = anyworkEntries[anyworkEntries.length - 1] || null;
    // The same task can have independent runs with different models, effort or prices.
    const pairedCodex = latestAny?.run.variants.find((v) => v.variant === "A");

    const costLabelEl = document.getElementById("kpi-cost-label");
    costLabelEl.textContent = state.costBasis === "standard" ? "Standard 费用" : "参考费用";

    const anyDelivery = latestAny?.variant.deliveryRate ?? null;
    const codexDelivery = pairedCodex?.deliveryRate ?? null;
    document.getElementById("kpi-delivery").textContent = formatPct(anyDelivery);
    if (anyDelivery !== null && codexDelivery !== null) {
      const diff = (anyDelivery - codexDelivery) * 100;
      const sign = diff > 0 ? "+" : "";
      const cls = Math.abs(diff) < 0.05 ? "is-neu" : diff > 0 ? "is-pos" : "is-neg";
      setDeltaBadge(
        document.getElementById("kpi-delivery-delta"),
        `vs Codex ${sign}${diff.toFixed(1)}pp`,
        cls
      );
    } else {
      setDeltaBadge(
        document.getElementById("kpi-delivery-delta"),
        latestAny ? `${formatVersionLabel(latestAny.variant)} ${latestAny.variant.variant}` : "",
        "is-neu"
      );
    }

    const anyCost = latestAny ? getCostValue(latestAny.variant.costs, state.costBasis) : null;
    const codexCost = getCostValue(pairedCodex?.costs, state.costBasis);
    document.getElementById("kpi-cost").textContent = formatCost(latestAny?.variant.costs, state.costBasis);
    if (anyCost !== null && codexCost !== null && codexCost > 0) {
      const pct = ((anyCost - codexCost) / codexCost) * 100;
      const sign = pct > 0 ? "+" : "";
      const cls = Math.abs(pct) < 0.5 ? "is-neu" : pct < 0 ? "is-pos" : "is-neg";
      setDeltaBadge(
        document.getElementById("kpi-cost-delta"),
        `vs Codex ${sign}${pct.toFixed(1)}%`,
        cls
      );
    } else {
      setDeltaBadge(document.getElementById("kpi-cost-delta"), "", "is-neu");
    }

    const anyCache = latestAny?.variant.tokens?.cacheHitRate ?? null;
    const codexCache = pairedCodex?.tokens?.cacheHitRate ?? null;
    document.getElementById("kpi-cache").textContent = formatPct(anyCache);
    if (anyCache !== null && codexCache !== null) {
      const diff = (anyCache - codexCache) * 100;
      const sign = diff > 0 ? "+" : "";
      const cls = Math.abs(diff) < 0.05 ? "is-neu" : diff > 0 ? "is-pos" : "is-neg";
      setDeltaBadge(
        document.getElementById("kpi-cache-delta"),
        `vs Codex ${sign}${diff.toFixed(1)}pp`,
        cls
      );
    } else {
      setDeltaBadge(document.getElementById("kpi-cache-delta"), "", "is-neu");
    }

    const anyLat = latestAny?.variant.latencyMs?.p50 ?? null;
    const codexLat = pairedCodex?.latencyMs?.p50 ?? null;
    document.getElementById("kpi-latency").textContent = formatDuration(anyLat);
    if (anyLat !== null && codexLat !== null && codexLat > 0) {
      const pct = ((anyLat - codexLat) / codexLat) * 100;
      const sign = pct > 0 ? "+" : "";
      const cls = Math.abs(pct) < 0.5 ? "is-neu" : pct < 0 ? "is-pos" : "is-neg";
      setDeltaBadge(
        document.getElementById("kpi-latency-delta"),
        `vs Codex ${sign}${pct.toFixed(1)}%`,
        cls
      );
    } else {
      setDeltaBadge(document.getElementById("kpi-latency-delta"), "", "is-neu");
    }
  }

  function metricValue(entry) {
    const v = entry.variant;
    switch (state.metric) {
      case "deliveryRate":
        return v.deliveryRate !== null ? +(v.deliveryRate * 100).toFixed(2) : null;
      case "validRewardMean":
        return v.validRewardMean !== null ? +v.validRewardMean.toFixed(4) : null;
      case "cost": {
        const val = getCostValue(v.costs, state.costBasis);
        return val !== null ? +val.toFixed(4) : null;
      }
      case "cacheHitRate":
        return v.tokens?.cacheHitRate !== null && v.tokens?.cacheHitRate !== undefined
          ? +(v.tokens.cacheHitRate * 100).toFixed(2)
          : null;
      case "latencyP50":
        return v.latencyMs?.p50 !== null && v.latencyMs?.p50 !== undefined
          ? +(v.latencyMs.p50 / 1000).toFixed(1)
          : null;
      case "tokensTotal":
        return v.tokens?.total ?? null;
      default:
        return null;
    }
  }

  function metricAxisConfig() {
    switch (state.metric) {
      case "deliveryRate":
        return { unit: "%", min: 0, max: 100, fmt: (v) => `${v}%` };
      case "validRewardMean":
        return { unit: "", min: 0, max: 1, fmt: (v) => String(v) };
      case "cost":
        return { unit: "USD", min: 0, max: null, fmt: (v) => `$${v}` };
      case "cacheHitRate":
        return { unit: "%", min: 0, max: 100, fmt: (v) => `${v}%` };
      case "latencyP50":
        return { unit: "s", min: 0, max: null, fmt: (v) => `${v}s` };
      case "tokensTotal":
        return { unit: "tok", min: 0, max: null, fmt: (v) => formatTokens(v) };
      default:
        return { unit: "", min: null, max: null, fmt: (v) => String(v) };
    }
  }

  function renderTrendChart(runs, entries) {
    const costHint = state.metric === "cost" ? " · 仅完整费用" : "";
    document.getElementById("trend-count").textContent = `${runs.length} 次运行${costHint}`;
    if (!trendChart) {
      trendChart = window.echarts.init(document.getElementById("chart-trend"));
    }

    const axisCfg = metricAxisConfig();
    const groups = new Map();
    const xLabels = [];

    if (state.axis === "version") {
      // 按时间顺序排列每次运行点，横轴直接展示版本标签
      const orderedRuns = [...runs].sort((a, b) => a.recordedAt.localeCompare(b.recordedAt));
      orderedRuns.forEach((run) => {
        const versions = (run.variants || [])
          .map((v) => `${v.variant === "A" ? "Codex" : "AW"} ${formatVersionLabel(v)}`)
          .filter((v, idx, arr) => arr.indexOf(v) === idx)
          .join(" / ");
        xLabels.push(`${versions}\n${run.recordedAt.slice(5, 10)}`);
      });
      const runIndexMap = new Map(orderedRuns.map((r, i) => [r.runId, i]));
      for (const entry of entries) {
        const key = seriesKey(entry.variant);
        if (!groups.has(key)) {
          groups.set(key, {
            meta: seriesMeta(entry.variant),
            data: new Array(orderedRuns.length).fill(null),
          });
        }
        const idx = runIndexMap.get(entry.run.runId);
        groups.get(key).data[idx] = {
          value: metricValue(entry),
          entry,
        };
      }
    } else {
      for (const entry of entries) {
        const key = seriesKey(entry.variant);
        if (!groups.has(key)) {
          groups.set(key, { meta: seriesMeta(entry.variant), data: [] });
        }
        groups.get(key).data.push({
          value: [entry.run.recordedAt, metricValue(entry)],
          entry,
        });
      }
    }

    const series = [];
    for (const [key, group] of groups) {
      const isCodex = key === "codex:A";
      const showPointLabel = state.axis === "time" && runs.length <= 12;
      series.push({
        name: group.meta.label,
        type: "line",
        smooth: 0.15,
        connectNulls: true,
        symbol: "circle",
        symbolSize: 8,
        itemStyle: { color: group.meta.color, borderWidth: 2, borderColor: "#ffffff" },
        lineStyle: { width: 2.5, color: group.meta.color },
        labelLayout: { moveOverlap: "shiftY", hideOverlap: true },
        label: {
          show: showPointLabel,
          position: isCodex ? "bottom" : "top",
          distance: 7,
          fontSize: 11,
          fontFamily: "JetBrains Mono, monospace",
          color: group.meta.color,
          formatter: (params) => {
            const entry = params.data?.entry;
            return entry ? formatVersionLabel(entry.variant) : "";
          },
        },
        data: group.data,
      });
    }

    trendChart.setOption(
      {
        animationDuration: 320,
        grid: { top: 48, right: 28, bottom: 56, left: 56 },
        legend: {
          top: 6,
          left: 0,
          icon: "circle",
          itemWidth: 9,
          itemHeight: 9,
          itemGap: 16,
          textStyle: { color: "#40362f", fontSize: 12 },
        },
        tooltip: {
          trigger: "axis",
          backgroundColor: "#ffffff",
          borderColor: "#e4dcd0",
          borderWidth: 1,
          textStyle: { color: "#2c221c", fontSize: 12 },
          formatter: (params) => {
            if (!Array.isArray(params) || !params.length) {
              return "";
            }
            const firstEntry = params.find((p) => p.data?.entry)?.data?.entry;
            if (!firstEntry) {
              return "";
            }
            const run = firstEntry.run;
            const lines = [
              `<div style="font-weight:700;margin-bottom:4px">${escapeHtml(formatDateShort(run.recordedAt))} · ${escapeHtml(run.suite)} · ${escapeHtml(run.model)}</div>`,
            ];
            for (const item of params) {
              const e = item.data?.entry;
              if (!e) {
                continue;
              }
              const rawVal = Array.isArray(item.value) ? item.value[1] : item.value;
              const formatted = rawVal === null || rawVal === undefined ? "—" : axisCfg.fmt(rawVal);
              const ver = formatVersionLabel(e.variant);
              const commit = e.variant.gitCommit ? ` (${e.variant.gitCommit.slice(0, 7)})` : "";
              lines.push(
                `<div style="display:flex;justify-content:space-between;gap:14px"><span>${item.marker}${escapeHtml(item.seriesName)} <code>${escapeHtml(ver)}${escapeHtml(commit)}</code></span><strong>${escapeHtml(formatted)}</strong></div>`
              );
            }
            if (run.note) {
              lines.push(
                `<div style="margin-top:6px;padding-top:5px;border-top:1px solid #efe7dc;color:#6c5e53">${escapeHtml(run.note)}</div>`
              );
            }
            return lines.join("");
          },
        },
        xAxis:
          state.axis === "version"
            ? {
                type: "category",
                data: xLabels,
                axisLine: { lineStyle: { color: "#cfc3b4" } },
                axisLabel: { color: "#6c5e53", fontSize: 11 },
              }
            : {
                type: "time",
                axisLine: { lineStyle: { color: "#cfc3b4" } },
                axisLabel: { color: "#6c5e53", fontSize: 11 },
              },
        yAxis: {
          type: "value",
          min: axisCfg.min,
          max: axisCfg.max,
          splitLine: { lineStyle: { color: "#efe7dc" } },
          axisLabel: { color: "#6c5e53", fontSize: 11, formatter: axisCfg.fmt },
        },
        dataZoom: [
          { type: "inside", xAxisIndex: 0 },
          {
            type: "slider",
            xAxisIndex: 0,
            height: 18,
            bottom: 8,
            borderColor: "#e4dcd0",
            fillerColor: "rgba(81, 64, 57, 0.12)",
            handleStyle: { color: "#514039" },
            textStyle: { color: "#6c5e53", fontSize: 10 },
          },
        ],
        series,
      },
      true
    );
  }

  function syncCompareSelectors(entries) {
    const anyEntries = entries.filter((e) => e.variant.variant !== "A").reverse();
    const codexEntries = entries.filter((e) => e.variant.variant === "A").reverse();

    const anySel = document.getElementById("compare-anywork-select");
    const codexSel = document.getElementById("compare-codex-select");

    const buildOpts = (sel, list, placeholder) => {
      sel.innerHTML = "";
      if (!list.length) {
        const opt = document.createElement("option");
        opt.value = "";
        opt.textContent = placeholder;
        sel.appendChild(opt);
        return "";
      }
      for (const item of list) {
        const opt = document.createElement("option");
        opt.value = item.key;
        opt.textContent = `${formatVersionLabel(item.variant)} ${item.variant.variant} · ${item.run.recordedAt.slice(5, 10)}`;
        sel.appendChild(opt);
      }
      return list[0].key;
    };

    const defaultAny = buildOpts(anySel, anyEntries, "无 Anywork");
    const defaultCodex = buildOpts(codexSel, codexEntries, "无 Codex");

    // 若最新存在同 run 的配对（优先 A+B 框架对照，其次任意配对），默认自动对齐
    if (!anyEntries.some((e) => e.key === state.compareAnyworkKey)) {
      const pairedB = anyEntries.find(
        (a) => a.variant.variant === "B" && codexEntries.some((c) => c.run.runId === a.run.runId)
      );
      const pairedAny =
        pairedB ||
        anyEntries.find((a) => codexEntries.some((c) => c.run.runId === a.run.runId));
      state.compareAnyworkKey = pairedAny ? pairedAny.key : defaultAny;
    }
    if (!codexEntries.some((e) => e.key === state.compareCodexKey)) {
      const selectedAny = anyEntries.find((e) => e.key === state.compareAnyworkKey);
      const matchingCodex = selectedAny
        ? codexEntries.find((c) => c.run.runId === selectedAny.run.runId)
        : null;
      state.compareCodexKey = matchingCodex ? matchingCodex.key : defaultCodex;
    }
    anySel.value = state.compareAnyworkKey;
    codexSel.value = state.compareCodexKey;
  }

  async function fetchRunDetail(runId) {
    if (state.detailCache.has(runId)) {
      return state.detailCache.get(runId);
    }
    const resp = await fetch(`./data/runs/${encodeURIComponent(runId)}.json`);
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    const detail = await resp.json();
    state.detailCache.set(runId, detail);
    return detail;
  }

  async function renderCompareChart(entries) {
    const request = ++compareRequest;
    if (!compareChart) {
      compareChart = window.echarts.init(document.getElementById("chart-compare"));
    }
    const ciBadge = document.getElementById("compare-ci-badge");
    const anyRef = entries.find((e) => e.key === state.compareAnyworkKey) || null;
    const codexRef = entries.find((e) => e.key === state.compareCodexKey) || null;

    if (!anyRef && !codexRef) {
      ciBadge.hidden = true;
      compareChart.clear();
      return;
    }

    const [anyRun, codexRun] = await Promise.all([
      anyRef ? fetchRunDetail(anyRef.run.runId) : Promise.resolve(null),
      codexRef ? fetchRunDetail(codexRef.run.runId) : Promise.resolve(null),
    ]);

    if (request !== compareRequest) return;

    const anyVariant = anyRun
      ? anyRun.variants.find((v) => v.variant === anyRef.variant.variant)
      : null;
    const codexVariant = codexRun
      ? codexRun.variants.find((v) => v.variant === codexRef.variant.variant)
      : null;

    // 若两者来自同一次配对运行且存在 bootstrap 区间，直接展示差值徽章
    const paired =
      anyRun && codexRun && anyRun.runId === codexRun.runId
        ? (anyRun.pairedComparisons || []).find(
            (c) => c.left === "A" && c.right === anyVariant?.variant
          )
        : null;
    if (paired && paired.meanRewardDifference !== null) {
      const diff = paired.meanRewardDifference;
      const sign = diff > 0 ? "+" : "";
      const lo = paired.interval95?.[0];
      const hi = paired.interval95?.[1];
      const ci =
        lo !== null && hi !== null ? ` [${lo.toFixed(2)}, ${hi.toFixed(2)}]` : "";
      ciBadge.textContent = `Δ ${sign}${diff.toFixed(2)}${ci}`;
      ciBadge.className = `delta-badge ${diff > 0 ? "is-pos" : diff < 0 ? "is-neg" : "is-neu"}`;
      ciBadge.hidden = false;
    } else {
      ciBadge.hidden = true;
    }

    const taskIds = Array.from(
      new Set([
        ...(anyVariant?.tasks || []).map((t) => t.taskId),
        ...(codexVariant?.tasks || []).map((t) => t.taskId),
      ])
    );
    const anyByTask = new Map((anyVariant?.tasks || []).map((t) => [t.taskId, t]));
    const codexByTask = new Map((codexVariant?.tasks || []).map((t) => [t.taskId, t]));

    const taskVal = (task) => {
      if (!task) {
        return null;
      }
      if (state.compareDim === "tokens") {
        return task.tokens?.total ?? null;
      }
      if (state.compareDim === "cost") {
        return getCostValue(task.costs, state.costBasis);
      }
      if (state.compareDim === "wallMs") {
        return task.wallMsMean !== null && task.wallMsMean !== undefined
          ? +(task.wallMsMean / 1000).toFixed(1)
          : null;
      }
      return task.validRewardMean;
    };

    const yFmt =
      state.compareDim === "tokens"
        ? formatTokens
        : state.compareDim === "cost"
          ? (v) => `$${v}`
          : state.compareDim === "wallMs"
            ? (v) => `${v}s`
            : (v) => String(v);

    const series = [];
    if (anyVariant) {
      series.push({
        name: `Anywork ${anyVariant.variant} ${formatVersionLabel(anyVariant)}`,
        type: "bar",
        barMaxWidth: 18,
        itemStyle: {
          color: seriesMeta(anyVariant).color,
          borderRadius: [4, 4, 0, 0],
        },
        data: taskIds.map((id) => taskVal(anyByTask.get(id))),
      });
    }
    if (codexVariant) {
      series.push({
        name: `Codex ${formatVersionLabel(codexVariant)}`,
        type: "bar",
        barMaxWidth: 18,
        itemStyle: {
          color: "#49748b",
          borderRadius: [4, 4, 0, 0],
        },
        data: taskIds.map((id) => taskVal(codexByTask.get(id))),
      });
    }

    compareChart.setOption(
      {
        animationDuration: 280,
        grid: { top: 38, right: 16, bottom: 64, left: 50 },
        legend: {
          top: 2,
          left: 0,
          itemWidth: 10,
          itemHeight: 10,
          textStyle: { color: "#40362f", fontSize: 11.5 },
        },
        tooltip: {
          trigger: "axis",
          axisPointer: { type: "shadow" },
          backgroundColor: "#ffffff",
          borderColor: "#e4dcd0",
          borderWidth: 1,
          textStyle: { color: "#2c221c", fontSize: 12 },
        },
        xAxis: {
          type: "category",
          data: taskIds,
          axisLine: { lineStyle: { color: "#cfc3b4" } },
          axisLabel: {
            color: "#6c5e53",
            fontSize: 10.5,
            interval: 0,
            rotate: taskIds.length > 4 ? 18 : 0,
            formatter: (v) => (v.length > 16 ? `${v.slice(0, 15)}…` : v),
          },
        },
        yAxis: {
          type: "value",
          splitLine: { lineStyle: { color: "#efe7dc" } },
          axisLabel: { color: "#6c5e53", fontSize: 11, formatter: yFmt },
        },
        series,
      },
      true
    );
  }

  function renderDiagnosticsChart(entries) {
    if (!diagChart) {
      diagChart = window.echarts.init(document.getElementById("chart-diagnostics"));
    }
    const nativeEntries = entries.filter((e) => {
      if (e.variant.variant === "A") {
        return false;
      }
      if (state.diagVariant !== "all" && e.variant.variant !== state.diagVariant) {
        return false;
      }
      return true;
    });

    const labels = nativeEntries.map(
      (e) => `${formatVersionLabel(e.variant)} ${e.variant.variant}\n${e.run.recordedAt.slice(5, 10)}`
    );
    const discoverShare = nativeEntries.map((e) => {
      const val = e.variant.diagnostics?.discoverCostShare;
      return val !== null && val !== undefined ? +(val * 100).toFixed(1) : null;
    });
    const cacheRate = nativeEntries.map((e) => {
      const val = e.variant.tokens?.cacheHitRate;
      return val !== null && val !== undefined ? +(val * 100).toFixed(1) : null;
    });
    const redundant = nativeEntries.map(
      (e) => e.variant.diagnostics?.redundantDiscoverCalls ?? null
    );
    const compactions = nativeEntries.map(
      (e) => e.variant.diagnostics?.compactionCount ?? null
    );

    diagChart.setOption(
      {
        animationDuration: 280,
        grid: { top: 42, right: 44, bottom: 44, left: 46 },
        legend: {
          top: 2,
          left: 0,
          itemWidth: 10,
          itemHeight: 10,
          textStyle: { color: "#40362f", fontSize: 11.5 },
        },
        tooltip: {
          trigger: "axis",
          backgroundColor: "#ffffff",
          borderColor: "#e4dcd0",
          borderWidth: 1,
          textStyle: { color: "#2c221c", fontSize: 12 },
        },
        xAxis: {
          type: "category",
          data: labels,
          axisLine: { lineStyle: { color: "#cfc3b4" } },
          axisLabel: { color: "#6c5e53", fontSize: 10.5 },
        },
        yAxis: [
          {
            type: "value",
            min: 0,
            max: 100,
            splitLine: { lineStyle: { color: "#efe7dc" } },
            axisLabel: { color: "#6c5e53", fontSize: 11, formatter: "{value}%" },
          },
          {
            type: "value",
            min: 0,
            minInterval: 1,
            splitLine: { show: false },
            axisLabel: { color: "#6c5e53", fontSize: 11 },
          },
        ],
        series: [
          {
            name: "工具发现费用占比",
            type: "line",
            yAxisIndex: 0,
            smooth: 0.15,
            symbolSize: 7,
            itemStyle: { color: "#b84b39" },
            lineStyle: { width: 2.5, color: "#b84b39" },
            data: discoverShare,
          },
          {
            name: "缓存命中率",
            type: "line",
            yAxisIndex: 0,
            smooth: 0.15,
            symbolSize: 7,
            itemStyle: { color: "#3e755a" },
            lineStyle: { width: 2, type: "dashed", color: "#3e755a" },
            data: cacheRate,
          },
          {
            name: "重复发现",
            type: "bar",
            yAxisIndex: 1,
            barMaxWidth: 16,
            itemStyle: { color: "rgba(184, 75, 57, 0.28)", borderRadius: [4, 4, 0, 0] },
            data: redundant,
          },
          {
            name: "上下文压缩",
            type: "bar",
            yAxisIndex: 1,
            barMaxWidth: 16,
            itemStyle: { color: "rgba(81, 64, 57, 0.28)", borderRadius: [4, 4, 0, 0] },
            data: compactions,
          },
        ],
      },
      true
    );
  }

  function renderRunDetail(run, variant) {
    const tasks = run.variants.find((v) => v.variant === variant)?.tasks || [];
    if (!tasks.length) {
      return '<div class="detail-inner">—</div>';
    }
    const rows = tasks
      .map((t) => {
        const share = t.diagnostics?.discoverCostShare;
        const redundant = t.diagnostics?.redundantDiscoverCalls;
        return `<tr>
          <td class="task-id-cell">${escapeHtml(t.taskId)}</td>
          <td class="num">${t.successes}/${t.scheduled}</td>
          <td class="num">${t.validRewardMean !== null ? t.validRewardMean.toFixed(2) : "—"}</td>
          <td class="num">${escapeHtml(formatCost(t.costs, "reference"))}</td>
          <td class="num">${escapeHtml(t.diagnostics?.inferences ?? "—")}</td>
          <td class="num">${escapeHtml(formatTokens(t.tokens?.total))}</td>
          <td class="num">${escapeHtml(formatPct(t.tokens?.cacheHitRate))}</td>
          <td class="num">${escapeHtml(formatPct(share))}</td>
          <td class="num">${redundant !== null && redundant !== undefined ? redundant : "—"}</td>
          <td class="num">${escapeHtml(formatDuration(t.wallMsMean))}</td>
        </tr>`;
      })
      .join("");
    return `<div class="detail-inner">
      ${run.note ? `<p class="detail-note">${escapeHtml(run.note)}</p>` : ""}
      ${run.pricingTableVersion ? `<div class="detail-rates">参考费率表 ${escapeHtml(run.pricingTableVersion)}</div>` : ""}
      <table class="tasks-subtable">
        <thead>
          <tr>
            <th>Task</th>
            <th class="num">通过</th>
            <th class="num">奖励</th>
            <th class="num">参考费用</th>
            <th class="num">模型请求</th>
            <th class="num">Token</th>
            <th class="num">缓存命中</th>
            <th class="num">工具发现占比</th>
            <th class="num">重复发现</th>
            <th class="num">耗时</th>
          </tr>
        </thead>
        <tbody>${rows}</tbody>
      </table>
    </div>`;
  }

  function renderRunsTable(entries) {
    const ordered = [...entries].reverse();
    document.getElementById("runs-count").textContent = `${ordered.length}`;
    const costTh = document.getElementById("table-cost-th");
    if (costTh) {
      costTh.textContent = state.costBasis === "standard" ? "Standard" : "参考费用";
    }
    const tbody = document.getElementById("runs-tbody");
    tbody.innerHTML = "";

    for (const entry of ordered) {
      const { run, variant, key } = entry;
      const meta = seriesMeta(variant);
      const isExpanded = state.expandedKeys.has(key);
      const tr = document.createElement("tr");
      tr.className = `run-row${isExpanded ? " is-expanded" : ""}`;
      tr.dataset.entryKey = key;

      const commitHtml = variant.gitCommit
        ? `<a class="commit-link" href="${REPO_COMMIT_BASE}${encodeURIComponent(variant.gitCommit)}" target="_blank" rel="noopener">${escapeHtml(variant.gitCommit.slice(0, 7))}</a>`
        : "";
      const suiteLabel =
        run.taskSelection === "subset" ? `${run.suite}*` : run.suite;

      tr.innerHTML = `
        <td class="col-toggle"><span class="row-chevron" aria-hidden="true">▸</span></td>
        <td title="${escapeHtml(formatDateShort(run.recordedAt))}">${escapeHtml(formatDateCompact(run.recordedAt))}</td>
        <td><span class="suite-pill">${escapeHtml(suiteLabel)}</span></td>
        <td><span class="agent-badge ${meta.badge}">${escapeHtml(meta.label)}</span></td>
        <td class="version-cell">${escapeHtml(formatVersionLabel(variant))}${commitHtml}</td>
        <td>${escapeHtml(run.model)}${run.effort ? `/${escapeHtml(run.effort)}` : ""}</td>
        <td class="num">${escapeHtml(formatPct(variant.deliveryRate))}</td>
        <td class="num">${escapeHtml(formatCost(variant.costs, state.costBasis))}</td>
        <td class="num">${escapeHtml(formatPct(variant.tokens?.cacheHitRate))}</td>
        <td class="num">${escapeHtml(formatDuration(variant.latencyMs?.p50))}</td>
        <td class="num">${escapeHtml(formatPct(variant.diagnostics?.discoverCostShare))}</td>
        <td class="note-cell" title="${escapeHtml(run.note || "")}">${escapeHtml(run.note || "—")}</td>
      `;

      tr.addEventListener("click", async (event) => {
        if (event.target.closest("a")) {
          return;
        }
        if (state.expandedKeys.has(key)) {
          state.expandedKeys.delete(key);
          renderRunsTable(entries);
          return;
        }
        state.expandedKeys.add(key);
        renderRunsTable(entries);
        try {
          const detail = await fetchRunDetail(run.runId);
          const detailCell = tbody.querySelector(`tr[data-detail-for="${CSS.escape(key)}"] td`);
          if (detailCell) {
            detailCell.innerHTML = renderRunDetail(detail, variant.variant);
          }
        } catch {
          const detailCell = tbody.querySelector(`tr[data-detail-for="${CSS.escape(key)}"] td`);
          if (detailCell) {
            detailCell.innerHTML = '<div class="detail-inner">加载失败</div>';
          }
        }
      });

      tbody.appendChild(tr);

      if (isExpanded) {
        const detailTr = document.createElement("tr");
        detailTr.className = "detail-row";
        detailTr.dataset.detailFor = key;
        const cached = state.detailCache.get(run.runId);
        const content = cached
          ? renderRunDetail(cached, variant.variant)
          : '<div class="detail-inner">…</div>';
        detailTr.innerHTML = `<td colspan="12">${content}</td>`;
        tbody.appendChild(detailTr);
      }
    }
  }

  function renderAll() {
    const emptyEl = document.getElementById("empty-state");
    const contentEl = document.getElementById("bench-content");
    if (!state.runs.length) {
      emptyEl.hidden = false;
      contentEl.hidden = true;
      return;
    }
    emptyEl.hidden = true;
    contentEl.hidden = false;

    syncTaskSets();
    const runs = filteredRuns();
    const entries = flattenEntries(runs);
    renderKpis(entries);
    renderTrendChart(runs, entries);
    syncCompareSelectors(entries);
    renderCompareChart(entries);
    renderDiagnosticsChart(entries);
    renderRunsTable(entries);
  }

  function bindSegmented(containerId, attr, onChange) {
    const container = document.getElementById(containerId);
    container.addEventListener("click", (event) => {
      const btn = event.target.closest("button.seg-btn");
      if (!btn) {
        return;
      }
      container.querySelectorAll("button.seg-btn").forEach((el) => {
        const active = el === btn;
        el.classList.toggle("is-active", active);
        if (el.getAttribute("role") === "tab") {
          el.setAttribute("aria-selected", active ? "true" : "false");
        }
      });
      onChange(btn.getAttribute(attr));
    });
  }

  function initEvents() {
    bindSegmented("suite-segmented", "data-suite", (val) => {
      state.suite = val;
      renderAll();
    });
    bindSegmented("axis-segmented", "data-axis", (val) => {
      state.axis = val;
      renderAll();
    });
    bindSegmented("cost-segmented", "data-cost", (val) => {
      state.costBasis = val;
      renderAll();
    });
    bindSegmented("metric-segmented", "data-metric", (val) => {
      state.metric = val;
      renderAll();
    });
    bindSegmented("compare-dim-segmented", "data-dim", (val) => {
      state.compareDim = val;
      renderCompareChart(flattenEntries(filteredRuns()));
    });
    bindSegmented("diag-variant-segmented", "data-variant", (val) => {
      state.diagVariant = val;
      renderDiagnosticsChart(flattenEntries(filteredRuns()));
    });

    document.getElementById("tasks-select").addEventListener("change", (event) => {
      state.taskSet = event.target.value;
      renderAll();
    });
    document.getElementById("model-select").addEventListener("change", (event) => {
      state.model = event.target.value;
      renderAll();
    });
    document.getElementById("effort-select").addEventListener("change", (event) => {
      state.effort = event.target.value;
      renderAll();
    });
    document.getElementById("compare-anywork-select").addEventListener("change", (event) => {
      state.compareAnyworkKey = event.target.value;
      renderCompareChart(flattenEntries(filteredRuns()));
    });
    document.getElementById("compare-codex-select").addEventListener("change", (event) => {
      state.compareCodexKey = event.target.value;
      renderCompareChart(flattenEntries(filteredRuns()));
    });

    window.addEventListener("resize", () => {
      trendChart?.resize();
      compareChart?.resize();
      diagChart?.resize();
    });
  }

  async function bootstrap() {
    initEvents();
    try {
      const resp = await fetch(INDEX_URL, { cache: "no-cache" });
      if (!resp.ok) {
        throw new Error(`HTTP ${resp.status}`);
      }
      const payload = await resp.json();
      state.runs = Array.isArray(payload.runs) ? payload.runs : [];
    } catch {
      state.runs = [];
    }
    syncToolbarOptions();
    renderAll();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", bootstrap);
  } else {
    bootstrap();
  }
})();
