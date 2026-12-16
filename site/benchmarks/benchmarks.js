import { groupRuns, histories, metricValue, modelKey, observations, readIndex, series, taskKey } from "./history.js";



const $ = selector => document.querySelector(selector);
const esc = text => String(text).replace(/[&<>"']/g, c =>
  ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const number = value => value === null ? "—" : value.toLocaleString("en-US");
const pct = value => value === null ? "—" : `${(value * 100).toFixed(1)}%`;
const usd = value => value === null ? "—" : value > 0 && value < 0.01 ? "<$0.01" : `$${value.toFixed(2)}`;
const date = run => run.recordedAt.slice(0, 16).replace("T", " ");
const version = v => v.version ? `v${v.version.replace(/^v/, "")}` : "—";
const url = run => `./data/runs/${encodeURIComponent(run.runId)}.json`;
const taskLabel = id => ({
  "snorkel-ai/posthog-feat-personhog-writer-add": "PostHog",
  "abundant/kubernetes-rust-rewrite": "Kubernetes Rust 重写",
  "abundant/wasm-simd": "Wasm SIMD",
})[id] || id.split("/").at(-1);

function duration(ms) {
  if (ms === null) return "—";
  const s = Math.round(ms / 1000);
  if (s === 0 && ms > 0) return "<1 秒";
  return s < 60 ? `${s} 秒` : `${Math.floor(s / 60)} 分 ${s % 60} 秒`;
}

const metrics = {
  reward: ["平均奖励", n => n.toFixed(3)],
  cost: ["参考费用", usd],
  time: ["平均耗时", duration],
  cache: ["缓存命中率", pct],
  tokens: ["Tokens", number],
  delivery: ["通过率", pct],
  inferences: ["推理次数", number],
  toolCalls: ["工具调用", number],
  toolErrorRate: ["工具错误率", pct],
  redundantDiscoverCalls: ["重复发现", number],
  discoverCostShare: ["发现费用占比", pct],
  compactionCount: ["上下文压缩", number],
};
const columns = ["reward", "cost", "time", "cache", "tokens"];
function format(key, value) {
  return value === null ? "—" : metrics[key][1](value);
}

function cellText(key, stats) {
  if (key === "cost" && stats.costs.referenceUsd === null && stats.costs.knownReferenceUsd !== null) {
    return "部分 " + usd(Number(stats.costs.knownReferenceUsd));
  }
  return format(key, metricValue(stats, key));
}

function badge(key) {
  const { color, name, role } = series[key];
  return `<span class="badge" style="--series:${color}">
    <i class="shape ${key}" aria-hidden="true"></i><span>${name}${role ? `<span class="role"> · ${role}</span>` : ""}</span></span>`;
}

function options(select, items, current = 0) {
  select.replaceChildren(...items.map((text, i) => new Option(text, String(i))));
  select.selectedIndex = current;
}

let taskGroups, modelGroups, runs, rows;
let metric = "time";
let taskId = "";
let byVersion = false;
let revision = 0;
const details = new Map();
let chart;

async function fetchJSON(path) {
  const response = await fetch(path, { cache: "no-cache" });
  if (!response.ok) throw new Error(`无法读取报告（HTTP ${response.status}）`);
  return response.json();
}

function detail(run) {
  if (!details.has(run.runId)) {
    const request = fetchJSON(url(run)).then(json => {
      if (json.schemaVersion !== 1 || json.runId !== run.runId || json.planHash !== run.planHash) {
        throw new Error("报告与索引不匹配");
      }
      return json;
    }).catch(error => {
      details.delete(run.runId);
      throw error;
    });
    details.set(run.runId, request);
  }
  return details.get(run.runId);
}

function selectTasks() {
  const selected = taskGroups[$("#tasks").selectedIndex];
  modelGroups = groupRuns(selected, modelKey);
  options($("#model"), modelGroups.map(([run]) => {
    const model = run.model.replace(/^openai\//, "").replace(/^gpt-(.+)-astra$/, "GPT-$1 Astra");
    const intensity = run.effort ? ` · ${run.effort}` : "";
    const samples = run.attempts === 1 ? "" : ` · ${run.attempts} 次`;
    return model + intensity + samples + (run.passThreshold === 1 ? "" : ` · ≥ ${run.passThreshold}`);
  }));
  selectModel();
}

function selectModel() {
  runs = modelGroups[$("#model").selectedIndex];
  const current = runs.at(-1);
  const ids = current.taskIds;
  $("#scope").textContent = `${current.suite} · ${ids.length} 道题`;
  const picker = $("#task-picker");
  picker.hidden = ids.length === 1;
  picker.innerHTML = ["", ...ids].map(id =>
    `<button data-value="${esc(id)}">${id ? esc(taskLabel(id)) : "全部测例"}</button>`).join("");
  const pricing = [...new Set(runs.map(run => run.pricingTableVersion))].join("、");
  $("#source").textContent = `${current.dataset || current.suite} · 每组每题 ${current.attempts} 次 · 通过阈值 ${current.passThreshold} · 参考价表 ${pricing || "未指定"} · 均为 UTC 时间。`;
  selectTask("");
}

function toggle(container, value) {
  for (const el of $(container).querySelectorAll("button")) {
    el.setAttribute("aria-pressed", String(el.dataset.value === value));
  }
}

async function selectTask(id) {
  const request = ++revision;
  taskId = id;
  toggle("#task-picker", id);
  $("#status").hidden = true;
  $("#content").setAttribute("aria-busy", "true");
  try {
    const reports = id ? await Promise.all(runs.map(detail)) : runs;
    if (request !== revision) return;
    rows = observations(reports, id);
    const groups = histories(rows, metric);
    $("#legend").innerHTML = groups.map(g => badge(g.key)).join("");
    const latest = groups.map(g => g.latest);
    renderTable($("#latest"), latest, "最近实测");
    const freshness = $("#freshness");
    const newest = runs.at(-1);
    const mixed = latest.some(row => row.run.runId !== newest.runId);
    freshness.textContent = mixed
      ? "各组显示各自最近一次实测，日期不同的结果不属于同轮对比。"
      : newest.note || "";
    freshness.hidden = !freshness.textContent;
    const filter = $("#filter");
    filter.innerHTML = '<option value="">全部评测组</option>' +
      groups.map(({ key }) => `<option value="${key}">${series[key].name}</option>`).join("");
    renderHistory();
    draw();
  } catch (error) {
    if (request !== revision) return;
    rows = [];
    chart?.clear();
    for (const name of ["#latest", "#history", "#legend", "#hint", "#count", "#freshness"]) {
      $(name).replaceChildren();
    }
    showError(error);
  } finally {
    if (request === revision) $("#content").removeAttribute("aria-busy");
  }
}

function axisLabel(n) {
  if (metric === "cost") return `$${n}`;
  if (metric === "time") return n >= 60000 ? `${+(n / 60000).toFixed(1)} 分` : `${+(n / 1000).toFixed(1)} 秒`;
  if (metrics[metric][1] === pct) return `${+(n * 100).toFixed(1)}%`;
  if (metric === "tokens") return Intl.NumberFormat("en-US", { notation: "compact" }).format(n);
  return String(n);
}

// 一轮只有同次实测的横向对照。缺失值保留名称，不绘制零值柱。
function comparisonOptions(groups, ratio) {
  const names = groups.map(({ key, points }) =>
    series[key].name + (points[0][1] === null ? "  —" : ""));
  return {
    animation: false,
    grid: { left: 4, right: 88, top: 10, bottom: 8, containLabel: true },
    xAxis: {
      type: "value", min: 0, max: ratio ? 1 : undefined, splitNumber: 3,
      axisLabel: { formatter: axisLabel, hideOverlap: true, color: "#665d54" },
      splitLine: { lineStyle: { type: "dashed", color: "#dce1e5" } },
    },
    yAxis: {
      type: "category", inverse: true, data: names, axisTick: { show: false },
      axisLine: { show: false }, axisLabel: { color: "#54483e", fontWeight: 600 },
    },
    series: [{
      type: "bar", barMaxWidth: 32,
      data: groups.map(({ key, points: [[runId, value]] }) => ({
        key, runId, value,
        itemStyle: { color: series[key].color, borderRadius: [0, 4, 4, 0] },
        label: { show: value !== null, position: "right", distance: 7,
          formatter: () => format(metric, value), color: series[key].color, fontWeight: 600 },
      })),
    }],
  };
}

function draw() {
  const groups = histories(rows, metric);
  const label = metrics[metric][0];
  const target = $("#trend");
  if (!chart) {
    chart = echarts.init(target, null, { renderer: "svg" });
    new ResizeObserver(() => chart.resize()).observe(target);
    chart.on("click", ({ data, seriesId, seriesType }) => {
      const [runId, key] = seriesType === "bar" ? [data.runId, data.key] : [data.value[0], seriesId];
      const row = rows.find(r => r.run.runId === runId && r.variant.variant === key);
      if (!row) return;
      $("#filter").value = "";
      renderHistory();
      const button = document.getElementById(`history-${row.run.runId}-${key}`);
      button.click();
      button.focus({ preventScroll: true });
      button.scrollIntoView({ block: "center" });
    });
  }
  const byId = new Map();
  for (const row of rows) {
    const id = row.run.runId;
    if (!byId.has(id)) byId.set(id, []);
    byId.get(id).push(row);
  }
  const samples = groups.filter(g => g.points.some(([, n]) => n !== null));
  const noData = samples.length === 0;
  for (const [i, badge] of document.querySelectorAll("#legend .badge").entries()) {
    const missing = !samples.includes(groups[i]);
    badge.classList.toggle("missing", missing);
    badge.title = missing ? "该组没有完整的" + label + "数据" : "";
  }
  const axis = [...byId.keys()];
  const years = new Set(runs.map(r => r.recordedAt.slice(0, 4)));
  const sameDay = new Set(runs.map(r => r.recordedAt.slice(0, 10))).size < runs.length;
  const axisText = id => {
    const list = byId.get(id);
    const when = date(list[0].run);
    if (!byVersion) {
      const label = when.slice(years.size === 1 ? 5 : 0, 10).replaceAll("-", "/");
      return sameDay ? label + "\n" + when.slice(-5) : label;
    }
    return [...new Set(list.map(({ variant: v }) =>
      `${v.variant === "A" ? "Codex" : "Anywork"} ${version(v)}`))].join("\n");
  };
  const values = samples.flatMap(g => g.points.map(p => p[1])).filter(n => n !== null);
  const ratio = metrics[metric][1] === pct || (metric === "reward" && values.every(n => n >= 0 && n <= 1));
  const tooltip = params => {
    const list = byId.get(params[0]?.axisValue);
    if (!list) return "";
    return `<strong>${date(list[0].run)} UTC</strong><br>${label}` +
      list.map(({ variant, stats }) =>
        `<br>${badge(variant.variant)} ${esc(version(variant))}　<b>${esc(cellText(metric, stats))}</b>`
      ).join("") + "<br>点击实测点查看报告";
  };
  const single = axis.length === 1;
  const title = single ? "单轮对比" : "历史趋势";
  $("#trend-title").textContent = title;
  $("#axis").hidden = single;
  chart.setOption(single && !noData ? comparisonOptions(groups, ratio) : {
    animation: false,
    textStyle: { fontFamily: getComputedStyle(target).fontFamily, color: "#54483e", fontSize: 12 },
    tooltip: { trigger: "axis", confine: true, formatter: tooltip, axisPointer: { type: "line" } },
    grid: { left: byVersion ? 42 : 10, right: 82, top: 20, bottom: 10, containLabel: true },
    graphic: noData ? [{ type: "text", left: "center", top: "middle", style: { text: `暂无完整的${label}数据`, fill: "#6c5e53", fontSize: 15 } }] : [],
    xAxis: {
      show: !noData, type: "category", data: axis, boundaryGap: axis.length === 1,
      axisLine: { lineStyle: { color: "#b8afa7" } },
      axisTick: { alignWithLabel: true },
      axisLabel: { formatter: axisText, color: "#665d54", hideOverlap: true, lineHeight: 17, margin: 12 },
    },
    yAxis: {
      show: !noData, type: "value", splitNumber: 4, max: ratio ? 1 : undefined,
      min: metric === "cache" && !noData
        ? Math.max(0, Math.floor(Math.min(...values) * 20 - 1) / 20)
        : undefined,
      axisLabel: { formatter: axisLabel, margin: 12, hideOverlap: true },
      splitLine: { lineStyle: { type: "dashed", color: "#dce1e5" } },
    },
    series: samples.map(({ key, points }) => {
      const { name, color, symbol } = series[key];
      return {
        id: key, name, type: "line", symbol, showAllSymbol: true,
        smooth: false, connectNulls: false, symbolSize: symbol === "diamond" ? 13 : 10,
        lineStyle: { width: 2.5, color },
        itemStyle: { color: "#fff", borderWidth: 3, borderColor: color },
        labelLayout: { hideOverlap: true },
        data: points.map(([id, n], i) => {
          const overlap = byId.get(id).filter(r => metricValue(r.stats, metric) === n);
          const offset = overlap.findIndex(r => r.variant.variant === key) - (overlap.length - 1) / 2;
          return {
            value: [id, n],
            symbolOffset: [offset * 15, 0],
            label: {
              show: i === points.length - 1 && n !== null && axis.length <= 12,
              position: "right",
              color, fontWeight: 600, distance: 8,
              formatter: () => metric === "tokens" ? axisLabel(n) : format(metric, n).replaceAll(" ", ""),
            },
          };
        }),
      };
    }),
  }, true);
  target.setAttribute("aria-label", `${label}${title}，${axis.length} 轮，详见下方历史记录`);
  const partial = metric === "cost" && rows.some(({ stats }) =>
    stats.costs.referenceUsd === null && stats.costs.knownReferenceUsd !== null);
  const ratesDiffer = metric === "cost" && new Set(runs.map(run => run.pricingTableVersion)).size > 1;
  const context = single ? `${date(runs[0])} UTC · 点击横条查看详情` : "按实测时间排序，未测版本留空";
  $("#hint").textContent = `${label} · ${noData ? "暂无完整数据" : context}` +
    (partial ? "。费用不完整的记录仅在表中列出已知部分" : "") +
    (ratesDiffer ? "。各轮参考价表不同，详见记录" : "");
}

function renderTable(target, entries, caption) {
  if (!entries.length) {
    target.innerHTML = "<p>当前没有实测样本。</p>";
    return;
  }
  const headers = ["系列", "版本", "日期", ...columns.map(k => metrics[k][0]), "详情"];
  target.innerHTML = `<div class="table-wrap"><table aria-label="${caption}">
    <thead><tr>${headers.map(h => `<th scope="col">${h}</th>`).join("")}</tr></thead>
    <tbody>${entries.map(({ run, variant: v, stats }, index) => {
      const id = `${target.id}-${run.runId}-${v.variant}`;
      return `<tr class="sample">
        <th scope="row">${badge(v.variant)}</th>
        <td>${esc(version(v))}</td>
        <td><time title="${date(run)} UTC" datetime="${esc(run.recordedAt)}">${target.id === "history" ? date(run).slice(2) : run.recordedAt.slice(5, 10).replace("-", "/")}</time></td>
        ${columns.map(k => `<td data-label="${metrics[k][0]}">${esc(cellText(k, stats))}</td>`).join("")}
        <td><button class="expand" id="${id}" data-index="${index}" aria-expanded="false"
          aria-label="${esc(`${series[v.variant].name} ${version(v)} ${date(run)} 详情`)}">›</button></td>
      </tr>`;
    }).join("")}</tbody></table></div>`;
  target.onclick = async event => {
    const button = event.target.closest(".sample")?.querySelector(".expand");
    if (!button) return;
    const tr = button.closest("tr");
    if (button.getAttribute("aria-expanded") === "true") {
      button.setAttribute("aria-expanded", "false");
      tr.nextElementSibling.remove();
      return;
    }
    button.setAttribute("aria-expanded", "true");
    const row = document.createElement("tr");
    row.className = "extra";
    const cell = row.insertCell();
    cell.colSpan = headers.length;
    cell.textContent = "正在读取明细…";
    tr.after(row);
    const entry = entries[button.dataset.index];
    try {
      const full = await detail(entry.run);
      cell.innerHTML = description(entry, full);
    } catch (error) {
      cell.textContent = `明细加载失败，可收起后重试。${error.message}`;
    }
  };
}

function description({ variant: v, stats }, run) {
  const { diagnostics: d, costs, tokens } = stats;
  const commit = v.gitCommit && /^[0-9a-f]{7,40}$/i.test(v.gitCommit)
    ? `<a href="https://github.com/ZR233/anywork/commit/${v.gitCommit}">${v.gitCommit.slice(0, 8)}</a>` : "";
  const tasks = run.variants.find(item => item.variant === v.variant).tasks;
  const checks = tasks.map(task =>
    `<li><b>${esc(taskLabel(task.taskId))}</b>
      <span>奖励 ${format("reward", task.validRewardMean)}</span>
      <span>${task.successes}/${task.scheduled} 通过</span>
      <span>${esc(cellText("cost", task))}</span>
      <span>${esc(duration(task.wallMsMean))}</span>
      <span>缓存 ${pct(task.tokens.cacheHitRate)}</span>
    </li>`).join("");
  const comparisons = run.pairedComparisons
    .filter(p => (p.left === v.variant || p.right === v.variant) && p.meanRewardDifference !== null)
    .map(p => `${p.right} − ${p.left} 奖励差 ${p.meanRewardDifference.toFixed(3)}（${p.nTasks} 题${p.stableConclusionAllowed && p.interval95 ? "，95% 区间 " + p.interval95.map(n => n.toFixed(3)).join(" ~ ") : "，仅供参考"}）`);
  const info = [
    ["有效 / 调度", `${stats.valid} / ${stats.scheduled}`],
    ["通过率", pct(stats.deliveryRate)], ["超时", stats.timeouts],
    ["推理", number(d.inferences)], ["工具调用", number(d.toolCalls)], ["工具错误率", pct(d.toolErrorRate)],
    ["重复发现", number(d.redundantDiscoverCalls)], ["发现费用占比", pct(d.discoverCostShare)],
    ["上下文压缩", number(d.compactionCount)], ["输入", number(tokens.input)],
    ["缓存输入", number(tokens.cachedInput)], ["输出", number(tokens.output)],
  ];
  if (costs.referenceUsd === null && costs.knownReferenceUsd !== null) {
    info.push(["已知参考费用（部分）", usd(Number(costs.knownReferenceUsd))]);
  }
  for (const [label, key] of [["标准费用", "standardUsd"], ["实际费用", "actualUsd"], ["基线自报", "baselineReportedUsd"]]) {
    if (costs[key] !== null) info.push([label, usd(Number(costs[key]))]);
  }
  return `<div class="details">
    <div class="links"><b>${date(run)} UTC</b>${commit}<span>${esc(run.model)} · ${esc(run.effort || "默认")}</span>
      <span>参考价表 ${esc(run.pricingTableVersion || "—")}</span><a href="${url(run)}" target="_blank" rel="noopener">原始 JSON ↗</a></div>
    <dl>${info.map(([name, value]) => `<div><dt>${name}</dt><dd>${esc(value)}</dd></div>`).join("")}</dl>
    <ul>${checks}</ul>
    ${comparisons.length ? `<p>同轮全部测例　${esc(comparisons.join("　"))}</p>` : ""}
    ${run.note ? `<p>${esc(run.note)}</p>` : ""}
  </div>`;
}

function renderHistory() {
  const key = $("#filter").value;
  const selection = rows.filter(row => !key || row.variant.variant === key).reverse();
  $("#count").textContent = `${selection.length} 条`;
  renderTable($("#history"), selection, "历史记录");
}

function showError(error) {
  $("#status").hidden = false;
  $("#status").textContent = `加载失败。${error.message}`;
}

async function start() {
  const all = readIndex(await fetchJSON("./data/index.json"));
  if (!all.length) {
    $("#status").textContent = "暂无评测记录";
    return;
  }
  taskGroups = groupRuns(all, taskKey);
  options($("#tasks"), taskGroups.map(([run]) => {
    const ids = run.taskIds;
    const name = ids.length <= 3 ? ids.map(taskLabel).join(" + ") : `${run.dataset} · ${ids.length} 题`;
    const label = run.suite === "dev" ? name : `${run.suite} · ${name}`;
    const repeated = taskGroups.some(([other]) => other !== run && other.suite === run.suite &&
      other.taskIds.length === ids.length && other.taskIds.every(id => ids.includes(id)));
    return repeated ? `${label} · ${run.dataset}` : label;
  }));
  $("#tasks").onchange = selectTasks;
  $("#model").onchange = selectModel;
  $("#filter").onchange = renderHistory;
  $("#task-picker").onclick = event => {
    const button = event.target.closest("button");
    if (button) selectTask(button.dataset.value);
  };
  $("#metrics").onclick = event => {
    const button = event.target.closest("button");
    if (!button) return;
    metric = button.dataset.value;
    toggle("#metrics", metric);
    $("#diagnostics").value = "";
    draw();
  };
  $("#diagnostics").innerHTML = '<option value="">更多指标</option>' +
    Object.entries(metrics).filter(([k]) => !columns.includes(k))
      .map(([k, [name]]) => `<option value="${k}">${name}</option>`).join("");
  $("#diagnostics").onchange = event => {
    metric = event.target.value || "time";
    toggle("#metrics", metric);
    draw();
  };
  $("#axis").onclick = event => {
    byVersion = !byVersion;
    event.target.setAttribute("aria-pressed", String(byVersion));
    event.target.textContent = byVersion ? "按日期标注" : "按版本标注";
    draw();
  };
  $(".filters").hidden = false;
  $("#content").hidden = false;
  selectTasks();
}

start().catch(showError);
