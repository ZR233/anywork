'use strict';

// ============================================================================
// SYNTHETIC FIXTURES (Mirroring real CostSummary / CostLedger / Usage fields)
// ============================================================================

const HEADER_SCENARIOS = {
  'dual-real': {
    currencies: [
      { code: 'USD', sym: '$', val: 9.42 },
      { code: 'CNY', sym: '¥', val: 2.00 },
    ],
    actual: [{ code: 'CNY', sym: '¥', val: 2.00 }],
    coverageText: 'API 607/611 · ACP 0/6',
  },
  'dual-small': {
    currencies: [
      { code: 'USD', sym: '$', val: 1.31 },
      { code: 'CNY', sym: '¥', val: 0.52 },
    ],
    actual: [
      { code: 'USD', sym: '$', val: 1.31 },
      { code: 'CNY', sym: '¥', val: 0.52 },
    ],
    coverageText: 'API 48/48',
  },
  'single-complete': {
    currencies: [{ code: 'USD', sym: '$', val: 4.18 }],
    actual: [{ code: 'USD', sym: '$', val: 4.18 }],
    coverageText: 'API 124/124',
  },
  triple: {
    currencies: [
      { code: 'USD', sym: '$', val: 9.42 },
      { code: 'CNY', sym: '¥', val: 2.00 },
      { code: 'EUR', sym: '€', val: 0.80 },
    ],
    actual: [{ code: 'CNY', sym: '¥', val: 2.00 }],
    coverageText: '3 币种 · API 607/611',
  },
  zero: {
    currencies: [{ code: 'USD', sym: '$', val: 0.00 }],
    actual: [{ code: 'USD', sym: '$', val: 0.00 }],
    coverageText: '套餐内 · 0 额外费用',
  },
  unknown: {
    currencies: [],
    actual: [],
    unknown: true,
    coverageText: 'API 0/12 已计价',
  },
};

const SESSION_DATA = {
  totals: {
    standard: {
      amounts: [
        { currency: 'USD', sym: '$', amount: 9.42, estimated: 9.42, confirmed: null },
        { currency: 'CNY', sym: '¥', amount: 2.00, estimated: 2.00, confirmed: null },
      ],
      apiKnown: 607, apiTotal: 611,
      acpKnown: 0, acpTotal: 6,
    },
    actual: {
      amounts: [
        { currency: 'CNY', sym: '¥', amount: 2.00, estimated: 2.00, confirmed: null },
      ],
      apiKnown: 309, apiTotal: 611,
      acpKnown: 0, acpTotal: 6,
    },
  },
  groups: {
    agent: [
      {
        id: 'ag-root',
        name: '重构费用界面布局',
        role: '主',
        isRoot: true,
        tag: 'gpt-6.2-sol',
        standard: { USD: 5.84, CNY: 0.62 },
        actual: { CNY: 0.62 },
        stdCov: { apiK: 342, apiT: 344, acpK: 0, acpT: 0 },
        actCov: { apiK: 148, apiT: 344, acpK: 0, acpT: 0 },
      },
      {
        id: 'ag-impl',
        name: '状态栏与条形图组件重构',
        role: '实现',
        isRoot: false,
        tag: 'gpt-6-astra',
        standard: { USD: 2.46 },
        actual: {},
        stdCov: { apiK: 164, apiT: 164, acpK: 0, acpT: 0 },
        actCov: { apiK: 0, apiT: 164, acpK: 0, acpT: 0 },
      },
      {
        id: 'ag-explore',
        name: '盘点现有账本字段与聚合能力',
        role: '探索',
        isRoot: false,
        tag: 'deepseek-flash',
        standard: { CNY: 1.38 },
        actual: { CNY: 1.38 },
        stdCov: { apiK: 72, apiT: 72, acpK: 0, acpT: 0 },
        actCov: { apiK: 72, apiT: 72, acpK: 0, acpT: 0 },
      },
      {
        id: 'ag-review',
        name: '双口径计价不变量审查',
        role: '审查',
        isRoot: false,
        tag: 'gpt-6.1-sol · ACP',
        standard: { USD: 1.12 },
        actual: {},
        stdCov: { apiK: 29, apiT: 31, acpK: 0, acpT: 6 },
        actCov: { apiK: 0, apiT: 31, acpK: 0, acpT: 6 },
      },
    ],
    purpose: [
      {
        id: 'p-main', name: '主对话', role: null, tag: '主执行链路',
        standard: { USD: 8.91, CNY: 1.78 },
        actual: { CNY: 1.78 },
        stdCov: { apiK: 561, apiT: 565, acpK: 0, acpT: 6 },
        actCov: { apiK: 280, apiT: 565, acpK: 0, acpT: 6 },
      },
      {
        id: 'p-summary', name: '摘要与压缩', role: null, tag: 'context compaction',
        standard: { USD: 0.42, CNY: 0.18 },
        actual: { CNY: 0.18 },
        stdCov: { apiK: 34, apiT: 34, acpK: 0, acpT: 0 },
        actCov: { apiK: 21, apiT: 34, acpK: 0, acpT: 0 },
      },
      {
        id: 'p-unknown', name: '未归类', role: null, tag: '历史 / 外部调用',
        standard: { USD: 0.09, CNY: 0.04 },
        actual: { CNY: 0.04 },
        stdCov: { apiK: 12, apiT: 12, acpK: 0, acpT: 0 },
        actCov: { apiK: 8, apiT: 12, acpK: 0, acpT: 0 },
      },
    ],
    account: [
      {
        id: 'acc-openai', name: 'OpenAI Workspace', role: '订阅', tag: '订阅 · 超额未知',
        standard: { USD: 9.42 },
        actual: {},
        stdCov: { apiK: 298, apiT: 302, acpK: 0, acpT: 0 },
        actCov: { apiK: 0, apiT: 302, acpK: 0, acpT: 0 },
      },
      {
        id: 'acc-ds', name: 'DeepSeek 官方 API', role: '按量', tag: '官方费率 · CNY',
        standard: { CNY: 2.00 },
        actual: { CNY: 2.00 },
        stdCov: { apiK: 309, apiT: 309, acpK: 0, acpT: 0 },
        actCov: { apiK: 309, apiT: 309, acpK: 0, acpT: 0 },
      },
      {
        id: 'acc-acp', name: 'Gemini ACP', role: 'ACP', tag: '未上报费用',
        standard: {},
        actual: {},
        stdCov: { apiK: 0, apiT: 0, acpK: 0, acpT: 6 },
        actCov: { apiK: 0, apiT: 0, acpK: 0, acpT: 6 },
      },
    ],
    model: [
      {
        id: 'm-1', name: 'gpt-6.2-sol', role: null, tag: 'OpenAI Workspace',
        standard: { USD: 5.84 }, actual: {},
        stdCov: { apiK: 175, apiT: 177, acpK: 0, acpT: 0 },
        actCov: { apiK: 0, apiT: 177, acpK: 0, acpT: 0 },
      },
      {
        id: 'm-2', name: 'gpt-6-astra', role: null, tag: 'OpenAI Workspace',
        standard: { USD: 2.46 }, actual: {},
        stdCov: { apiK: 94, apiT: 94, acpK: 0, acpT: 0 },
        actCov: { apiK: 0, apiT: 94, acpK: 0, acpT: 0 },
      },
      {
        id: 'm-3', name: 'deepseek-flash', role: null, tag: 'DeepSeek 官方 API',
        standard: { CNY: 2.00 }, actual: { CNY: 2.00 },
        stdCov: { apiK: 309, apiT: 309, acpK: 0, acpT: 0 },
        actCov: { apiK: 309, apiT: 309, acpK: 0, acpT: 0 },
      },
      {
        id: 'm-4', name: 'gpt-6.1-sol', role: null, tag: 'OpenAI Workspace',
        standard: { USD: 1.12 }, actual: {},
        stdCov: { apiK: 29, apiT: 31, acpK: 0, acpT: 0 },
        actCov: { apiK: 0, apiT: 31, acpK: 0, acpT: 0 },
      },
    ],
  },
};

const STATS_BY_PERIOD = {
  '7d': {
    scale: 1,
    totals: {
      standard: {
        amounts: [
          { currency: 'USD', sym: '$', amount: 40.74, estimated: 40.74, confirmed: null },
          { currency: 'CNY', sym: '¥', amount: 4.32, estimated: 4.32, confirmed: null },
        ],
        apiKnown: 1785, apiTotal: 16018,
        acpKnown: 0, acpTotal: 19,
      },
      actual: {
        amounts: [
          { currency: 'CNY', sym: '¥', amount: 4.32, estimated: 4.32, confirmed: null },
        ],
        apiKnown: 654, apiTotal: 16018,
        acpKnown: 0, acpTotal: 19,
      },
    },
  },
  '30d': {
    scale: 3.1,
    totals: {
      standard: {
        amounts: [
          { currency: 'USD', sym: '$', amount: 126.40, estimated: 118.20, confirmed: 8.20 },
          { currency: 'CNY', sym: '¥', amount: 14.85, estimated: 14.85, confirmed: null },
        ],
        apiKnown: 5412, apiTotal: 39200,
        acpKnown: 14, acpTotal: 52,
      },
      actual: {
        amounts: [
          { currency: 'USD', sym: '$', amount: 8.20, estimated: null, confirmed: 8.20 },
          { currency: 'CNY', sym: '¥', amount: 14.85, estimated: 14.85, confirmed: null },
        ],
        apiKnown: 2140, apiTotal: 39200,
        acpKnown: 14, acpTotal: 52,
      },
    },
  },
  all: {
    scale: 5.8,
    totals: {
      standard: {
        amounts: [
          { currency: 'USD', sym: '$', amount: 238.92, estimated: 221.10, confirmed: 17.82 },
          { currency: 'CNY', sym: '¥', amount: 29.60, estimated: 29.60, confirmed: null },
        ],
        apiKnown: 10940, apiTotal: 68410,
        acpKnown: 31, acpTotal: 96,
      },
      actual: {
        amounts: [
          { currency: 'USD', sym: '$', amount: 17.82, estimated: null, confirmed: 17.82 },
          { currency: 'CNY', sym: '¥', amount: 29.60, estimated: 29.60, confirmed: null },
        ],
        apiKnown: 4680, apiTotal: 68410,
        acpKnown: 31, acpTotal: 96,
      },
    },
  },
};

const STATS_MODELS_7D = [
  { id: 'gpt-6.2-sol', name: 'gpt-6.2-sol', std: { USD: 27.44 }, act: {}, stdK: 665, stdT: 10378, actK: 0, actT: 10378, kind: 'API' },
  { id: 'gpt-6-astra', name: 'gpt-6-astra', std: { USD: 5.61 }, act: {}, stdK: 40, stdT: 55, actK: 0, actT: 55, kind: 'API' },
  { id: 'gpt-6.2-astra', name: 'gpt-6.2-astra', std: { USD: 5.07 }, act: {}, stdK: 56, stdT: 700, actK: 0, actT: 700, kind: 'API' },
  { id: 'gpt-6.1-sol', name: 'gpt-6.1-sol', std: { USD: 2.06 }, act: {}, stdK: 122, stdT: 3166, actK: 0, actT: 3166, kind: 'API' },
  { id: 'gpt-6-luna', name: 'gpt-6-luna', std: { USD: 0.57 }, act: {}, stdK: 248, stdT: 418, actK: 0, actT: 418, kind: 'API' },
  { id: 'deepseek-flash', name: 'deepseek-flash', std: { CNY: 4.32 }, act: { CNY: 4.32 }, stdK: 654, stdT: 654, actK: 654, actT: 654, kind: 'API' },
  { id: 'gpt-6.1-terra', name: 'gpt-6.1-terra', std: {}, act: {}, stdK: 0, stdT: 564, actK: 0, actT: 564, kind: 'API' },
  { id: 'MiniMax-M4', name: 'MiniMax-M4', std: {}, act: {}, stdK: 0, stdT: 41, actK: 0, actT: 41, kind: 'API' },
  { id: 'glm-5.3', name: 'glm-5.3', std: {}, act: {}, stdK: 0, stdT: 26, actK: 0, actT: 26, kind: 'API' },
  { id: 'glm-5.3-flash', name: 'glm-5.3-flash', std: {}, act: {}, stdK: 0, stdT: 9, actK: 0, actT: 9, kind: 'API' },
  { id: 'glm-5.4', name: 'glm-5.4', std: {}, act: {}, stdK: 0, stdT: 7, actK: 0, actT: 7, kind: 'API' },
  { id: 'gemini-4-neon', name: 'gemini-4-neon', std: {}, act: {}, stdK: 0, stdT: 5, actK: 0, actT: 5, kind: 'ACP' },
  { id: 'gemini-4-hydrogen', name: 'gemini-4-hydrogen', std: {}, act: {}, stdK: 0, stdT: 1, actK: 0, actT: 1, kind: 'ACP' },
];

const STATS_OTHER_GROUPS = {
  account: [
    { id: 'acc-oai', name: 'OpenAI Workspace', badge: '订阅', std: { USD: 40.74 }, act: {}, stdK: 1131, stdT: 14717, actK: 0, actT: 14717, kind: 'API' },
    { id: 'acc-ds', name: 'DeepSeek 官方 API', badge: '按量', std: { CNY: 4.32 }, act: { CNY: 4.32 }, stdK: 654, stdT: 654, actK: 654, actT: 654, kind: 'API' },
    { id: 'acc-zhipu', name: '智谱 GLM', badge: '未配费率', std: {}, act: {}, stdK: 0, stdT: 42, actK: 0, actT: 42, kind: 'API' },
    { id: 'acc-mm', name: 'MiniMax', badge: '未配费率', std: {}, act: {}, stdK: 0, stdT: 41, actK: 0, actT: 41, kind: 'API' },
    { id: 'acc-acp', name: 'Antigravity ACP', badge: 'ACP', std: {}, act: {}, stdK: 0, stdT: 19, actK: 0, actT: 19, kind: 'ACP' },
  ],
  purpose: [
    { id: 'main', name: '主对话', std: { USD: 36.18, CNY: 3.64 }, act: { CNY: 3.64 }, stdK: 1520, stdT: 14120, actK: 540, actT: 14120, kind: 'API' },
    { id: 'review', name: '审查', std: { USD: 2.94, CNY: 0.22 }, act: { CNY: 0.22 }, stdK: 118, stdT: 980, actK: 42, actT: 980, kind: 'API' },
    { id: 'summary', name: '摘要', std: { USD: 1.38, CNY: 0.34 }, act: { CNY: 0.34 }, stdK: 102, stdT: 612, actK: 52, actT: 612, kind: 'API' },
    { id: 'title', name: '标题生成', std: { USD: 0.24, CNY: 0.12 }, act: { CNY: 0.12 }, stdK: 45, stdT: 306, actK: 20, actT: 306, kind: 'API' },
  ],
  agent: [
    { id: 'a1', name: '重构费用界面 · 主智能体', badge: '主', std: { USD: 14.20, CNY: 1.48 }, act: { CNY: 1.48 }, stdK: 480, stdT: 3820, actK: 210, actT: 3820, kind: 'API' },
    { id: 'a2', name: '增量统计迁移 · 实现', badge: '子', std: { USD: 11.86, CNY: 0.92 }, act: { CNY: 0.92 }, stdK: 390, stdT: 4920, actK: 140, actT: 4920, kind: 'API' },
    { id: 'a3', name: 'ACP 协议适配 · 主智能体', badge: '主', std: { USD: 8.42 }, act: {}, stdK: 312, stdT: 3210, actK: 0, actT: 3210, kind: 'API' },
    { id: 'a4', name: '测试矩阵验证 · 探索', badge: '子', std: { USD: 6.26, CNY: 1.92 }, act: { CNY: 1.92 }, stdK: 603, stdT: 4068, actK: 304, actT: 4068, kind: 'API' },
  ],
};

const STATS_DAILY_7D = [
  { day: '11/30', USD: 3.12, CNY: 0.44 },
  { day: '12/01', USD: 6.84, CNY: 0.82 },
  { day: '12/02', USD: 4.20, CNY: 0.36 },
  { day: '12/03', USD: 9.65, CNY: 1.12 },
  { day: '12/04', USD: 5.41, CNY: 0.58 },
  { day: '12/05', USD: 7.38, CNY: 0.64 },
  { day: '12/06', USD: 4.14, CNY: 0.36 },
];

const PERF_SUMMARIES = [
  {
    modelId: 'gpt-6.2-sol', account: 'OpenAI Workspace',
    tps: 84.2, samples: 10378, outTokens: '4.82M', ttft: '0.91s', avgResp: '14.6s',
    efforts: [
      { effort: 'high', tier: 'flex', tps: 76.8, samples: 4120, outTokens: '2.45M', ttft: '1.12s', avgResp: '19.4s' },
      { effort: 'medium', tier: 'default', tps: 91.4, samples: 6258, outTokens: '2.37M', ttft: '0.78s', avgResp: '11.4s' },
    ],
  },
  {
    modelId: 'gpt-6.1-sol', account: 'OpenAI Workspace',
    tps: 79.5, samples: 3166, outTokens: '1.18M', ttft: '0.88s', avgResp: '11.2s',
    efforts: [{ effort: 'medium', tier: 'default', tps: 79.5, samples: 3166, outTokens: '1.18M', ttft: '0.88s', avgResp: '11.2s' }],
  },
  {
    modelId: 'gpt-6.2-astra', account: 'OpenAI Workspace',
    tps: 64.8, samples: 700, outTokens: '420K', ttft: '1.34s', avgResp: '18.5s',
    efforts: [{ effort: 'high', tier: 'default', tps: 64.8, samples: 700, outTokens: '420K', ttft: '1.34s', avgResp: '18.5s' }],
  },
  {
    modelId: 'deepseek-flash', account: 'DeepSeek 官方 API',
    tps: 112.6, samples: 654, outTokens: '890K', ttft: '0.54s', avgResp: '7.8s',
    efforts: [{ effort: 'none', tier: 'default', tps: 112.6, samples: 654, outTokens: '890K', ttft: '0.54s', avgResp: '7.8s' }],
  },
  {
    modelId: 'gpt-6.1-terra', account: 'OpenAI Workspace',
    tps: 128.4, samples: 564, outTokens: '310K', ttft: '0.42s', avgResp: '4.3s',
    efforts: [],
  },
  {
    modelId: 'gpt-6-luna', account: 'OpenAI Workspace',
    tps: 96.1, samples: 418, outTokens: '215K', ttft: '0.63s', avgResp: '6.1s',
    efforts: [],
  },
];

const HISTORY_SAMPLES = [
  { id: 'c1', time: '11:20:42', model: 'gpt-6.2-sol', actualModel: null, account: 'OpenAI Workspace', source: 'Native', effort: 'high', tokens: '1,840', ttft: '1.08s', total: '21.4s', speed: '86.0 tok/s', mismatch: false },
  { id: 'c2', time: '11:18:15', model: 'deepseek-flash', actualModel: null, account: 'DeepSeek 官方 API', source: 'Native', effort: '—', tokens: '2,410', ttft: '0.51s', total: '19.8s', speed: '121.7 tok/s', mismatch: false },
  { id: 'c3', time: '11:14:03', model: 'gpt-6.2-sol', actualModel: 'gpt-6.2-sol-2026-11', account: 'OpenAI Workspace', source: 'Native', effort: 'medium', tokens: '960', ttft: '0.82s', total: '11.3s', speed: '84.9 tok/s', mismatch: true },
  { id: 'c4', time: '11:09:48', model: 'gpt-6.2-astra', actualModel: null, account: 'OpenAI Workspace', source: 'Native', effort: 'high', tokens: '3,120', ttft: '1.41s', total: '48.2s', speed: '64.7 tok/s', mismatch: false },
  { id: 'c5', time: '11:05:19', model: 'gpt-6.1-sol', actualModel: null, account: 'OpenAI Workspace', source: 'Native', effort: 'medium', tokens: '1,290', ttft: '0.90s', total: '16.5s', speed: '78.2 tok/s', mismatch: false },
  { id: 'c6', time: '10:58:02', model: 'gemini-4-neon', actualModel: null, account: 'Antigravity ACP', source: 'ACP', effort: '—', tokens: '1,510', ttft: '0.76s', total: '14.2s', speed: '≈ 106.3 tok/s', mismatch: false },
];

const ACCOUNT_CARDS = [
  {
    id: 'acc-ds',
    name: 'DeepSeek',
    sub: 'https://api.deepseek.com',
    badge: '按量计费',
    badgeDot: '#42604c',
    canRefresh: true,
    delayMs: 800,
    type: 'balance',
    health: '余额充足',
    metrics: [
      { label: '可用余额 · CNY', value: '¥ 3271.68', primary: true },
      { label: '赠金余额', value: '¥ 0.00' },
      { label: '充值金额', value: '¥ 3271.68' },
    ],
  },
  {
    id: 'acc-mm',
    name: 'MiniMax China M Plan',
    sub: 'https://api.minimax.cn',
    badge: '订阅 / 套餐',
    badgeDot: '#55798c',
    canRefresh: true,
    delayMs: 1500,
    type: 'quotas',
    quotas: [
      { label: '5 小时额度', pctText: '剩余 99.0%', pct: 99, reset: '将于 2026-12-06 16:07 重置' },
      { label: '每周额度', pctText: '剩余 77.0%', pct: 77, reset: '将于 2026-12-11 17:00 重置' },
    ],
  },
  {
    id: 'acc-oai',
    name: 'OpenAI',
    isDefault: true,
    sub: 'https://ai.muxai.net',
    badge: '订阅 / 套餐',
    badgeDot: '#55798c',
    canRefresh: false,
    type: 'unsupported',
    text: '此账号暂不支持用量查询。',
  },
  {
    id: 'acc-zhipu',
    name: 'Zhipu Coding Plan',
    sub: 'https://open.bigmodel.cn',
    badge: '订阅 / 套餐',
    badgeDot: '#55798c',
    canRefresh: true,
    delayMs: 2200,
    type: 'quotas',
    alert: '余额不足 · max',
    quotas: [
      { label: 'MCP 额度', pctText: '剩余 3840.0', pct: 96, reset: '将于 2026-12-15 09:16 重置' },
      { label: '5 小时额度', pctText: '剩余 93.0%', pct: 93, reset: '将于 2026-12-06 13:09 重置' },
      { label: '每周额度', pctText: '剩余 0.0%', pct: 0, reset: '将于 2026-12-08 12:00 重置', warn: true },
    ],
  },
  {
    id: 'acc-agy',
    name: 'Antigravity',
    sub: '官方受管 · Antigravity · v1.5.2',
    badge: '已连接',
    badgeDot: '#42604c',
    badgeBg: '#e5ebe2',
    canRefresh: true,
    delayMs: 2900,
    type: 'groups',
    groups: [
      {
        title: 'Gemini Models',
        quotas: [
          { label: 'Weekly Limit Remaining', pctText: '剩余 93%', pct: 93, reset: '将于 2026-12-13 08:22 重置' },
          { label: 'Five Hour Limit Remaining', pctText: '剩余 72%', pct: 72, reset: '将于 2026-12-06 13:22 重置' },
        ],
      },
      {
        title: 'Claude and GPT models',
        quotas: [
          { label: 'Weekly Limit Remaining', pctText: '剩余 100%', pct: 100 },
          { label: 'Five Hour Limit Remaining', pctText: '剩余 100%', pct: 100 },
        ],
      },
    ],
  },
];

// ============================================================================
// STATE
// ============================================================================
const params = new URLSearchParams(window.location.search);
const initialView = ['all', 'header', 'dialog', 'stats', 'accounts'].includes(params.get('view'))
  ? params.get('view')
  : 'all';
const initialWidth = params.get('width') === 'narrow' ? 'narrow' : 'desktop';
const isEmbed = params.get('embed') === '1';

const state = {
  view: initialView,
  width: initialWidth,
  embed: isEmbed,
  headerScenario: 'dual-real',
  simTimer: null,
  simValues: null,

  dialogDim: 'standard',
  dialogGroup: 'agent',
  dialogGeekRows: false,
  dialogExpandedRow: null,
  dialogTelemetryOpen: false,

  statsTab: 'costs',
  statsPeriod: '7d',
  statsDim: 'standard',
  statsGroup: 'model',
  statsGeekRows: false,
  statsExpandedRow: null,
  statsUnpricedOpen: false,
  statsTelemetryOpen: false,

  perfExpandedModel: 'gpt-6.2-sol',
  histModelFilter: '',
  histMismatchesOnly: false,

  accMode: 'new',
  accLoadingIds: new Set(),
  accTimers: [],
  accBaselineTop: null,
  accMaxShift: 0,
};

const fmtMoney = (code, val) => {
  const sym = code === 'USD' ? '$' : code === 'CNY' ? '¥' : code === 'EUR' ? '€' : `${code} `;
  return `${sym}${val.toFixed(2)}`;
};

const fmtPct = (k, t) => (t === 0 ? '—' : `${((k / t) * 100).toFixed(k === t ? 0 : 1)}%`);

// ============================================================================
// WORKBENCH CHROME
// ============================================================================
function renderChrome() {
  if (state.embed) {
    document.body.classList.add('is-embed');
    document.getElementById('workbench-chrome').classList.add('hidden');
  }

  document.querySelectorAll('#view-tabs .cs-seg-btn').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.view === state.view);
  });
  document.querySelectorAll('.cs-width-btn').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.width === state.width);
  });

  const show = (id, visible) => document.getElementById(id).classList.toggle('hidden', !visible);
  show('sec-header', state.view === 'all' || state.view === 'header');
  show('sec-dialog', state.view === 'all' || state.view === 'dialog');
  show('sec-stats', state.view === 'all' || state.view === 'stats');
  show('sec-accounts', state.view === 'all' || state.view === 'accounts');

  const narrow = state.width === 'narrow';
  document.getElementById('frame-header').classList.toggle('is-narrow', narrow);
  document.getElementById('frame-dialog').classList.toggle('is-narrow', narrow);
  document.getElementById('frame-stats').classList.toggle('is-narrow', narrow);
  document.getElementById('frame-accounts').classList.toggle('is-narrow', narrow);
}

// ============================================================================
// 01: SESSION HEADER
// ============================================================================
function renderHeader() {
  const base = HEADER_SCENARIOS[state.headerScenario];
  const currencies = state.simValues || base.currencies;
  const contentEl = document.getElementById('header-cost-content');
  const btn = document.getElementById('header-cost-btn');

  if (base.unknown || currencies.length === 0) {
    contentEl.innerHTML = '<span style="color:var(--s-outline)">—</span>';
    btn.style.minWidth = '48px';
  } else {
    const visible = currencies.slice(0, 2);
    const overflow = currencies.length - visible.length;
    const parts = visible
      .map((c) => `<span>${c.sym}${c.val.toFixed(2)}</span>`)
      .join('<span class="cs-plus">+</span>');
    const extra = overflow > 0 ? `<span class="cs-extra-cur">+${overflow}</span>` : '';
    contentEl.innerHTML = `${parts}${extra}`;
    btn.style.minWidth = visible.length === 1 ? '72px' : '132px';
  }

  document.getElementById('tip-std').textContent = currencies.length
    ? currencies.map((c) => `${c.sym}${c.val.toFixed(2)}`).join(' + ')
    : '未知';
  document.getElementById('tip-act').textContent = base.actual.length
    ? base.actual.map((c) => `${c.sym}${c.val.toFixed(2)}`).join(' + ')
    : '未知';
  document.getElementById('tip-cov').innerHTML = `<span>计价覆盖</span><span>${base.coverageText}</span>`;

  requestAnimationFrame(() => {
    const w = Math.round(btn.getBoundingClientRect().width);
    document.getElementById('header-chip-width').textContent = `${w}px`;
  });
}

// ============================================================================
// SHARED: DUAL KPI & TELEMETRY
// ============================================================================
function renderDualKpi(containerId, totals, activeDim, onSelect) {
  const el = document.getElementById(containerId);
  const dims = [
    { key: 'standard', label: '标准费用', data: totals.standard },
    { key: 'actual', label: '实际费用', data: totals.actual },
  ];

  el.innerHTML = dims
    .map(({ key, label, data }) => {
      const active = activeDim === key;
      const hasEst = data.amounts.some((a) => a.estimated != null);
      const hasConf = data.amounts.some((a) => a.confirmed != null);

      const amountsHtml = data.amounts.length
        ? data.amounts
            .map(
              (a, idx) =>
                `<span class="${idx === 0 ? 'cs-amount-main' : 'cs-amount-sub'} tabular">${a.sym}${a.amount.toFixed(2)}</span>`
            )
            .join('<span class="cs-plus" style="margin:0 4px;">+</span>')
        : '<span class="cs-amount-unknown tabular">未知</span>';

      const tags = [];
      if (hasEst && hasConf) tags.push('<span class="cs-tag">估算+确认</span>');
      else if (hasEst) tags.push('<span class="cs-tag">估算</span>');
      else if (hasConf) tags.push('<span class="cs-tag cs-tag-confirmed">确认</span>');

      return `
        <button type="button" data-kpi="${key}" class="cs-kpi-card ${active ? 'is-active' : ''}">
          <div class="cs-kpi-top">
            <span class="cs-kpi-label-wrap">
              <span class="cs-kpi-dot"></span>
              <span>${label}</span>
            </span>
            <span>${tags.join('')}</span>
          </div>
          <div class="cs-kpi-amounts">${amountsHtml}</div>
        </button>
      `;
    })
    .join('');

  el.querySelectorAll('[data-kpi]').forEach((btn) => {
    btn.addEventListener('click', () => onSelect(btn.dataset.kpi));
  });
}

function renderTelemetryGrid(totals) {
  const renderCol = (title, t) => {
    const estList = t.amounts.filter((a) => a.estimated != null).map((a) => `${a.sym}${a.estimated.toFixed(2)}`).join(' + ') || '—';
    const confList = t.amounts.filter((a) => a.confirmed != null).map((a) => `${a.sym}${a.confirmed.toFixed(2)}`).join(' + ') || '—';
    return `
      <div class="cs-tel-col">
        <div class="cs-tel-head">${title}</div>
        <div class="cs-tel-row tabular"><span>API 尝试</span><span>${t.apiKnown.toLocaleString()} / ${t.apiTotal.toLocaleString()} 已计价</span></div>
        <div class="cs-tel-row tabular"><span>ACP 提示</span><span>${t.acpKnown.toLocaleString()} / ${t.acpTotal.toLocaleString()} 已计价</span></div>
        <div class="cs-tel-row tabular"><span>估算金额</span><span>${estList}</span></div>
        <div class="cs-tel-row tabular"><span>已确认</span><span>${confList}</span></div>
      </div>
    `;
  };
  return `<div class="cs-telemetry-grid">${renderCol('标准口径', totals.standard)}${renderCol('实际口径', totals.actual)}</div>`;
}

// ============================================================================
// 02: SESSION COST DIALOG
// ============================================================================
function renderDialog() {
  renderDualKpi('dialog-kpi-grid', SESSION_DATA.totals, state.dialogDim, (dim) => {
    state.dialogDim = dim;
    state.dialogExpandedRow = null;
    renderDialog();
  });

  document.querySelectorAll('.dlg-tab').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.group === state.dialogGroup);
  });

  const dim = state.dialogDim;
  const items = SESSION_DATA.groups[state.dialogGroup];
  const byCurrency = {};
  const unpriced = [];

  for (const item of items) {
    const map = dim === 'standard' ? item.standard : item.actual;
    const entries = Object.entries(map);
    if (entries.length === 0) unpriced.push(item);
    else {
      for (const [cur, val] of entries) (byCurrency[cur] ||= []).push({ item, cur, val });
    }
  }

  const currencies = Object.keys(byCurrency).sort((a, b) => (a === 'USD' ? -1 : b === 'USD' ? 1 : a.localeCompare(b)));
  const barsEl = document.getElementById('dialog-bars');

  let html = currencies
    .map((cur) => {
      const list = byCurrency[cur].sort((a, b) => b.val - a.val);
      const maxVal = Math.max(...list.map((x) => x.val), 0.0001);
      const sumVal = list.reduce((s, x) => s + x.val, 0);

      const rowsHtml = list
        .map(({ item, val }) => {
          const widthPct = Math.max(4, Math.round((val / maxVal) * 100));
          const sharePct = Math.round((val / sumVal) * 100);
          const cov = dim === 'standard' ? item.stdCov : item.actCov;
          const totalCalls = cov.apiT + cov.acpT;
          const knownCalls = cov.apiK + cov.acpK;
          const rowKey = `${cur}:${item.id}`;
          const expanded = state.dialogExpandedRow === rowKey;

          const roleBadge = item.role
            ? `<span class="cs-role-badge ${item.isRoot ? 'is-root' : ''}">${item.role}</span>`
            : '';
          const branchPrefix = state.dialogGroup === 'agent' && !item.isRoot ? '<span class="cs-branch">↳</span>' : '';
          const geekInline = state.dialogGeekRows
            ? `<span class="cs-tag tabular">${knownCalls}/${totalCalls}</span>`
            : '';

          const stdSummary = Object.entries(item.standard).map(([c, v]) => fmtMoney(c, v)).join(' + ') || '未知';
          const actSummary = Object.entries(item.actual).map(([c, v]) => fmtMoney(c, v)).join(' + ') || '未知';

          return `
            <div class="cs-bar-row ${expanded ? 'is-expanded' : ''}">
              <button type="button" data-dlg-row="${rowKey}" class="cs-bar-btn">
                <div class="cs-bar-meta">
                  <div class="cs-bar-left">
                    ${branchPrefix}${roleBadge}
                    <span class="cs-bar-name">${item.name}</span>
                    <span class="cs-bar-tag">${item.tag}</span>
                  </div>
                  <div class="cs-bar-right tabular">
                    ${geekInline}
                    <span class="cs-bar-share">${sharePct}%</span>
                    <span class="cs-bar-val">${fmtMoney(cur, val)}</span>
                  </div>
                </div>
                <div class="cs-track">
                  <div class="cs-fill ${item.isRoot ? 'is-primary' : ''}" style="width:${widthPct}%"></div>
                </div>
              </button>
              ${
                expanded
                  ? `
                <div class="cs-row-expand tabular">
                  <div class="cs-row-expand-item"><span>标准费用</span><strong>${stdSummary}</strong></div>
                  <div class="cs-row-expand-item"><span>实际费用</span><strong>${actSummary}</strong></div>
                  <div class="cs-row-expand-item"><span>API 尝试</span><span>${cov.apiK}/${cov.apiT} 已计价</span></div>
                  <div class="cs-row-expand-item"><span>ACP 提示</span><span>${cov.acpK}/${cov.acpT} 已计价</span></div>
                </div>
              `
                  : ''
              }
            </div>
          `;
        })
        .join('');

      return `
        <div>
          ${
            currencies.length > 1
              ? `<div class="cs-cur-head"><strong>${cur}</strong><span class="cs-cur-sum tabular">${fmtMoney(cur, sumVal)}</span></div>`
              : ''
          }
          <div class="cs-stack-sm" style="gap:2px;">${rowsHtml}</div>
        </div>
      `;
    })
    .join('<div style="border-top:1px solid var(--s-outline-var);"></div>');

  if (unpriced.length > 0) {
    html += `
      <div class="cs-unpriced-inline">
        <span>当前口径未计价 · ${unpriced.length} 项</span>
        <div class="cs-unpriced-pills">
          ${unpriced
            .map((u) => {
              const cov = dim === 'standard' ? u.stdCov : u.actCov;
              return `<span class="cs-unpriced-pill tabular">${u.name} · ${cov.apiT + cov.acpT}次</span>`;
            })
            .join('')}
        </div>
      </div>
    `;
  }

  barsEl.innerHTML = html || '<div style="padding:16px;text-align:center;font-size:12px;color:var(--s-outline);">暂无记录</div>';

  barsEl.querySelectorAll('[data-dlg-row]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const k = btn.dataset.dlgRow;
      state.dialogExpandedRow = state.dialogExpandedRow === k ? null : k;
      renderDialog();
    });
  });

  const tPanel = document.getElementById('panel-dialog-telemetry');
  tPanel.classList.toggle('hidden', !state.dialogTelemetryOpen);
  document.getElementById('icon-dialog-telemetry').classList.toggle('is-open', state.dialogTelemetryOpen);
  if (state.dialogTelemetryOpen) tPanel.innerHTML = renderTelemetryGrid(SESSION_DATA.totals);
}

// ============================================================================
// 03: STATISTICS PAGE (3 SEMANTIC TABS)
// ============================================================================
function renderStats() {
  document.querySelectorAll('.stats-main-tab').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.statsTab === state.statsTab);
  });

  document.getElementById('stats-pane-costs').classList.toggle('hidden', state.statsTab !== 'costs');
  document.getElementById('stats-pane-performance').classList.toggle('hidden', state.statsTab !== 'performance');
  document.getElementById('stats-pane-history').classList.toggle('hidden', state.statsTab !== 'history');

  if (state.statsTab === 'costs') renderStatsCostsPane();
  else if (state.statsTab === 'performance') renderStatsPerfPane();
  else renderStatsHistoryPane();
}

function renderStatsCostsPane() {
  const pData = STATS_BY_PERIOD[state.statsPeriod];
  const scale = pData.scale;

  document.querySelectorAll('.st-period').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.period === state.statsPeriod);
  });
  document.querySelectorAll('.st-group').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.group === state.statsGroup);
  });

  renderDualKpi('stats-kpi-grid', pData.totals, state.statsDim, (dim) => {
    state.statsDim = dim;
    state.statsExpandedRow = null;
    renderStats();
  });

  const diagEl = document.getElementById('panel-stats-telemetry');
  diagEl.classList.toggle('hidden', !state.statsTelemetryOpen);
  document.getElementById('icon-stats-telemetry').classList.toggle('is-open', state.statsTelemetryOpen);
  if (state.statsTelemetryOpen) diagEl.innerHTML = renderTelemetryGrid(pData.totals);

  const chartEl = document.getElementById('stats-chart-area');
  const unpricedEl = document.getElementById('stats-unpriced-area');
  const footerEl = document.getElementById('stats-footer');

  if (state.statsGroup === 'day') {
    unpricedEl.innerHTML = '';
    const currencies = state.statsDim === 'standard' ? ['USD', 'CNY'] : ['CNY'];
    chartEl.innerHTML = currencies
      .map((cur) => {
        const vals = STATS_DAILY_7D.map((d) => ({ day: d.day, val: +(d[cur] * scale).toFixed(2) }));
        const maxV = Math.max(...vals.map((v) => v.val), 0.01);
        const sumV = vals.reduce((s, v) => s + v.val, 0);
        return `
          <div class="cs-stack-sm" style="gap:8px;">
            <div class="cs-cur-head" style="border-bottom:none;padding:0;">
              <strong>${cur}</strong>
              <span class="cs-cur-sum tabular">${fmtMoney(cur, sumV)}</span>
            </div>
            <div class="cs-daily-box">
              <div class="cs-daily-grid">
                ${vals
                  .map((v) => {
                    const hPct = Math.max(8, Math.round((v.val / maxV) * 100));
                    return `
                      <div class="cs-daily-col">
                        <div class="cs-daily-tip tabular">${v.day} · ${fmtMoney(cur, v.val)}</div>
                        <span class="cs-daily-val tabular">${fmtMoney(cur, v.val)}</span>
                        <div class="cs-daily-bar-wrap">
                          <div class="cs-daily-bar ${cur === 'USD' ? '' : 'is-accent'}" style="height:${hPct}%"></div>
                        </div>
                        <span class="cs-daily-day tabular">${v.day}</span>
                      </div>
                    `;
                  })
                  .join('')}
              </div>
            </div>
          </div>
        `;
      })
      .join('');
    footerEl.innerHTML = `<span>第 1–${STATS_DAILY_7D.length} 天 / 共 ${STATS_DAILY_7D.length} 天</span><span>1 / 1</span>`;
    return;
  }

  const rawItems = state.statsGroup === 'model' ? STATS_MODELS_7D : STATS_OTHER_GROUPS[state.statsGroup];
  const byCurrency = {};
  const unpriced = [];

  for (const item of rawItems) {
    const map = state.statsDim === 'standard' ? item.std : item.act;
    const entries = Object.entries(map);
    if (entries.length === 0) unpriced.push(item);
    else {
      for (const [cur, baseVal] of entries) {
        (byCurrency[cur] ||= []).push({ item, cur, val: +(baseVal * scale).toFixed(2) });
      }
    }
  }

  const currencies = Object.keys(byCurrency).sort((a, b) => (a === 'USD' ? -1 : b === 'USD' ? 1 : a.localeCompare(b)));
  const pricedCount = currencies.reduce((s, c) => s + byCurrency[c].length, 0);

  chartEl.innerHTML = currencies
    .map((cur) => {
      const list = byCurrency[cur].sort((a, b) => b.val - a.val);
      const maxVal = Math.max(...list.map((x) => x.val), 0.0001);
      const sumVal = list.reduce((s, x) => s + x.val, 0);

      return `
        <div>
          <div class="cs-cur-head">
            <strong>${cur}</strong>
            <span class="cs-cur-sum tabular">${fmtMoney(cur, sumVal)}</span>
          </div>
          <div class="cs-stack-sm" style="gap:4px;">
            ${list
              .map(({ item, val }) => {
                const wPct = Math.max(3, Math.round((val / maxVal) * 100));
                const share = Math.round((val / sumVal) * 100);
                const k = Math.round((state.statsDim === 'standard' ? item.stdK : item.actK) * scale);
                const t = Math.round((state.statsDim === 'standard' ? item.stdT : item.actT) * scale);
                const rowKey = `${cur}:${item.id}`;
                const expanded = state.statsExpandedRow === rowKey;

                return `
                  <div class="cs-bar-row ${expanded ? 'is-expanded' : ''}">
                    <button type="button" data-st-row="${rowKey}" class="cs-bar-btn">
                      <div class="cs-bar-meta">
                        <div class="cs-bar-left">
                          <span class="cs-bar-name">${item.name}</span>
                          ${item.badge ? `<span class="cs-tag">${item.badge}</span>` : ''}
                        </div>
                        <div class="cs-bar-right tabular">
                          ${state.statsGeekRows ? `<span class="cs-tag">${k.toLocaleString()}/${t.toLocaleString()}</span>` : ''}
                          <span class="cs-bar-share">${share}%</span>
                          <span class="cs-bar-val">${fmtMoney(cur, val)}</span>
                        </div>
                      </div>
                      <div class="cs-track">
                        <div class="cs-fill ${cur === 'USD' ? 'is-primary' : ''}" style="width:${wPct}%"></div>
                      </div>
                    </button>
                    ${
                      expanded
                        ? `
                      <div class="cs-row-expand tabular" style="display:flex;justify-content:space-between;flex-wrap:wrap;">
                        <span>${item.kind} 计价覆盖：<strong>${k.toLocaleString()} / ${t.toLocaleString()}</strong> (${fmtPct(k, t)})</span>
                        <span>估算</span>
                      </div>
                    `
                        : ''
                    }
                  </div>
                `;
              })
              .join('')}
          </div>
        </div>
      `;
    })
    .join('');

  chartEl.querySelectorAll('[data-st-row]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const k = btn.dataset.stRow;
      state.statsExpandedRow = state.statsExpandedRow === k ? null : k;
      renderStats();
    });
  });

  if (unpriced.length > 0) {
    const totalUnpricedCalls = unpriced.reduce(
      (s, x) => s + Math.round((state.statsDim === 'standard' ? x.stdT : x.actT) * scale),
      0
    );
    unpricedEl.innerHTML = `
      <div class="cs-drawer">
        <button id="btn-toggle-unpriced" type="button" class="cs-drawer-btn">
          <span class="cs-drawer-left tabular">
            <span class="cs-drawer-title">未计价</span>
            <span class="cs-tag">${unpriced.length} 项</span>
            <span>${totalUnpricedCalls.toLocaleString()} 次调用</span>
          </span>
          <svg class="cs-icon-sm cs-chevron ${state.statsUnpricedOpen ? 'is-open' : ''}" viewBox="0 0 20 20" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M5.23 7.21a.75.75 0 011.06.02L10 11.168l3.71-3.938a.75.75 0 111.08 1.04l-4.25 4.5a.75.75 0 01-1.08 0l-4.25-4.5a.75.75 0 01.02-1.06z" clip-rule="evenodd"/></svg>
        </button>
        ${
          state.statsUnpricedOpen
            ? `
          <div class="cs-unpriced-grid">
            ${unpriced
              .map((u) => {
                const calls = Math.round((state.statsDim === 'standard' ? u.stdT : u.actT) * scale);
                return `
                  <div class="cs-unpriced-item">
                    <span class="cs-bar-name">${u.name}</span>
                    <span class="tabular" style="color:var(--s-on-surface-var);flex-shrink:0;">${u.kind} 0/${calls.toLocaleString()}</span>
                  </div>
                `;
              })
              .join('')}
          </div>
        `
            : ''
        }
      </div>
    `;
    document.getElementById('btn-toggle-unpriced').addEventListener('click', () => {
      state.statsUnpricedOpen = !state.statsUnpricedOpen;
      renderStats();
    });
  } else {
    unpricedEl.innerHTML = '';
  }

  footerEl.innerHTML = `<span>已计价 ${pricedCount} 项 · 未计价 ${unpriced.length} 项</span><span>1 / 1</span>`;
}

function renderStatsPerfPane() {
  document.getElementById('perf-kpi-strip').innerHTML = [
    { label: '已统计模型', val: '11' },
    { label: '累计样本', val: '16,037' },
    { label: '总输出词元', val: '6.42M' },
    { label: '平均吞吐', val: '88.4 tok/s' },
  ]
    .map(
      (m) => `
      <div class="cs-perf-kpi">
        <div class="cs-perf-kpi-label">${m.label}</div>
        <div class="cs-perf-kpi-val tabular">${m.val}</div>
      </div>
    `
    )
    .join('');

  const wrap = document.getElementById('perf-table-wrap');
  const maxTps = Math.max(...PERF_SUMMARIES.map((m) => m.tps));

  wrap.innerHTML = `
    <div class="cs-table-scroll">
      <table class="cs-table">
        <thead>
          <tr>
            <th>模型 / 账号</th>
            <th>吞吐速度</th>
            <th class="cs-text-right">样本</th>
            <th class="cs-text-right">输出词元</th>
            <th class="cs-text-right">平均首字</th>
            <th class="cs-text-right">平均耗时</th>
            <th class="cs-text-right">明细</th>
          </tr>
        </thead>
        <tbody class="tabular">
          ${PERF_SUMMARIES.map((row) => {
            const expanded = state.perfExpandedModel === row.modelId && row.efforts.length > 0;
            const wPct = Math.round((row.tps / maxTps) * 100);
            return `
              <tr class="cs-clickable" data-perf-row="${row.modelId}" style="cursor:pointer;">
                <td>
                  <div style="display:flex;align-items:center;gap:6px;">
                    ${
                      row.efforts.length > 0
                        ? `<svg class="cs-icon-sm" style="transform:${expanded ? 'rotate(90deg)' : 'none'}" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M7.21 14.77a.75.75 0 01.02-1.06L11.168 10 7.23 6.29a.75.75 0 111.04-1.08l4.5 4.25a.75.75 0 010 1.08l-4.5 4.25a.75.75 0 01-1.06-.02z" clip-rule="evenodd"/></svg>`
                        : '<span style="width:14px;display:inline-block;"></span>'
                    }
                    <div>
                      <div style="font-weight:500;">${row.modelId}</div>
                      <div style="color:var(--s-outline);">${row.account}</div>
                    </div>
                  </div>
                </td>
                <td>
                  <div class="cs-tps-cell">
                    <span style="font-weight:600;min-width:74px;">${row.tps.toFixed(1)} tok/s</span>
                    <div class="cs-tps-track"><div class="cs-tps-fill" style="width:${wPct}%"></div></div>
                  </div>
                </td>
                <td class="cs-text-right">${row.samples.toLocaleString()}</td>
                <td class="cs-text-right">${row.outTokens}</td>
                <td class="cs-text-right">${row.ttft}</td>
                <td class="cs-text-right">${row.avgResp}</td>
                <td class="cs-text-right">
                  <button type="button" data-jump-hist="${row.modelId}" class="cs-jump-btn">记录</button>
                </td>
              </tr>
              ${
                expanded
                  ? row.efforts
                      .map(
                        (ef) => `
                    <tr class="cs-subrow">
                      <td style="padding-left:34px;">
                        <span class="cs-branch">↳</span>
                        <span class="cs-tag">${ef.effort}</span>
                        <span style="margin-left:4px;color:var(--s-outline);">${ef.tier}</span>
                      </td>
                      <td>${ef.tps.toFixed(1)} tok/s</td>
                      <td class="cs-text-right">${ef.samples.toLocaleString()}</td>
                      <td class="cs-text-right">${ef.outTokens}</td>
                      <td class="cs-text-right">${ef.ttft}</td>
                      <td class="cs-text-right">${ef.avgResp}</td>
                      <td></td>
                    </tr>
                  `
                      )
                      .join('')
                  : ''
              }
            `;
          }).join('')}
        </tbody>
      </table>
    </div>
  `;

  wrap.querySelectorAll('[data-perf-row]').forEach((tr) => {
    tr.addEventListener('click', (e) => {
      if (e.target.closest('[data-jump-hist]')) return;
      const id = tr.dataset.perfRow;
      state.perfExpandedModel = state.perfExpandedModel === id ? null : id;
      renderStatsPerfPane();
    });
  });

  wrap.querySelectorAll('[data-jump-hist]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.histModelFilter = btn.dataset.jumpHist;
      state.statsTab = 'history';
      renderStats();
    });
  });

  document.getElementById('stats-footer').innerHTML = `<span>第 1–${PERF_SUMMARIES.length} 条 / 共 11 条</span><span>1 / 1</span>`;
}

function renderStatsHistoryPane() {
  const models = [...new Set(HISTORY_SAMPLES.map((s) => s.model))];
  const filtered = HISTORY_SAMPLES.filter((s) => {
    if (state.histModelFilter && s.model !== state.histModelFilter) return false;
    if (state.histMismatchesOnly && !s.mismatch) return false;
    return true;
  });

  const toolbar = document.getElementById('hist-toolbar');
  toolbar.innerHTML = `
    <div class="cs-inline-tools">
      <select id="sel-hist-model" class="cs-hist-select">
        <option value="">全部模型</option>
        ${models.map((m) => `<option value="${m}" ${state.histModelFilter === m ? 'selected' : ''}>${m}</option>`).join('')}
      </select>
      <label class="cs-check-label cs-hist-pill">
        <input id="chk-hist-mismatch" type="checkbox" ${state.histMismatchesOnly ? 'checked' : ''} />
        <span>仅看不一致</span>
      </label>
      ${
        state.histModelFilter
          ? '<button id="btn-clear-hist-filter" type="button" class="cs-tonal-btn">清除筛选 ×</button>'
          : ''
      }
    </div>
    <span class="tabular" style="font-size:12px;color:var(--s-on-surface-var);">匹配 ${filtered.length} 条记录</span>
  `;

  document.getElementById('sel-hist-model').addEventListener('change', (e) => {
    state.histModelFilter = e.target.value;
    renderStatsHistoryPane();
  });
  document.getElementById('chk-hist-mismatch').addEventListener('change', (e) => {
    state.histMismatchesOnly = e.target.checked;
    renderStatsHistoryPane();
  });
  const clr = document.getElementById('btn-clear-hist-filter');
  if (clr) {
    clr.addEventListener('click', () => {
      state.histModelFilter = '';
      renderStatsHistoryPane();
    });
  }

  const wrap = document.getElementById('hist-table-wrap');
  wrap.innerHTML =
    filtered.length === 0
      ? '<div style="padding:36px;text-align:center;font-size:12px;color:var(--s-outline);">当前筛选条件下无调用记录</div>'
      : `
        <div class="cs-table-scroll">
          <table class="cs-table">
            <thead>
              <tr>
                <th>完成时间</th>
                <th>模型</th>
                <th>来源</th>
                <th>强度</th>
                <th class="cs-text-right">输出</th>
                <th class="cs-text-right">TTFT</th>
                <th class="cs-text-right">总耗时</th>
                <th class="cs-text-right">速度</th>
              </tr>
            </thead>
            <tbody class="tabular">
              ${filtered
                .map(
                  (s) => `
                <tr class="cs-clickable">
                  <td style="color:var(--s-on-surface-var);white-space:nowrap;">${s.time}</td>
                  <td>
                    <div style="display:flex;align-items:center;gap:6px;">
                      <span style="font-weight:500;">${s.model}</span>
                      ${s.mismatch ? '<span class="cs-tag cs-tag-warn">不一致</span>' : ''}
                    </div>
                    ${
                      s.actualModel
                        ? `<div style="color:var(--s-warning);margin-top:2px;">↳ ${s.actualModel}</div>`
                        : `<div style="color:var(--s-outline);">${s.account}</div>`
                    }
                  </td>
                  <td style="color:var(--s-on-surface-var);">${s.source}</td>
                  <td style="color:var(--s-on-surface-var);">${s.effort}</td>
                  <td class="cs-text-right">${s.tokens}</td>
                  <td class="cs-text-right">${s.ttft}</td>
                  <td class="cs-text-right">${s.total}</td>
                  <td class="cs-text-right" style="font-weight:500;white-space:nowrap;">${s.speed}</td>
                </tr>
              `
                )
                .join('')}
            </tbody>
          </table>
        </div>
      `;

  document.getElementById('stats-footer').innerHTML = `<span>第 1–${filtered.length} 条 / 共 ${filtered.length} 条</span><span>1 / 1</span>`;
}

// ============================================================================
// 04: ACCOUNTS ZERO-LAYOUT-SHIFT REFRESH
// ============================================================================
function renderQuotaBlock(q) {
  return `
    <div>
      <div class="cs-quota-head">
        <span style="color:var(--s-on-surface-var);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${q.label}</span>
        <span class="tabular" style="font-weight:600;flex-shrink:0;color:${q.warn ? 'var(--s-error)' : 'var(--s-on-surface)'};">${q.pctText}</span>
      </div>
      <div class="cs-quota-track">
        <div class="cs-quota-fill ${q.warn ? 'is-warn' : ''}" style="width:${q.pct}%"></div>
      </div>
      ${q.reset ? `<div class="cs-quota-reset tabular">${q.reset}</div>` : ''}
    </div>
  `;
}

function renderAccounts() {
  const isNew = state.accMode === 'new';
  const anyRefreshing = state.accLoadingIds.size > 0;

  document.querySelectorAll('.acc-mode-btn').forEach((btn) => {
    btn.classList.toggle('is-active', btn.dataset.accMode === state.accMode);
  });

  document.getElementById('icon-acc-spin').classList.toggle('is-spinning', anyRefreshing);
  document.getElementById('acc-old-page-bar').classList.toggle('hidden', isNew || !anyRefreshing);

  const listEl = document.getElementById('acc-cards-list');
  listEl.innerHTML = ACCOUNT_CARDS.map((card) => {
    const isLoading = state.accLoadingIds.has(card.id);

    let usageInner = '';
    if (card.type === 'balance') {
      usageInner = `
        ${card.health ? `<div style="font-size:12px;font-weight:500;color:var(--s-success);margin-bottom:6px;">${card.health}</div>` : ''}
        <div class="cs-bal-grid tabular">
          ${card.metrics
            .map(
              (m) => `
            <div>
              <div style="font-size:12px;color:var(--s-on-surface-var);">${m.label}</div>
              <div style="font-weight:600;margin-top:2px;font-size:${m.primary ? '16px' : '14px'};">${m.value}</div>
            </div>
          `
            )
            .join('')}
        </div>
      `;
    } else if (card.type === 'quotas') {
      usageInner = `
        ${card.alert ? `<div style="font-size:12px;font-weight:500;color:var(--s-error);margin-bottom:8px;">${card.alert}</div>` : ''}
        <div class="cs-quota-grid-3">${card.quotas.map(renderQuotaBlock).join('')}</div>
      `;
    } else if (card.type === 'groups') {
      usageInner = `
        <div class="cs-stack-sm" style="gap:12px;">
          ${card.groups
            .map(
              (g) => `
            <div class="cs-stack-sm" style="gap:6px;">
              <div style="font-size:12px;font-weight:500;">${g.title}</div>
              <div class="cs-quota-grid-2">${g.quotas.map(renderQuotaBlock).join('')}</div>
            </div>
          `
            )
            .join('')}
        </div>
      `;
    } else {
      usageInner = `<div style="font-size:12px;color:var(--s-on-surface-var);">${card.text}</div>`;
    }

    const oldTopFlowBar = !isNew && isLoading
      ? '<div class="indeterminate-track cs-flow-bar"><div class="indeterminate-bar"></div></div>'
      : '';
    const oldBottomLabel = !isNew && isLoading
      ? '<div class="cs-old-bottom-text">正在刷新用量...</div>'
      : '';
    const newTopOverlayBar = isNew && isLoading
      ? '<div class="indeterminate-track cs-overlay-bar"><div class="indeterminate-bar"></div></div>'
      : '';

    return `
      <div id="acc-card-${card.id}" class="cs-acc-card">
        <div class="cs-acc-top">
          <div class="cs-acc-id">
            <span class="cs-acc-avatar">${card.name.slice(0, 2).toUpperCase()}</span>
            <div style="min-width:0;">
              <div class="cs-acc-name-row">
                <span class="cs-acc-name">${card.name}</span>
                ${card.isDefault ? '<span class="cs-tag" style="background:var(--s-surface-high);color:var(--s-on-surface);">默认</span>' : ''}
              </div>
              <div class="cs-acc-sub">${card.sub}</div>
            </div>
          </div>

          <div class="cs-acc-right">
            <span class="cs-status-pill" style="${card.badgeBg ? `background:${card.badgeBg}` : ''}">
              <span class="cs-dot-muted" style="background:${card.badgeDot};"></span>
              <span>${card.badge}</span>
            </span>
            <span style="color:var(--s-on-surface-var);padding:0 4px;">•••</span>
          </div>
        </div>

        <div class="cs-usage-box">
          ${newTopOverlayBar}
          ${oldTopFlowBar}
          <div class="cs-usage-inner ${isNew && isLoading ? 'is-dim' : ''}">
            ${usageInner}
          </div>
          ${oldBottomLabel}
        </div>
      </div>
    `;
  }).join('');

  document.getElementById('acc-diag-mode').textContent = isNew
    ? '新方案（内顶边 2px 叠层 + 降透明度）'
    : '旧方案（流式插入进度条 + 底部提示行）';
  document.getElementById('acc-diag-active').textContent = `${state.accLoadingIds.size} / 4`;

  requestAnimationFrame(() => {
    const lastCard = document.getElementById('acc-card-acc-agy');
    if (!lastCard) return;
    const top = lastCard.offsetTop;
    if (state.accBaselineTop === null) state.accBaselineTop = top;
    const delta = Math.abs(top - state.accBaselineTop);
    if (delta > state.accMaxShift) state.accMaxShift = delta;
    const shiftEl = document.getElementById('acc-diag-shift');
    shiftEl.textContent = `${state.accMaxShift}px`;
    shiftEl.className = state.accMaxShift > 0 ? 'cs-err' : 'cs-ok';
  });
}

function triggerAccountsRefresh() {
  state.accTimers.forEach((t) => clearTimeout(t));
  state.accTimers = [];
  state.accMaxShift = 0;

  const lastCard = document.getElementById('acc-card-acc-agy');
  state.accBaselineTop = lastCard ? lastCard.offsetTop : null;

  const targets = ACCOUNT_CARDS.filter((c) => c.canRefresh);
  state.accLoadingIds = new Set(targets.map((c) => c.id));
  renderAccounts();

  targets.forEach((c) => {
    const t = setTimeout(() => {
      state.accLoadingIds.delete(c.id);
      renderAccounts();
    }, c.delayMs);
    state.accTimers.push(t);
  });
}

// ============================================================================
// EVENT BINDINGS
// ============================================================================
document.querySelectorAll('#view-tabs .cs-seg-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.view = btn.dataset.view;
    renderChrome();
    if (state.view === 'all' || state.view === 'accounts') renderAccounts();
  });
});

document.querySelectorAll('.cs-width-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.width = btn.dataset.width;
    renderChrome();
    renderHeader();
    state.accBaselineTop = null;
    state.accMaxShift = 0;
    renderAccounts();
  });
});

document.getElementById('sel-header-scenario').addEventListener('change', (e) => {
  stopSim();
  state.headerScenario = e.target.value;
  state.simValues = null;
  renderHeader();
});

function stopSim() {
  if (state.simTimer) {
    clearInterval(state.simTimer);
    state.simTimer = null;
    document.getElementById('btn-sim-tick').textContent = '▶ 模拟实时增长';
  }
}

document.getElementById('btn-sim-tick').addEventListener('click', () => {
  if (state.simTimer) {
    stopSim();
    state.simValues = null;
    renderHeader();
    return;
  }
  if (state.headerScenario === 'unknown') {
    state.headerScenario = 'dual-small';
    document.getElementById('sel-header-scenario').value = 'dual-small';
  }
  const base = HEADER_SCENARIOS[state.headerScenario];
  state.simValues = base.currencies.map((c) => ({ ...c }));
  document.getElementById('btn-sim-tick').textContent = '⏹ 停止模拟';
  state.simTimer = setInterval(() => {
    state.simValues = state.simValues.map((c, idx) => ({
      ...c,
      val: +(c.val + (idx === 0 ? 0.17 : 0.09)).toFixed(2),
    }));
    renderHeader();
  }, 420);
});

document.getElementById('header-cost-btn').addEventListener('click', () => {
  if (state.view === 'header') {
    state.view = 'dialog';
    renderChrome();
  } else {
    document.getElementById('sec-dialog').scrollIntoView({ behavior: 'smooth', block: 'start' });
  }
});

document.querySelectorAll('.dlg-tab').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.dialogGroup = btn.dataset.group;
    state.dialogExpandedRow = null;
    renderDialog();
  });
});

document.getElementById('chk-dialog-geek').addEventListener('change', (e) => {
  state.dialogGeekRows = e.target.checked;
  renderDialog();
});

document.getElementById('btn-dialog-telemetry').addEventListener('click', () => {
  state.dialogTelemetryOpen = !state.dialogTelemetryOpen;
  renderDialog();
});

document.querySelectorAll('.stats-main-tab').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.statsTab = btn.dataset.statsTab;
    renderStats();
  });
});

document.querySelectorAll('.st-period').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.statsPeriod = btn.dataset.period;
    state.statsExpandedRow = null;
    renderStats();
  });
});

document.querySelectorAll('.st-group').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.statsGroup = btn.dataset.group;
    state.statsExpandedRow = null;
    state.statsUnpricedOpen = false;
    renderStats();
  });
});

document.getElementById('chk-stats-geek').addEventListener('change', (e) => {
  state.statsGeekRows = e.target.checked;
  renderStats();
});

document.getElementById('btn-stats-telemetry').addEventListener('click', () => {
  state.statsTelemetryOpen = !state.statsTelemetryOpen;
  renderStats();
});

document.getElementById('btn-acc-refresh').addEventListener('click', triggerAccountsRefresh);
document.getElementById('btn-acc-inner-refresh').addEventListener('click', triggerAccountsRefresh);

document.querySelectorAll('.acc-mode-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.accMode = btn.dataset.accMode;
    state.accBaselineTop = null;
    state.accMaxShift = 0;
    renderAccounts();
  });
});

// Initial render
renderChrome();
renderHeader();
renderDialog();
renderStats();
renderAccounts();
