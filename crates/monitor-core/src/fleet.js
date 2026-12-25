'use strict';
const $ = (selector) => document.querySelector(selector);
function el(tag, text, cls) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (cls) node.className = cls;
  return node;
}
const shapes = {
  grid: 'M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z',
  pulse: 'M2 12h5l3-9 4 18 3-9h5',
  refresh: 'M20 10a8 8 0 1 0-1 7 M20 4v6h-6',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6',
  next: 'M9 6l6 6-6 6',
  prev: 'M15 6l-6 6 6 6',
  close: 'M6 6l12 12M6 18 18 6',
  nodes:
    'M4 3h16a1 1 0 0 1 1 1v6H3V4a1 1 0 0 1 1-1z M3 14h18v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z M7 6.5h1 M7 17.5h1',
  ok: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0 M8 12l3 3 5-6',
  down: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0 M8 12h8',
  warn: 'M10.4 4a1.8 1.8 0 0 1 3.2 0l8.1 14a1.8 1.8 0 0 1-1.6 2.7H3.9A1.8 1.8 0 0 1 2.3 18z M12 9v4m0 3v.2',
  user: 'M16 8a4 4 0 1 1-8 0 4 4 0 1 1 8 0 M4 21a8 7 0 0 1 16 0',
};
function svg(tag, attrs) {
  const item = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [key, value] of Object.entries(attrs)) item.setAttribute(key, value);
  return item;
}
function icon(name, size = 17, cls) {
  const box = el('i', null, cls);
  const image = svg('svg', {
    viewBox: '0 0 24 24',
    width: size,
    height: size,
    fill: 'none',
    stroke: 'currentColor',
    'stroke-width': 1.8,
    'stroke-linecap': 'round',
    'stroke-linejoin': 'round',
    'aria-hidden': true,
  });
  image.append(svg('path', { d: shapes[name] }));
  box.append(image);
  return box;
}
document.querySelectorAll('[data-icon]').forEach((i) => i.replaceWith(icon(i.dataset.icon)));
function button(text, action, cls = 'link') {
  const b = el('button', text, cls);
  b.type = 'button';
  b.onclick = action;
  return b;
}
const collectionIssue = c => c?.unavailable ? '采集不可用' : c?.stale ? '采样已过期' : '';
const online = (n) => n.state === 'online';
const risk = (n) => online(n) && (n.needs_attention ?? !!(n.warning || n.critical || n.fatal || n.services_pending || n.ready === false));
const memory = (n) =>
  n.memory_total_bytes && n.memory_used_bytes != null
    ? (100 * n.memory_used_bytes) / n.memory_total_bytes
    : null;
const pct = (n) => (n == null ? '—' : n.toFixed(1) + '%');
const stamp = (t) => (t ? t.secs_since_epoch * 1000 + t.nanos_since_epoch / 1e6 : 0);
const date = (t) => (t ? new Date(stamp(t)).toLocaleString('zh-CN', { hour12: false }) : '—');
function ago(t) {
  if (!t) return '—';
  const age = (Date.now() - stamp(t)) / 1000;
  if (age < 0) return date(t);
  if (age < 10) return '刚刚';
  const [d, unit] =
    age < 60 ? [1, '秒'] : age < 3600 ? [60, '分钟'] : age < 86400 ? [3600, '小时'] : [86400, '天'];
  return Math.floor(age / d) + unit + '前';
}
function bytes(n) {
  if (n == null) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let index = 0;
  while (n >= 1024 && index < units.length - 1) {
    n /= 1024;
    index++;
  }
  return n.toFixed(index ? 1 : 0) + ' ' + units[index];
}
const errors = {
  tls_error: 'TLS 握手失败，核对证书、信任链和主机名',
  unreachable: '连接失败',
  unauthorized: '认证失败',
  unsupported: '不支持此接口',
  invalid_report: '报告格式异常',
  incomplete: '响应不完整',
  http_error: '请求异常',
  oversized: '报告过大',
  heartbeat_timeout: '心跳超时',
};
const roles = { viewer: '只读', operator: '操作员', admin: '管理员' };
let token = '',
  session,
  nodes = [],
  events = [],
  logMode = false,
  page = 0,
  eventPage = 0,
  pageNode = '',
  current = '',
  view = 'summary';
let details,
  samples,
  timer,
  busy = null,
  generation = 0;
const chosen = new Set();
async function api(path, body) {
  const headers = token ? { Authorization: 'Bearer ' + token } : {};
  const options = { headers, cache: 'no-store', redirect: 'error' };
  if (body) {
    headers['Content-Type'] = 'application/json';
    Object.assign(options, { method: 'POST', body: JSON.stringify(body) });
  } else options.signal = AbortSignal.timeout(10000);
  const resp = await fetch('/v1/' + path, options);
  if (!resp.ok) throw Object.assign(Error(resp.status), { code: resp.status });
  return resp.json();
}
function empty(kind, title, hint) {
  const box = el('div', null, 'empty');
  box.append(icon(kind, 26), el('b', title), el('small', hint));
  return box;
}
function switchMode(log) {
  logMode = log;
  $('#app').classList.toggle('log', log);
  for (const id of ['overview', 'log'])
    $('#' + id).setAttribute('aria-pressed', String((id === 'log') === log));
  $('h1').textContent = log ? '事件记录' : '节点总览';
  document.title = $('h1').textContent + ' · Service Watch';
  $('#activity h2').textContent = log ? '状态变化' : '最近事件';
  $('#eventFilter').hidden = !log;
  $('#state').hidden = log;
  filterChanged();
}
function reset() {
  for (const id of ['group', 'state', 'search', 'eventFilter']) $('#' + id).value = '';
  filterChanged();
}
function filterChanged() {
  page = eventPage = 0;
  chosen.clear();
  render();
}
function stateMatches(n, state) {
  return !state || (state === 'risk' ? risk(n) : state === n.state);
}
function stats(list) {
  const cards = [
    ['', '节点总数', 'nodes'],
    ['online', '在线节点', 'ok'],
    ['offline', '离线节点', 'down'],
    ['risk', '在线异常', 'warn'],
  ];
  $('#stats').replaceChildren(
    ...cards.map(([state, label, shape]) => {
      const card = button(
        label,
        () => {
          $('#state').value = $('#state').value === state ? '' : state;
          filterChanged();
        },
        '',
      );
      card.append(icon(shape, 23), el('strong', list.filter((n) => stateMatches(n, state)).length));
      card.setAttribute('aria-pressed', String(!!state && $('#state').value === state));
      if (state === 'risk') card.title = '在线节点中存在警告、严重检查、Fatal 锁定或尚未就绪';
      return card;
    }),
  );
}
function metric(n, label, color) {
  const value = el('span', pct(n), 'metric');
  value.dataset.label = label;
  if (n != null) {
    const track = el('span', null, 'track'),
      fill = el('span');
    fill.style.width = Math.min(100, Math.max(0, n)) + '%';
    fill.style.background = n >= 90 ? '#d7594e' : n >= 75 ? '#d9942e' : color;
    track.append(fill);
    value.append(track);
  }
  return value;
}
function batchStatus() {
  $('#batch').hidden = logMode || !session || session.role === 'viewer' || !nodes.some((n) => n.managed);
  $('#batch').disabled = !chosen.size;
  $('#batch').textContent = chosen.size ? '批量操作 · ' + chosen.size : '批量操作';
}
function row(n) {
  const line = el('div', null, 'line'),
    name = el('div', null, 'flex');
  if (session.role !== 'viewer' && n.managed) {
    const box = el('input');
    box.type = 'checkbox';
    box.checked = chosen.has(n.name);
    box.setAttribute('aria-label', '选择 ' + n.name);
    box.onchange = () => {
      if (box.checked && chosen.size >= 32) {
        box.checked = false;
        notice('每批最多选择 32 个节点。');
        return;
      }
      if (box.checked) chosen.add(n.name);
      else chosen.delete(n.name);
      batchStatus();
    };
    name.append(box);
  }
  const node = el('a', n.name, 'node');
  node.href = '/nodes/' + encodeURIComponent(n.name);
  node.onclick = navigate;
  node.append(
    el('small', [n.group || '未分组', n.push ? '推送' : n.agent_version].filter(Boolean).join(' · ')),
  );
  const ips = n.node_ips || [];
  const query = $('#search').value.trim().toLowerCase();
  const match = ips.find((ip) => ip.toLowerCase().includes(query)) || ips[0];
  const address = el('small', (n.state === 'offline' ? '上次 IP ' : 'IP ') +
    (match || '—') + (ips.length > 1 ? ' (+' + (ips.length - 1) + ')' : ''));
  address.title = ips.join(', ');
  node.append(address);
  name.append(node);
  const live = online(n),
    offline = n.state === 'offline';
  const state = el(
    'span',
    live ? '在线' : offline ? '离线' : '等待',
    'badge ' + (live ? 'good' : offline ? 'bad' : 'neutral'),
  );
  const health = el('span', null, 'health');
  if (!live) health.textContent = errors[n.error] || n.error || '等待采集';
  else if (risk(n)) {
    health.classList.add(n.critical || n.fatal ? 'critical' : 'pending');
    health.textContent = [
      collectionIssue(n.collection),
      n.memory_high_processes ? 'RSS 高位 ' + n.memory_high_processes : '',
      n.ready === false ? '未就绪' : '',
      n.warning ? '警告 ' + n.warning : '',
      n.critical ? '严重 ' + n.critical : '',
      n.fatal ? '锁定 ' + n.fatal : '',
      n.services_pending ? '待就绪 ' + n.services_pending : '',
    ]
      .filter(Boolean)
      .join(' · ');
  } else health.textContent = n.push ? '无严重告警' : '已就绪';
  if (live && n.unexpected_exits_total)
    health.append(el('small', '意外退出 ' + n.unexpected_exits_total + ' 次', 'muted'));
  const traffic = el('span', null, 'traffic');
  traffic.append(el('span','↓ ' + rate(live ? n.net_rx_bytes_per_sec : null)),
    el('span','↑ ' + rate(live ? n.net_tx_bytes_per_sec : null)));
  traffic.title = '所有有效接口的接收 / 发送速率';
  const last = el('span', ago(n.last_success), 'last muted');
  last.title = date(n.last_success);
  const arrow = button(null, () => showDetail(n.name));
  arrow.append(icon('next'));
  arrow.title = '快速预览 ' + n.name;
  arrow.setAttribute('aria-label', arrow.title);
  line.append(
    name,
    state,
    health,
    el('span', live ? (n.targets ?? '—') : '—', 'targets'),
    metric(live ? n.cpu_percent : null, 'CPU', '#159486'),
    metric(live ? memory(n) : null, '内存', '#658bd4'),
    metric(live ? n.disk_max_used_percent : null, '磁盘', '#a25d16'),
    traffic, last,
    arrow,
  );
  return line;
}
function eventProblem(e) {
  return e.error || e.memory_high_processes || collectionIssue(e.collection) || e.ready === false || e.warning || e.critical || e.fatal || e.services_pending || e.unexpected_exits || e.spawn_failures;
}
function eventRow(e) {
  const problem = eventProblem(e);
  const b = button(null, () => showDetail(e.node), 'event');
  const label = el('span', e.node);
  label.append(
    el(
      'small',
      e.error
        ? errors[e.error] || e.error
        : problem
          ? [collectionIssue(e.collection), e.memory_high_processes && 'RSS 高位 ' + e.memory_high_processes, e.ready === false && 'Agent 未就绪', e.warning && '警告 ' + e.warning,
             e.unexpected_exits && '新增意外退出 ' + e.unexpected_exits,
             e.spawn_failures && '新增启动失败 ' + e.spawn_failures,
             e.services_pending && '待就绪 ' + e.services_pending, e.critical && '严重 ' + e.critical,
             e.fatal && '锁定 ' + e.fatal].filter(Boolean).join(' · ')
          : '连接正常 · 无严重告警',
    ),
  );
  const time = el('time', logMode ? date(e.at) : ago(e.at));
  time.title = date(e.at);
  b.append(
    icon(e.error ? 'down' : problem ? 'warn' : 'ok', 16, e.error ? 'bad' : problem ? 'warn' : 'good'),
    label,
    time,
  );
  return b;
}
function paginate(selector, total, index, size, change) {
  const footer = $(selector),
    pages = Math.ceil(total / size);
  footer.hidden = pages <= 1;
  const page = Math.min(index, Math.max(0, pages - 1));
  if (!footer.hidden) {
    const prev = button(null, () => change(page - 1), ''),
      next = button(null, () => change(page + 1), '');
    prev.append(icon('prev'));
    next.append(icon('next'));
    prev.setAttribute('aria-label', '上一页');
    next.setAttribute('aria-label', '下一页');
    prev.disabled = !page;
    next.disabled = page + 1 === pages;
    footer.replaceChildren(
      el('span', '共 ' + total + ' 条'),
      prev,
      el('div', page + 1 + ' / ' + pages),
      next,
    );
  }
  return page;
}
function render() {
  if (!session || pageNode) return;
  const query = $('#search').value.trim().toLowerCase(),
    group = $('#group').value;
  const state = logMode ? '' : $('#state').value;
  const type = logMode ? $('#eventFilter').value : '';
  const base = nodes.filter(
    (n) => (!group || group === n.group) &&
      [n.name, n.group, ...(n.node_ips || [])].some((s) => s.toLowerCase().includes(query)),
  );
  const list = base.filter((n) => stateMatches(n, state));
  // Refresh can change an address or state without a filter input event.
  for (const name of chosen) if (!list.some((n) => n.managed && n.name === name)) chosen.delete(name);
  $('#clear').hidden = !(query || group || state || type);
  batchStatus();
  if (!logMode) {
    stats(base);
    const scores = {
      risk: (n) => (n.error ? 3 : risk(n) ? 2 : !online(n) ? 1 : 0),
      cpu: (n) => (online(n) ? (n.cpu_percent ?? -1) : -1),
      memory: (n) => (online(n) ? (memory(n) ?? -1) : -1),
      disk: n => online(n) ? n.disk_max_used_percent ?? -1 : -1,
      rx: n => online(n) ? n.net_rx_bytes_per_sec ?? -1 : -1,
      tx: n => online(n) ? n.net_tx_bytes_per_sec ?? -1 : -1,
      last: (n) => stamp(n.last_success),
      name: () => 0,
    };
    const score = scores[$('#sort').value];
    list.sort((a, b) => score(b) - score(a) || a.name.localeCompare(b.name, undefined, { numeric: true }));
    $('#count').textContent = list.length;
    page = paginate('#pages', list.length, page, 10, (i) => {
      page = i;
      render();
    });
    const rows = list.slice(page * 10, page * 10 + 10).map(row);
    if (!rows.length) {
      const blank = nodes.length
        ? empty('search', '没有匹配的节点', '试试其他名称、IP、分组或状态。')
        : empty('nodes', '尚未接入节点', '在 Server 配置中添加 [[nodes]] 并重启，或等待首次签名心跳。');
      if (nodes.length) blank.append(button('清除筛选', reset));
      rows.push(blank);
    }
    $('#rows').replaceChildren(...rows);
  }
  $('#focus-node').hidden = logMode || !list.length;
  const picker = $('#focus-picker'), selected = picker.value;
  if (logMode || !list.length) {
    focusRequest++;
    focusKey = '';
    $('#focus-grid').replaceChildren();
  } else {
    picker.replaceChildren(...list.map(n => new Option(n.name,n.name)));
    picker.value = list.find(n => n.name === selected)?.name ?? (list.find(online) || list[0]).name;
    if (!current) updateFocus();
  }
  const names = new Set(list.map((n) => n.name));
  const history = events
    .filter(
      (e) => names.has(e.node) && (!type || type === (eventProblem(e) ? 'bad' : 'good')),
    )
    .reverse();
  eventPage = paginate('#eventPages', logMode ? history.length : 0, eventPage, 20, (i) => {
    eventPage = i;
    render();
  });
  $('#events').replaceChildren(
    ...(history.length
      ? history.slice(eventPage * 20, eventPage * 20 + (logMode ? 20 : 8)).map(eventRow)
      : [empty('pulse', '暂无事件', '连接或告警计数变化时将在此显示。')]),
  );
}

function pair(label, value) {
  const line = el('div', null, 'pair');
  line.append(el('span', label), el('span', value ?? '—'));
  return line;
}
const rate = (v) => v == null ? '—' : bytes(v) + '/s';
const temperature = (v) => v == null ? '—' : v.toFixed(1) + ' °C';
const charts = resourceCharts(bytes,pct);
let focusRequest = 0, focusKey = '';
function updateFocus() {
  const picker = $('#focus-picker'), grid = $('#focus-grid'), info = $('#focus-time');
  const n = nodes.find(node => node.name === picker.value);
  if (!n || logMode) return;
  const limit = $('#focus-limit').value;
  const key = [n.name, stamp(n.last_success), n.state, limit].join('/');
  if (key === focusKey) return;
  const id = ++focusRequest;
  if (!focusKey.startsWith(n.name + '/')) {
    grid.replaceChildren();
    info.textContent = '正在读取最近的采样…';
  }
  focusKey = key;
  api('nodes/' + encodeURIComponent(n.name) + '/history?limit=' + limit).then(data => {
    if (id !== focusRequest) return;
    grid.replaceChildren();
    if (!data.length) { info.textContent = '等待首次采样'; focusKey = ''; return; }
    const gaps = markHistoryGaps(data, n.push ? null : n.diagnostics?.interval_secs);
    timeline(grid,data,[charts.cpu,charts.memory,charts.disk,charts.network]);
    info.textContent = (online(n) ? '' : '节点离线 · 历史数据 · ') + date(data[0].at) + ' — ' +
      date(data.at(-1).at) + ' · ' + data.length + ' 次采样' + (gaps ? ' · '+gaps+' 处断点' : '') + (grid.childElementCount ? '' : ' · 无有效资源读数');
  }).catch(err => {
    if (id !== focusRequest) return;
    focusKey = '';
    if (err.code === 401) requireLogin();
    else { grid.replaceChildren(); info.textContent = '历史暂不可用，刷新后重试'; }
  });
}
$('#focus-picker').onchange = $('#focus-limit').onchange = updateFocus;
$('#focus-more').onclick = () => showDetail($('#focus-picker').value, 'trends');
const recoveryLabels = {
  starting: '启动验证', running: '运行中', suspect: '待确认', recovering: '恢复中',
  forcekill: '强制停止', restarting: '重新拉起', crashloop: '反复退出或启动失败', fatal: '已锁定',
};
function recoveryLabel(t) {
  const s = t.service;
  if (t.recovery === 'fatal') return '已锁定 · 核查后 reset';
  if (s?.waiting_for_dependencies) return '等待依赖服务就绪';
  if (s?.stopping && t.recovery !== 'forcekill')
    return ({ manual: '手动重启', dependency: '依赖重启', recovery: '故障恢复' }[s.stopping] || '停止') + ' · 等待退出';
  return recoveryLabels[t.recovery] || t.recovery;
}
function exitSummary(exit) {
  const cause = exit.signal != null ? '信号 ' + exit.signal : exit.code != null ?
    '退出码 ' + exit.code + ' (0x' + (exit.code >>> 0).toString(16).padStart(8,'0').toUpperCase() + ')' : '服务停止';
  return [exit.identity && 'PID ' + exit.identity.pid, cause, exit.core_dumped && 'Core 标记',
    exit.fast_exit && '快速退出', '运行 ' + exit.uptime_ms + ' ms'].filter(Boolean).join(' · ');
}
function renderDetail() {
  $('#tabs')
    .querySelectorAll('button')
    .forEach((b) => b.setAttribute('aria-pressed', String(view === b.dataset.view)));
  $('#trend-tools').hidden = view !== 'trends';
  $('#target-tools').hidden = view !== 'targets' || !details?.overview;
  const panel = $('#content');
  panel.replaceChildren();
  if (!details) {
    panel.textContent = '正在获取节点快照…';
    return;
  }
  const d = details.overview,
    m = d?.metrics || details.pushed;
  const status = $(pageNode ? '#info' : '#context');
  const error = errors[details.error] || details.error;
  status.textContent = error || (details.last_success ? '最近成功' : '等待首次采集');
  if (details.last_success) status.append((error ? ' · 上次快照 ' : ' ') + date(details.last_success));
  if (view === 'raw') {
    panel.append(el('pre', JSON.stringify(details, null, 2)));
    return;
  }
  if (!m) {
    panel.append(empty('nodes', '暂无可用快照', '等待节点首次成功采集。'));
    return;
  }
  const high = t => t.memory?.some(p => p.high);
  const attention = t => high(t) || t.health !== 'ok' || (t.recovery && t.recovery !== 'running');
  const c = m.collection;
  if (collectionIssue(c) && view !== 'trends')
    panel.append(el('div', collectionIssue(c) + ' · 资源和进程数据仅代表上次采样', 'attention'));
  const targets = [...(d?.status.targets || [])].sort((a, b) => {
    const rank = (t) => t.recovery === 'fatal' || t.health === 'critical' ? 0 : t.health === 'warning' ? 1 : attention(t) ? 2 : 3;
    return rank(a) - rank(b);
  });
  if (view === 'summary') {
    const host = m.host || d;
    const vitals = el('div', null, 'vitals');
    for (const [label, value] of [
      ['CPU', pct(host?.cpu_percent)], ['内存', pct(host ? memory(host) : null)],
      ['磁盘最高占用', pct(host?.disk_max_used_percent)], ['服务存活', m.services_running + ' / ' + m.services_total],
    ]) {
      const card = el('div');
      card.append(el('small',label,'muted'),el('strong',value));
      vitals.append(card);
    }
    panel.append(vitals);
    const issues = targets.filter(attention);
    if (issues.length) {
      const box = el('div', null, 'attention');
      box.append(el('strong', '需关注的目标 · ' + issues.length));
      for (const t of issues.slice(0, 3))
        box.append(pair(t.name, [high(t) && 'RSS 高位', t.health === 'critical' ? '严重' : t.health === 'warning' ? '警告' : '',
          recoveryLabel(t), t.service?.spawn_error].filter(Boolean).join(' · ')));
      box.append(button('查看目标详情', () => {
        $('#target-query').value = '';
        $('#target-state').value = 'issues';
        changeView('targets');
      }));
      panel.append(box);
    }
    const summary = el('div', null, 'node-summary');
    const checks = el('div'), hostInfo = el('div');
    panel.append(summary);
    summary.append(checks);
    checks.append(
      el('h3', '监控状态'),
      pair('监控目标', m.targets_total),
      pair('RSS 高位进程', m.memory_high_processes),
      pair('服务存活', m.services_running + ' / ' + m.services_total),
      pair('待就绪 / 已锁定', (m.services_pending ?? '—') + ' / ' + m.fatal_targets),
      pair(
        '检查分布',
        '正常 ' + m.checks_ok + ' · 警告 ' + m.checks_warning + ' · 严重 ' + m.checks_critical,
      ),
      pair('意外退出 / 启动失败', (m.unexpected_exits_total ?? '—') + ' / ' + (m.spawn_failures_total ?? '—')),
      pair('启动尝试（含首次）', m.restarts_total),
    );
    if (c) checks.append(
      pair('采集状态', collectionIssue(c) || '正常'),
      pair('采集间隔 / 耗时', c.interval_ms + ' ms / ' + c.duration_ms + ' ms'),
      pair('上报时样本年龄', (c.age_ms / 1000).toFixed(2) + ' 秒'),
    );
    const diag=details.diagnostics;
    if (diag) {
      const ms=v=>v==null?'—':v+' ms';
      checks.append(pair('距最近接收',ms(diag.since_success_ms)));
      if (diag.node_id) checks.append(pair('节点标识 / 生效时间',diag.node_id+' / '+date({secs_since_epoch:diag.effective_from,nanos_since_epoch:0})));
      if (d) checks.append(pair('拉取排队 / 请求耗时',ms(diag.queue_ms)+' / '+ms(diag.request_ms)),pair('两次刷新间隔',ms(diag.refresh_ms)));
    }
    const h = m.host;
    if (h) hostInfo.append(
      el('h3', '主机资源'),
      pair('主机运行时间', h.uptime_secs == null ? '—' : h.uptime_secs + ' 秒'),
      pair('负载 · 1 / 5 / 15 分钟', h.load_average?.map(v => v.toFixed(2)).join(' / ')),
      pair('CPU / 可用内存', pct(h.cpu_percent) + ' / ' + bytes(h.memory_available_bytes)),
      pair('Swap · 已用 / 总量', bytes(h.swap_used_bytes) + ' / ' + bytes(h.swap_total_bytes)),
      pair('最高磁盘占用 / 最高温度', pct(h.disk_max_used_percent) + ' / ' + temperature(h.max_temperature_celsius)),
      pair('单盘最大读 / 写', rate(h.disk_max_read_bytes_per_sec) + ' / ' + rate(h.disk_max_write_bytes_per_sec)),
      pair('累计接收 / 发送错误', (h.net_rx_errors_total ?? '—') + ' / ' + (h.net_tx_errors_total ?? '—')),
      pair('网络合计收 / 发', rate(h.net_rx_bytes_per_sec) + ' / ' + rate(h.net_tx_bytes_per_sec)),
    );
    if (h) summary.append(hostInfo);
    panel.append(
      el('h3', '节点信息'),
      pair('接入方式', d ? '主动拉取' : '签名推送'),
      pair('Agent 版本', d?.agent_version),
      pair('Agent 运行时间', m.uptime_secs == null ? '—' : m.uptime_secs + ' 秒'),
      pair('采样时间', date(d?.sampled_at || m.last_collect_at)),
      pair('节点 IP', m.node_ips?.join(', ') || '—'),
    );
    const latest = targets.filter((t) => t.service?.last_unexpected_exit)
      .sort((a, b) => stamp(b.service.last_unexpected_exit.at) - stamp(a.service.last_unexpected_exit.at))[0];
    if (latest) {
      const exit = latest.service.last_unexpected_exit;
      panel.append(el('h3', '最近意外退出 · ' + latest.name), el('small', date(exit.at)), el('div', exitSummary(exit)));
    }
  } else if (view === 'trends') {
    if (samples === undefined) { panel.textContent = '正在获取历史…'; return; }
    panel.append(el('h3', '历史趋势'));
    if (!samples?.length) panel.append(el('small', samples ? '暂无历史样本' : '历史存储暂不可用'));
    else {
      const seconds = Number($('#window').value);
      const since = stamp(samples.at(-1).at) - seconds * 1000;
      const windowSamples = seconds ? samples.filter(s => stamp(s.at) >= since) : samples;
      panel.append(
        el(
          'small',
          date(windowSamples[0].at) + ' — ' + date(samples.at(-1).at) + ' · ' + windowSamples.length + ' 次采样' + (archived ? ' · 历史页' : ''),
        ),
      );
      if (samples[0].archive_id != null) {
        const navigation = el('div', null, 'tools');
        navigation.append(button('更早记录', (e) => earlier(e.currentTarget)));
        if (archived)
          navigation.append(
            button('返回最新', () => {
              archived = null;
              readDetail();
            }),
          );
        panel.append(navigation);
      }
      const grid = el('div', null, 'signals');
      const group = $('#series').value;
      const groups = {
        host: [charts.cpu,charts.memory,charts.load,charts.disk,charts.swap,charts.temp,charts.sampling],
        io: [charts.network,charts.io,
          ['网卡错误累计',String,'#c44a39',[['接收',s=>s.host?.net_rx_errors_total],['发送',s=>s.host?.net_tx_errors_total,'#c17b23']]]],
        services: [charts.alerts,
          ['服务状态',String,'#087b71',[['存活',s=>s.services?.services_running],['总数',s=>s.services?.services_total,'#487bd7'],['待就绪',s=>s.services?.services_pending,'#c17b23']]],
          ['RSS 高位',String,'#c44a39',[['进程数',s=>s.services?.memory_high_processes]]],
          ['启动尝试累计',String,'#487bd7',[['含首次',s=>s.services?.restarts_total]]],
          ['故障累计',String,'#c44a39',[['意外退出',s=>s.services?.unexpected_exits_total],['启动失败',s=>s.services?.spawn_failures_total,'#c17b23']]]],
      };
      const gaps = markHistoryGaps(windowSamples, details.pushed ? null : details.interval_secs);
      if(gaps) panel.append(el('small','发现 '+gaps+' 处采样间隔异常，曲线已断开。'));
      timeline(grid,windowSamples,group === 'all' ? Object.values(groups).flat() : groups[group]);
      panel.append(grid.childElementCount ? grid : empty('pulse','该时段无此类指标','可尝试切换分组或时间范围。'));
    }
  } else if (!d) panel.append(empty('pulse', '此节点仅推送运行指标', '目标和硬件明细需要拉取式接入。'));
  else if (view === 'targets') {
    const levels = { ok: '正常', warning: '警告', critical: '严重' };
    if (!d.status.targets.length)
      panel.append(empty('nodes', '未配置监控目标', '该节点目前只提供主机监控。'));
    const processes = new Map(d.processes.map(p => [p.identity.pid, p]));
    const query = $('#target-query').value.trim().toLowerCase(), scope = $('#target-state').value;
    const filtered = targets.filter(t => (scope === 'all' || (scope === 'issues' ? attention(t) : t.mode === scope)) &&
      [t.name, t.identity?.pid, ...t.checks, ...(t.memory || []).flatMap(p => [p.name, p.identity.pid])].some(v => String(v ?? '').toLowerCase().includes(query)));
    if (targets.length && !filtered.length) panel.append(el('small','没有匹配的监控目标'));
    for (const t of filtered) {
      const card = el('div', null, 'target');
      panel.append(card);
      card.append(
        el('h3', t.name, t.health === 'critical' ? 'critical' : ''),
        pair('模式', { supervise: '托管', attach: '只监控', check: '独立检查' }[t.mode]),
        pair('健康状态', levels[t.health]),
        pair('检查项', t.checks.join('、') || '—'),
      );
      for (const p of t.memory || []) {
        const usePrivate = p.private_bytes != null;
        const diff = usePrivate ? p.private_bytes - p.private_baseline_bytes : p.rss_bytes - p.baseline_bytes;
        const delta = p.window_ms && (!usePrivate || p.private_baseline_bytes != null) ? ' · ' + Math.round(p.window_ms/1000) + ' 秒变化 ' +
          (diff < 0 ? '−' : '+') + bytes(Math.abs(diff)) : '';
        const limit = p.threshold_bytes == null ? '' : ' · RSS 阈值 ' + bytes(p.threshold_bytes);
        const row = pair((p.name || '进程') + ' · PID ' + p.identity.pid,
          (p.high ? 'RSS 高位 · ' : '') + (usePrivate ? 'Private Bytes ' + bytes(p.private_bytes) : 'RSS ' + bytes(p.rss_bytes)) +
          ' · 峰值 ' + bytes(usePrivate ? p.private_peak_bytes : p.peak_bytes) + delta + limit);
        if (p.high) row.classList.add('critical');
        card.append(row);
      }
      if (t.identity) {
        card.append(pair('当前 PID', t.identity.pid));
        const p = processes.get(t.identity.pid);
        // Same two-second clock tolerance as the agent's identity check.
        if (p && t.identity.start_time > 0 && p.identity.start_time > 0 &&
            Math.abs(p.identity.start_time - t.identity.start_time) <= 2) {
          if (p.resources) card.append(pair(p.resources.private_bytes != null ? 'Private Bytes' : '虚拟内存', bytes(p.resources.private_bytes ?? p.resources.virtual_memory_bytes)),
            pair('累计读 / 写', bytes(p.resources.read_bytes_total) + ' / ' + bytes(p.resources.written_bytes_total)));
          card.append(pair('进程 CPU / RSS', pct(p.cpu_usage_percent) + ' / ' + bytes(p.memory_bytes)),
            pair('进程运行时间', p.uptime_secs == null ? '—' : p.uptime_secs + ' 秒'));
        } else card.append(pair('进程采样', '等待身份匹配'));
      }
      if (t.recovery) card.append(pair('恢复状态', recoveryLabel(t)));
      const s = t.service;
      if (s?.spawn_error) card.append(pair('启动失败', s.spawn_error));
      if (s?.retry_in_ms != null) card.append(pair('采样时重试等待', s.retry_in_ms + ' ms'));
      if (s?.started_at) card.append(pair('本次启动', date(s.started_at)));
      if (t.recovery) card.append(pair(s ? '自动重启 · ' + s.restart_window_secs + ' 秒内' : '窗口内重启',
        t.restarts_in_window + (s ? ' / ' + (s.restart_limit || '不限') : '')));
      const exit = s?.last_unexpected_exit;
      if (exit) {
        card.append(pair('上次意外退出', date(exit.at)), el('div', exitSummary(exit)));
        const sample = exit.sample;
        if (sample) card.append(pair('退出前采样 · ' + date(sample.at),
          'CPU ' + pct(sample.cpu_usage_percent) + ' · RSS ' + bytes(sample.memory_bytes)));
        if (sample?.resources) card.append(pair('退出前累计读 / 写',
          bytes(sample.resources.read_bytes_total) + ' / ' + bytes(sample.resources.written_bytes_total)));
        if (exit.observed_children?.length)
          card.append(pair('最后观测子进程 PID', exit.observed_children.map((p) => p.pid).join(', ')));
      }
    }
  } else {
    const sys = d.system;
    if (sys) panel.append(
      pair('操作系统', [sys.os, sys.os_version, sys.arch].filter(Boolean).join(' · ')),
      pair('内核', sys.kernel), pair('处理器', sys.cpu_model),
      pair('物理 / 逻辑核心', (sys.physical_cores ?? '—') + ' / ' + sys.logical_cpus),
    );
    panel.append(
      pair('CPU', pct(d.cpu_percent)),
      pair('内存占用', bytes(d.memory_used_bytes) + ' / ' + bytes(d.memory_total_bytes)),
    );
    if (d.per_core_usage?.length) {
      const cores = el('div',null,'core-meters');
      coreMeters(cores,d.per_core_usage);
      panel.append(el('h3','逐核 CPU'),cores);
    }
    if (d.degradations.length) panel.append(pair('采集降级', d.degradations.join('、')));
    for (const [title, items, describe] of [
      ['磁盘 · 可用 / 总量', d.disks, (s) => bytes(s.available_bytes) + ' / ' + bytes(s.total_bytes)],
      ['磁盘 · 读 / 写', d.disks, s => rate(s.read_bytes_per_sec) + ' / ' + rate(s.write_bytes_per_sec)],
      ['网络 · 收 / 发', d.networks, s => rate(s.rx_bytes_per_sec) + ' / ' + rate(s.tx_bytes_per_sec)],
      ['文件系统', d.disks, s => [s.file_system, s.read_only == null ? '' : s.read_only ? '只读' : '可写'].filter(Boolean).join(' · ') || '—'],
      ['MTU · 累计收包 / 发包', d.networks, n => (n.mtu ?? '—') + ' · ' + (n.rx_packets_total ?? '—') + ' / ' + (n.tx_packets_total ?? '—')],
      ['累计接收错误 / 发送错误', d.networks, n => (n.rx_errors_total ?? '—') + ' / ' + (n.tx_errors_total ?? '—')],
      ['网卡 IP', d.networks, (s) => s.ips?.join(', ') || '—'],
      ['网络 · 本轮收 / 发', d.networks, (s) => bytes(s.received_bytes) + ' / ' + bytes(s.transmitted_bytes)],
      ['温度', d.temperatures, (s) => (s.celsius == null ? '—' : s.celsius + ' °C')],
      ['风扇', d.fans, (s) => (s.rpm == null ? '—' : s.rpm + ' RPM')],
      ['电压', d.voltages, (s) => (s.volts == null ? '—' : s.volts + ' V')],
      ['进程 · CPU / 内存', d.processes, (s) => pct(s.cpu_usage_percent) + ' / ' + bytes(s.memory_bytes)],
    ]) {
      if (items.length) panel.append(el('h3', title));
      for (const s of items) {
        const label = s.identity ? [s.name, 'PID ' + s.identity.pid].filter(Boolean).join(' · ') : s.label ?? s.name;
        panel.append(pair(label, describe(s)));
      }
    }
  }
}
let detailRequest = 0;
let archived = null;
async function earlier(b) {
  const id = ++detailRequest;
  b.disabled = true;
  try {
    const data = await api(
      'nodes/' + encodeURIComponent(current) + '/history?before_id=' + samples[0].archive_id,
    );
    if (id !== detailRequest) return;
    if (!data.length) {
      b.textContent = '已到最早记录';
      return;
    }
    samples = archived = data;
    renderDetail();
  } catch (e) {
    if (id !== detailRequest) return;
    if (e.code === 401) {
      requireLogin();
      return;
    }
    b.disabled = false;
    b.textContent = '查询失败，重试';
  }
}
async function readDetail() {
  const id = ++detailRequest,
    path = 'nodes/' + encodeURIComponent(current);
  const history = view === 'trends' ? archived ?? api(path + '/history') : null;
  const settled = await Promise.allSettled([api(path), history]);
  if (id !== detailRequest || !current) return;
  if (settled.some((r) => r.reason?.code === 401)) {
    requireLogin();
    return;
  }
  if (settled[0].status === 'rejected') {
    $(pageNode ? '#info' : '#context').textContent = settled[0].reason.code === 404
      ? '节点不存在或无权查看' : '详情更新失败，请稍后重试';
    $('#node-panel').hidden = true;
    $('#content').replaceChildren();
    details = samples = archived = null;
    return;
  }
  $('#node-panel').hidden = false;
  details = settled[0].value;
  if (view === 'trends') samples = settled[1].value ?? null;
  renderDetail();
}
function prepareDetail(name, initial) {
  current = name;
  view = initial;
  $('#target-query').value = '';
  $('#target-state').value = 'all';
  $('#series').value = 'host';
  $('#window').value = '0';
  samples = undefined;
  details = archived = null;
  $('#node-panel').hidden = false;
  renderDetail();
}
function showDetail(name, initial = 'summary') {
  prepareDetail(name, initial);
  $('#name').textContent = name;
  $('#permalink').href = '/nodes/' + encodeURIComponent(name);
  $('#context').textContent = '';
  $('#detail').showModal();
  $('#detail').scrollTop = 0;
  readDetail();
}
function clearDetail() {
  current = '';
  detailRequest++;
  details = null;
  samples = archived = null;
  $('#node-panel').hidden = true;
  $('#name').textContent = $('#context').textContent = '';
  $('#permalink').removeAttribute('href');
  $('#content').replaceChildren();
}
$('#detail').onclose = () => {
  if (pageNode || $('#detail').open) return;
  clearDetail();
  if (session && !$('#focus-node').hidden) updateFocus();
};
function changeView(next) {
  view = next;
  renderDetail();
  if (pageNode) window.scrollTo(0, 0);
  else $('#detail').scrollTop = 0;
  if (view === 'trends') readDetail();
}
$('#tabs').onclick = e => {
  if (e.target.dataset.view) changeView(e.target.dataset.view);
};
$('#series').onchange = $('#window').onchange = renderDetail;
$('#target-state').onchange = $('#target-query').oninput = renderDetail;
document.querySelectorAll('.close').forEach((b) => (b.onclick = () => b.closest('dialog').close()));

let versions,
  pending,
  running = false;
const actions = {
  check: '立即检查',
  restart: '重启目标',
  reset: '解除故障锁定',
  deploy: '切换配置',
  upgrade: '升级 Agent',
};
function edit() {
  pending = null;
  $('#fields').hidden = false;
  $('#feedback').textContent = '';
  $('#back').textContent = '取消';
  $('#submit').textContent = '核对操作';
  const action = $('#operation').value;
  const versioned = ['upgrade', 'deploy'].includes(action);
  const menu = action === 'deploy' ? versions.config : versions.agent;
  const options = versioned && (action === 'deploy' || !selectedNodes()[0]?.builtin_updater);
  const input = el(options ? 'select' : 'input');
  input.required = true;
  input.id = 'arg';
  if (options) menu.forEach((v) => input.add(new Option(v, v)));
  else if (versioned) input.placeholder = 'latest 或稳定版本号';
  else input.placeholder = '各节点上同名的监控目标';
  $('#parameter').replaceChildren(versioned ? '版本' : '目标名称', input);
}
function selectedNodes() {
  return nodes.filter((n) => chosen.has(n.name));
}
$('#batch').onclick = async () => {
  if (running) return;
  const epoch = generation;
  try {
    versions = await api('versions');
  } catch (e) {
    if (e.code === 401) requireLogin();
    else notice('无法读取可用版本');
    return;
  }
  if (epoch !== generation || !chosen.size || $('#actions').open) return;
  const picked = selectedNodes(),
    builtin = picked.filter((n) => n.builtin_updater).length;
  const options = ['check', 'restart'];
  if (session.role === 'admin') {
    options.push('reset');
    if (versions.config.length) options.push('deploy');
    if (builtin === picked.length || (!builtin && versions.agent.length)) options.push('upgrade');
  }
  $('#operation').replaceChildren(...options.map((k) => new Option(actions[k], k)));
  $('#scope').textContent = '已选择 ' + chosen.size + ' 台 · ' +
    picked.map((n) => n.name + '（' + (n.state === 'offline' ? '上次 IP ' : '') +
      (n.node_ips?.join(', ') || 'IP 未知') + '）').join('、');
  $('#results').replaceChildren();
  $('#submit').hidden = false;
  edit();
  $('#actions').showModal();
};
$('#operation').onchange = edit;
$('#back').onclick = () => (pending ? edit() : $('#actions').close());
$('#actions').oncancel = (e) => {
  if (running) e.preventDefault();
};
$('#command').onsubmit = async (e) => {
  e.preventDefault();
  if (running) return;
  const note = $('#feedback');
  if (!pending) {
    const action = $('#operation').value,
      arg = $('#arg').value.trim();
    const kind = ['upgrade', 'deploy'].includes(action) ? 'version' : 'target';
    if (!arg || (kind === 'target' && (!/^[A-Za-z0-9_.-]{1,64}$/.test(arg) || arg === '.' || arg === '..'))) {
      note.textContent = '请填写有效的目标名或版本。';
      return;
    }
    if (
      action === 'upgrade' &&
      selectedNodes()[0].builtin_updater &&
      arg !== 'latest' &&
      !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(arg)
    ) {
      note.textContent = '请填 latest 或完整稳定版本号，例如 1.2.3。';
      return;
    }
    pending = { nodes: [...chosen], action, [kind]: arg };
    $('#fields').hidden = true;
    note.textContent =
      '确认对以上 ' +
      chosen.size +
      ' 台节点执行「' +
      actions[action] +
      '」？\n' +
      (kind === 'target' ? '目标' : '版本') +
      '：' +
      arg +
      '\n操作将记录审计日志。' +
      (action === 'check' ? '' : '此操作可能影响正在运行的服务。');
    $('#back').textContent = '返回修改';
    $('#submit').textContent = '确认执行';
    $('#submit').focus();
    return;
  }
  running = true;
  const controls = [$('#back'), $('#submit'), $('#actions .close')];
  controls.forEach((b) => (b.disabled = true));
  note.textContent = '正在执行，请勿重复提交…';
  try {
    const result = await api('actions', pending);
    const labels = {
      queued: '已入队，等待核实',
      verified: '版本已确认',
      already_current: '已是目标版本',
      not_attempted: '未执行',
      unknown: '结果未知，请核对日志',
      preflight_failed: '升级前检查失败',
      unverified: '未确认目标版本',
      adapter_failed: '部署程序失败',
      adapter_timeout: '部署程序超时',
      updater_http_409: '请核对升级器日志及回滚状态',
    };
    for (const name of pending.nodes)
      $('#results').append(pair(name, labels[result[name]] || result[name] || '结果未知'));
    note.textContent = '请结合节点状态和审计日志核对结果。';
  } catch (err) {
    note.textContent =
      {
        400: '参数无效，请核对目标或版本。',
        401: '令牌失效，请重新连接。',
        403: '权限不足或节点未授权。',
        409: '已有批次执行中。',
      }[err.code] || '结果未知，重试前请检查审计日志。';
  } finally {
    pending = null;
    running = false;
    chosen.clear();
    controls.forEach((b) => (b.disabled = false));
    $('#submit').hidden = true;
    $('#back').textContent = '关闭';
  }
};
$('#actions').onclose = () => {
  if (running) return;
  pending = null;
  render();
  refresh();
};
let reportSnapshot, reportRequest = 0;
function renderReport(report, scope) {
  const body = $('#reportBody'), m = report.total;
  const heading = el('div', null, 'report-heading');
  heading.append(el('strong', scope), el('small', 'Server 观测期 · ' + date(report.started_at) + ' — ' + date(report.generated_at)));
  const cards = el('div', null, 'report-cards');
  for (const [label, value] of [
    ['已接入 / 已配置', m.connected_once + ' / ' + m.configured],
    ['当前在线 / 离线', m.online + ' / ' + m.offline],
    ['在线需关注', m.needs_attention],
    ['存活服务 / 在线服务总数', m.services_running + ' / ' + m.services],
  ]) {
    const card = el('div');
    card.append(el('small', label), el('strong', value));
    cards.append(card);
  }
  body.replaceChildren(heading, cards);
  if (!m.configured) {
    body.append(empty('nodes', '尚无可见配置', '请核对分组授权与 Server 节点清单。'));
    return;
  }
  const actions = [];
  if (m.configured > m.connected_once) actions.push((m.configured - m.connected_once) + ' 台从未接入，核对地址、令牌和签名心跳');
  if (m.offline) actions.push(m.offline + ' 台离线，核对最近成功时间与连接错误');
  if (m.fatal_targets) actions.push(m.fatal_targets + ' 个目标锁定，核查退出记录后再解除');
  if (m.needs_attention) actions.push(m.needs_attention + ' 台在线节点需关注，查看检查结果和恢复进度');
  if (actions.length) {
    const attention = el('div', null, 'attention');
    attention.append(el('strong', '建议跟进'));
    for (const action of actions) attention.append(el('div', action));
    body.append(attention);
  }
  body.append(el('h3', '分组明细'));
  const scroll = el('div', null, 'report-table'), table = el('table');
  const row = (tag, values) => {
    const tr = el('tr');
    for (const value of values) tr.append(el(tag, value));
    table.append(tr);
  };
  row('th', ['分组','配置','在线','离线','等待','需关注','断连','重连','意外退出','启动失败']);
  const values = (label, r) => [label, r.configured, r.online, r.offline, r.pending, r.needs_attention,
    r.disconnects, r.reconnects, r.unexpected_exits, r.spawn_failures];
  for (const [group, counts] of Object.entries(report.groups)) row('td', values(group || '未分组', counts));
  row('th', values('合计', m));
  scroll.append(table);
  body.append(scroll, el('h3', '统计说明'),
    el('small', '已接入指本次 Server 启动后至少成功上报一次。等待包含尚无心跳的已配置节点。当前服务与锁定数仅统计在线节点。'),
    el('small', '断连和重连按状态变化计数。意外退出与启动失败取连续在线样本的增量，可能漏记。报告不代表业务可用率或计费用量。'));
}
$('#reviews').onclose=()=>$('#reviewBody').replaceChildren();
$('#openReviews').onclick=async()=>{
  const dialog=$('#reviews'), body=$('#reviewBody'), epoch=generation;
  dialog.showModal();
  body.textContent='正在读取审计记录…';
  const labels={completed:'已完成',rejected:'已拒绝',queued:'已入队',unknown:'结果未知',running:'执行中',failed:'失败',not_attempted:'未尝试',verified:'版本已确认'};
  function render(batch,card){
    card.replaceChildren(el('h3',actions[batch.intent.action]+' · '+batch.actor),el('small',batch.batch_id));
    for(const [node, r] of Object.entries(batch.results)){
      const evidence=r.evidence;
      const change=evidence?.after ? ' · PID '+(evidence.before?.pid??'—')+' → '+evidence.after.pid : '';
      const probe=evidence?.checks_ok==null?'':evidence.checks_ok?' · 探测正常':' · 探测异常';
      card.append(pair(node,(labels[r.result]||r.result)+change+probe));
      if(r.operation_id)card.append(el('small',r.operation_id));
    }
    if(Object.values(batch.results).some(r=>r.operation_id && ['queued','running','unknown'].includes(r.result))){
      const review=button('核对回执',async()=>{
        review.disabled=true;
        try{render(await api('actions/'+encodeURIComponent(batch.batch_id)+'/review',{}),card);}
        catch(e){if(e.code===401)requireLogin();else review.textContent='核对失败，结果未知';}
        finally{review.disabled=false;}
      });
      card.append(review);
    }
  }
  try{
    const data=await api('actions/recent');
    if(epoch!==generation||!dialog.open)return;
    body.textContent=data.truncated?'仅显示最近可见批次，完整记录请查审计文件。':'仅查询已提交的操作，不会重新派发。';
    if(!data.batches.length)body.append(el('p','暂无可见批次'));
    for(const batch of data.batches){const card=el('div',null,'target');render(batch,card);body.append(card);}
  }catch(e){if(e.code===401)requireLogin();else if(epoch===generation)body.textContent='无法读取审计记录';}
};
async function loadReport(group) {
  const request = ++reportRequest;
  const select = $('#reportGroup');
  reportSnapshot = null;
  $('#exportReport').disabled = $('#printReport').disabled = true;
  $('#reportBody').textContent = '正在生成分组快照…';
  try {
    const report = await api(group === '*' ? 'report' : 'report?group=' + encodeURIComponent(group));
    if (request !== reportRequest || !$('#report').open) return;
    if (group === '*') {
      select.replaceChildren(new Option('全部授权分组', '*'),
        ...Object.keys(report.groups).map(g => new Option(g || '未分组', g)));
    }
    select.value = group;
    renderReport(report, group === '*' ? '全部授权分组' : (group || '未分组'));
    if(session?.role==='admin' && !session.groups && group==='*'){
      const diag=await api('diagnostics').catch(()=>null);
      if(request!==reportRequest || !$('#report').open)return;
      const notifications=diag?.notifications;
      if(notifications) $('#reportBody').append(el('h3','节点连接通知'),
        pair('已接收 / 投递失败',notifications.sent+' / '+notifications.failed),
        pair('队列 / 磁盘重投',notifications.queued+' / '+(notifications.unavailable?'待核查':notifications.pending)),
        pair('最老事件（内存 / 磁盘）',[notifications.queue_oldest_age_secs,notifications.oldest_age_secs].map(age=>age==null?'—':age+'s').join(' / ')),
        pair('丢弃 / 过期 / 写盘失败',notifications.dropped+' / '+notifications.expired+' / '+notifications.write_errors));
      const a=diag?.archive;
      if(a)$('#reportBody').append(el('h3','归档状态 · 本次运行'),pair('队列深度 / 丢弃',a.queue_depth+' / '+a.dropped),
        pair('写入未确认 / 读取失败',a.unconfirmed+' / '+a.read_failures),pair('最近成功归档',date(a.last_success)));
    }
    reportSnapshot = report;
    $('#exportReport').disabled = $('#printReport').disabled = !report.total.configured;
  } catch (err) {
    if (request !== reportRequest) return;
    if (err.code === 401) requireLogin();
    else $('#reportBody').textContent = '报告不可用，请核对分组和 Server 版本后重试。';
  }
}
$('#openReport').onclick = () => {
  const group = $('#group').value || '*';
  $('#reportGroup').replaceChildren(new Option('全部授权分组', '*'),
    ...Array.from($('#group').options).slice(1).map(o => new Option(o.text, o.value)));
  $('#reportGroup').value = group;
  $('#report').showModal();
  loadReport(group);
};
$('#reportGroup').onchange = $('#reportReload').onclick = () => loadReport($('#reportGroup').value);
$('#report').onclose = () => {
  reportRequest++;
  reportSnapshot = null;
  $('#reportBody').replaceChildren();
  $('#reportGroup').replaceChildren();
};
$('#printReport').onclick = () => window.print();
$('#exportReport').onclick = () => {
  if (!reportSnapshot) return;
  const link = el('a');
  link.href = URL.createObjectURL(new Blob([JSON.stringify(reportSnapshot, null, 2)], {type:'application/json'}));
  link.download = 'service-watch-' + reportSnapshot.generated_at.secs_since_epoch + '.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
};
function notice(message = '') {
  $('#notice').textContent = message;
  $('#notice').hidden = !message;
}
function requireLogin() {
  generation++;
  clearTimeout(timer);
  if ($('#detail').open) $('#detail').close();
  clearDetail();
  if ($('#report').open) $('#report').close();
  $('#openReport').hidden = true;
  focusRequest++;
  focusKey = '';
  $('#focus-picker').replaceChildren();
  $('#focus-grid').replaceChildren();
  $('#focus-time').textContent = '';
  $('#rows').replaceChildren();
  $('#events').replaceChildren();
  $('#group').replaceChildren();
  $('#search').value = '';
  session = null;
  $('#reviews').close();
  $('#openReviews').hidden=true;
  token = '';
  nodes = [];
  events = [];
  chosen.clear();
  $('#app').hidden = true;
  $('#logout').hidden = true;
  $('#identity').textContent = '未连接';
  $('#info').textContent = '请使用 Server 用户令牌连接';
  if (!$('#login').open) $('#login').showModal();
  else $('#authError').textContent = '令牌无效，请重新输入。';
}
function schedule() {
  clearTimeout(timer);
  const seconds = Number($('#interval').value);
  if (seconds && session) timer = setTimeout(refresh, seconds * 1000);
}
async function refresh() {
  if (busy === generation || $('#actions').open) return;
  clearTimeout(timer);
  const epoch = generation;
  busy = epoch;
  $('#refresh').disabled = true;
  try {
    const actor = await api('session');
    if (epoch !== generation || $('#actions').open) return;
    session = actor;
    $('#openReviews').hidden = actor.role === 'viewer' || !!pageNode;
    if ($('#login').open) $('#login').close();
    $('#logout').hidden = !actor.name;
    $('#identity').replaceChildren(icon('user'), [actor.name, roles[actor.role], actor.groups && actor.groups.length + ' 个授权分组'].filter(Boolean).join(' · '));
    if (pageNode) {
      notice();
      if (!current) prepareDetail(pageNode, 'summary');
      await readDetail();
      return;
    }
    const [list, recent] = await Promise.allSettled([api('nodes'), api('events')]);
    if (epoch !== generation || $('#actions').open) return;
    if (recent.reason?.code === 401) throw recent.reason;
    if (list.status === 'rejected') throw list.reason;
    nodes = list.value;
    events = recent.value ?? [];
    $('#app').hidden = false;
    $('#openReport').hidden = false;
    notice(recent.status === 'rejected' ? '事件记录加载失败。' : '');
    const group = $('#group'),
      last = group.value;
    group.replaceChildren(
      new Option('全部分组', ''),
      ...[...new Set(nodes.map((n) => n.group).filter(Boolean))].sort().map((g) => new Option(g, g)),
    );
    if ([...group.options].some((o) => o.value === last)) group.value = last;

    $('#info').replaceChildren(
      el('span', null, 'dot'),
      '更新于 ' + new Date().toLocaleTimeString('zh-CN', { hour12: false }),
    );
    render();
    if (current) await readDetail();
  } catch (err) {
    if (epoch !== generation) return;
    if (err.code === 401) requireLogin();
    else {
      notice('连接失败，显示的数据可能已过期。请检查 Server 后刷新。');
      if (!session) $('#info').textContent = '暂时无法连接';
      if ($('#login').open) $('#authError').textContent = '连接失败，请重试。';
    }
  } finally {
    if (busy === epoch) {
      busy = null;
      $('#refresh').disabled = false;
      schedule();
    }
  }
}
$('#overview').onclick = () => switchMode(false);
$('#log').onclick = $('#more').onclick = () => switchMode(true);
$('#search').oninput = filterChanged;
for (const id of ['group', 'state', 'sort', 'eventFilter']) $('#' + id).onchange = filterChanged;
$('#clear').onclick = reset;
$('#refresh').onclick = refresh;
$('#interval').onchange = schedule;
$('#access').onsubmit = (e) => {
  e.preventDefault();
  if (busy !== null) return;
  token = $('#token').value.trim();
  $('#token').value = '';
  $('#authError').textContent = '';
  refresh();
};
$('#login').oncancel = (e) => e.preventDefault();
$('#logout').onclick = () => location.reload();

// Keep the bearer token in this document only. Modified clicks and bookmarks
// use the normal login flow at the same URL.
function navigate(e) {
  if (e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  e.preventDefault();
  if (e.currentTarget.id === 'to-overview' && logMode) switchMode(false);
  history.pushState(null, '', e.currentTarget.href);
  showPage();
}
function showPage() {
  generation++;
  focusRequest++;
  focusKey = '';
  const prefix = '/nodes/';
  pageNode = location.pathname.startsWith(prefix) ? decodeURIComponent(location.pathname.slice(prefix.length)) : '';
  if ($('#detail').open) $('#detail').close();
  if ($('#report').open) $('#report').close();
  if ($('#actions').open) $('#actions').close();
  clearDetail();
  chosen.clear();
  notice();
  const single = !!pageNode;
  document.body.classList.toggle('single', single);
  $('#overview').hidden = $('#log').hidden = single;
  $('#to-overview').hidden = !single;
  $('#openReport').hidden = $('#app').hidden = true;
  $(single ? 'main' : '#detail').append($('#node-panel'));
  $('h1').textContent = pageNode || (logMode ? '事件记录' : '节点总览');
  document.title = $('h1').textContent + ' · Service Watch';
  $('#info').textContent = '正在连接管理服务…';
  window.scrollTo(0, 0);
  refresh();
}
$('#permalink').onclick = $('#to-overview').onclick = navigate;
window.addEventListener('popstate', showPage);
showPage();
