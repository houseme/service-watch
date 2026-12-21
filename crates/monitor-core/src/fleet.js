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
const online = (n) => n.state === 'online';
const risk = (n) => online(n) && !!(n.critical || n.fatal || n.ready === false);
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
  current = '',
  view = 'summary';
let details,
  samples,
  timer,
  busy = false,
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
      if (state === 'risk') card.title = '在线节点中存在严重检查、Fatal 锁定或尚未就绪';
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
  const open = () => showDetail(n.name);
  const node = button(n.name, open, 'node');
  node.append(
    el('small', [n.group || '未分组', n.push ? '推送' : n.agent_version].filter(Boolean).join(' · ')),
  );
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
    health.classList.add('critical');
    health.textContent = [
      n.ready === false ? '未就绪' : '',
      n.critical ? '严重 ' + n.critical : '',
      n.fatal ? '锁定 ' + n.fatal : '',
    ]
      .filter(Boolean)
      .join(' · ');
  } else health.textContent = n.push ? '无严重告警' : '已就绪';
  const last = el('span', ago(n.last_success), 'last muted');
  last.title = date(n.last_success);
  const arrow = button(null, open);
  arrow.append(icon('next'));
  arrow.setAttribute('aria-label', '查看 ' + n.name);
  line.append(
    name,
    state,
    health,
    el('span', live ? (n.targets ?? '—') : '—', 'targets'),
    metric(live ? n.cpu_percent : null, 'CPU', '#159486'),
    metric(live ? memory(n) : null, '内存', '#658bd4'),
    last,
    arrow,
  );
  return line;
}
function eventRow(e) {
  const problem = e.critical || e.fatal;
  const b = button(null, () => showDetail(e.node), 'event');
  const label = el('span', e.node);
  label.append(
    el(
      'small',
      e.error
        ? errors[e.error] || e.error
        : problem
          ? '严重 ' + e.critical + ' · 锁定 ' + e.fatal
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
  if (!session) return;
  const query = $('#search').value.trim().toLowerCase(),
    group = $('#group').value;
  const state = logMode ? '' : $('#state').value;
  const type = logMode ? $('#eventFilter').value : '';
  const base = nodes.filter(
    (n) => (!group || group === n.group) && [n.name, n.group].some((s) => s.toLowerCase().includes(query)),
  );
  const list = base.filter((n) => stateMatches(n, state));
  $('#clear').hidden = !(query || group || state || type);
  batchStatus();
  if (!logMode) {
    stats(base);
    const scores = {
      risk: (n) => (n.error ? 3 : risk(n) ? 2 : !online(n) ? 1 : 0),
      cpu: (n) => (online(n) ? (n.cpu_percent ?? -1) : -1),
      memory: (n) => (online(n) ? (memory(n) ?? -1) : -1),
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
        ? empty('search', '没有匹配的节点', '试试其他名称、分组或状态。')
        : empty('nodes', '尚未接入节点', '在 Server 配置中添加 [[nodes]] 并重启，或等待首次签名心跳。');
      if (nodes.length) blank.append(button('清除筛选', reset));
      rows.push(blank);
    }
    $('#rows').replaceChildren(...rows);
  }
  const names = new Set(list.map((n) => n.name));
  const history = events
    .filter(
      (e) => names.has(e.node) && (!type || type === (e.error || e.critical || e.fatal ? 'bad' : 'good')),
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
function chart(field, label, color) {
  const panel = el('div');
  const values = samples.filter((s) => s[field] != null);
  if (!values.length) return el('small', label + ' 暂无数据');
  const start = stamp(samples[0].at),
    span = Math.max(1, stamp(samples.at(-1).at) - start);
  const peak = Math.max(...values.map((s) => s[field]));
  const max = field === 'cpu_percent' ? 100 : Math.max(1, peak);
  const fmt = (v) => (field === 'cpu_percent' ? pct(v) : field === 'memory_used_bytes' ? bytes(v) : v);
  panel.append(pair(label + ' · 峰值 ' + fmt(peak), '最新 ' + fmt(values.at(-1)[field])));
  const graph = svg('svg', {
    viewBox: '0 0 560 96',
    class: 'plot',
    role: 'img',
    'aria-label': label + '趋势',
  });
  for (const y of [9, 48, 87]) graph.append(svg('line', { x1: 4, x2: 556, y1: y, y2: y, stroke: '#e5ecef' }));
  let segment = '',
    path = '';
  for (const s of samples) {
    if (s[field] == null) {
      segment = '';
      continue;
    }
    const x = 4 + (552 * (stamp(s.at) - start)) / span,
      y = 87 - (78 * s[field]) / max;
    path += (segment ? 'L' : 'M') + x + ' ' + y + ' ';
    segment = 'L';
    if (values.length < 60) {
      const dot = svg('circle', { cx: x, cy: y, r: 3, fill: color });
      const title = svg('title', {});
      title.textContent = date(s.at) + ' · ' + fmt(s[field]);
      dot.append(title);
      graph.append(dot);
    }
  }
  graph.append(svg('path', { d: path, stroke: color, 'stroke-width': 2, fill: 'none' }));
  panel.append(graph);
  return panel;
}
function renderDetail() {
  $('#tabs')
    .querySelectorAll('button')
    .forEach((b) => b.setAttribute('aria-pressed', String(view === b.dataset.view)));
  const panel = $('#content');
  panel.replaceChildren();
  if (!details) {
    panel.textContent = '正在获取节点快照…';
    return;
  }
  const d = details.overview,
    m = d?.metrics || details.pushed;
  $('#context').textContent =
    (details.error ? (errors[details.error] || details.error) + ' · 上次快照' : '最近成功') +
    '  ' +
    date(details.last_success);
  if (view === 'raw') {
    panel.append(el('pre', JSON.stringify(details, null, 2)));
    return;
  }
  if (!m) {
    panel.append(empty('nodes', '暂无可用快照', '等待节点首次成功采集。'));
    return;
  }
  if (view === 'summary') {
    panel.append(
      pair('接入方式', d ? '主动拉取' : '签名推送'),
      pair('Agent 版本', d?.agent_version),
      pair('采样时间', date(d?.sampled_at || m.last_collect_at)),
      pair('监控目标', m.targets_total),
      pair('运行中服务', m.services_running + ' / ' + m.services_total),
      pair(
        '检查分布',
        '正常 ' + m.checks_ok + ' · 警告 ' + m.checks_warning + ' · 严重 ' + m.checks_critical,
      ),
      pair('Fatal 锁定', m.fatal_targets),
      pair('累计重启', m.restarts_total),
      el('h3', '历史趋势'),
    );
    if (!samples?.length) panel.append(el('small', samples ? '暂无历史样本' : '历史存储暂不可用'));
    else {
      panel.append(
        el(
          'small',
          date(samples[0].at) + ' — ' + date(samples.at(-1).at) + ' · ' + samples.length + ' 次采样',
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
      if (d)
        panel.append(
          chart('cpu_percent', 'CPU', '#087b71'),
          chart('memory_used_bytes', '已用内存', '#4d78c6'),
        );
      panel.append(chart('critical', '严重检查数', '#c44a39'));
    }
  } else if (!d) panel.append(empty('pulse', '此节点仅推送运行指标', '目标和硬件明细需要拉取式接入。'));
  else if (view === 'targets') {
    const levels = { ok: '正常', warning: '警告', critical: '严重' };
    if (!d.status.targets.length)
      panel.append(empty('nodes', '未配置监控目标', '该节点目前只提供主机监控。'));
    for (const t of d.status.targets) {
      panel.append(
        el('h3', t.name, t.health === 'critical' ? 'critical' : ''),
        pair('模式', { supervise: '托管', attach: '只监控', check: '独立检查' }[t.mode]),
        pair('健康状态', levels[t.health]),
        pair('恢复状态', t.recovery),
        pair('窗口内重启', t.restarts_in_window),
        pair('检查项', t.checks.join('、') || '—'),
      );
    }
  } else {
    panel.append(
      pair('CPU', pct(d.cpu_percent)),
      pair('内存占用', bytes(d.memory_used_bytes) + ' / ' + bytes(d.memory_total_bytes)),
    );
    if (d.degradations.length) panel.append(pair('采集降级', d.degradations.join('、')));
    for (const [title, items, describe] of [
      ['磁盘 · 可用 / 总量', d.disks, (s) => bytes(s.available_bytes) + ' / ' + bytes(s.total_bytes)],
      ['网络 · 本轮收 / 发', d.networks, (s) => bytes(s.received_bytes) + ' / ' + bytes(s.transmitted_bytes)],
      ['温度', d.temperatures, (s) => (s.celsius == null ? '—' : s.celsius + ' °C')],
      ['风扇', d.fans, (s) => (s.rpm == null ? '—' : s.rpm + ' RPM')],
      ['电压', d.voltages, (s) => (s.volts == null ? '—' : s.volts + ' V')],
      ['进程 · CPU / 内存', d.processes, (s) => pct(s.cpu_usage_percent) + ' / ' + bytes(s.memory_bytes)],
    ]) {
      if (items.length) panel.append(el('h3', title));
      for (const s of items) panel.append(pair(s.label ?? s.name ?? 'PID ' + s.identity.pid, describe(s)));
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
  const settled = await Promise.allSettled([api(path), archived ?? api(path + '/history')]);
  if (id !== detailRequest || !current) return;
  if (settled.some((r) => r.reason?.code === 401)) {
    requireLogin();
    return;
  }
  if (settled[0].status === 'rejected') {
    $('#context').textContent = '详情更新失败，请稍后重试';
    $('#content').replaceChildren();
    details = null;
    return;
  }
  details = settled[0].value;
  samples = settled[1].value;
  renderDetail();
}
function showDetail(name) {
  current = name;
  view = 'summary';
  details = archived = null;
  $('#name').textContent = name;
  $('#context').textContent = '';
  renderDetail();
  $('#detail').showModal();
  $('#detail').scrollTop = 0;
  readDetail();
}
$('#detail').onclose = () => {
  current = '';
  detailRequest++;
  details = null;
  samples = archived = null;
  $('#content').replaceChildren();
};
$('#tabs').onclick = (e) => {
  if (e.target.dataset.view) {
    view = e.target.dataset.view;
    renderDetail();
    $('#detail').scrollTop = 0;
  }
};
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
  $('#scope').textContent = '已选择 ' + chosen.size + ' 台 · ' + [...chosen].join('、');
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
  pending = null;
  render();
  refresh();
};
function notice(message = '') {
  $('#notice').textContent = message;
  $('#notice').hidden = !message;
}
function requireLogin() {
  generation++;
  clearTimeout(timer);
  if ($('#detail').open) $('#detail').close();
  session = null;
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
  if (busy || $('#actions').open) return;
  clearTimeout(timer);
  const epoch = generation;
  busy = true;
  $('#refresh').disabled = true;
  try {
    const actor = await api('session');
    const [list, recent] = await Promise.allSettled([api('nodes'), api('events')]);
    if (epoch !== generation || $('#actions').open) return;
    if (recent.reason?.code === 401) throw recent.reason;
    if (list.status === 'rejected') throw list.reason;
    session = actor;
    nodes = list.value;
    events = recent.value ?? [];
    if ($('#login').open) $('#login').close();
    $('#app').hidden = false;
    $('#logout').hidden = !actor.name;
    $('#identity').replaceChildren(icon('user'), [actor.name, roles[actor.role]].filter(Boolean).join(' · '));
    notice(recent.status === 'rejected' ? '事件记录加载失败。' : '');
    const group = $('#group'),
      last = group.value;
    group.replaceChildren(
      new Option('全部分组', ''),
      ...[...new Set(nodes.map((n) => n.group).filter(Boolean))].sort().map((g) => new Option(g, g)),
    );
    if ([...group.options].some((o) => o.value === last)) group.value = last;
    for (const name of chosen) if (!nodes.some((n) => n.managed && n.name === name)) chosen.delete(name);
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
    busy = false;
    $('#refresh').disabled = false;
    schedule();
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
  if (busy) return;
  token = $('#token').value.trim();
  $('#token').value = '';
  $('#authError').textContent = '';
  refresh();
};
$('#login').oncancel = (e) => e.preventDefault();
$('#logout').onclick = () => location.reload();
refresh();
