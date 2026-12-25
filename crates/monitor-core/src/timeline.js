'use strict';
// Pull cadence is configured by the server. Push cadence is independent.
function markHistoryGaps(rows, intervalSecs) {
  let gaps = 0;
  for (let i = 1; i < rows.length; i++) {
    const delta = rows[i].at.secs_since_epoch - rows[i-1].at.secs_since_epoch +
      (rows[i].at.nanos_since_epoch - rows[i-1].at.nanos_since_epoch) / 1e9;
    rows[i].gap = delta < 0 || (intervalSecs > 0 && delta > 1.8 * intervalSecs);
    if (rows[i].gap) gaps++;
  }
  return gaps;
}

// One shared time scale per grid, including gaps and samples with missing fields.
function timeline(grid, rows, specs) {
  const node = (tag, cls, text) => {
    const n = document.createElement(tag);
    n.className = cls;
    n.textContent = text;
    return n;
  };
  const svg = (tag, attrs) => {
    const n = document.createElementNS('http://www.w3.org/2000/svg', tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
    return n;
  };
  const times = rows.map(s => s.at.secs_since_epoch * 1000 + s.at.nanos_since_epoch / 1e6);
  const start = Math.min(...times), span = Math.max(...times) - start;
  const gaps = times.slice(1).map((t,i) => t-times[i]).filter(v => v > 0).sort((a,b) => a-b);
  const gap = 3 * (gaps[Math.floor((gaps.length-1)/2)] || Infinity);
  const x = i => span ? 4 + 392 * (times[i]-start)/span : 200;
  const time = i => new Date(times[i]).toLocaleTimeString('zh-CN',{hour12:false});
  const cursors = [];
  function inspect(i) {
    for (const fn of cursors) fn(i);
  }
  for (const [label, format, color, lines, ceiling = 1] of specs) {
    const series = lines.map(([title, read, stroke = color]) => {
      const data = rows.map(read);
      const valid = data.filter(Number.isFinite);
      return {title, stroke, data, peak: Math.max(...valid), low: Math.min(...valid),
        mean: valid.reduce((a,b) => a+b,0)/valid.length};
    });
    if (!series.some(s => Number.isFinite(s.peak))) continue;
    const low = Math.min(0,...series.map(s => s.low));
    const top = Math.max(ceiling,...series.map(s => s.peak));
    const y = v => 94 - 86 * (v-low)/(top-low);
    const card = node('div','signal','');
    const heading = node('div','signal-title',label);
    const when = node('span','','最新');
    heading.append(when);
    const chart = svg('svg',{viewBox:'0 0 400 100',preserveAspectRatio:'none',class:'plot',role:'img','aria-label':label+'趋势'});
    const scale = node('div','signal-axis','');
    const extent = node('span','', '纵轴 '+format(low)+' – '+format(top));
    scale.append(node('span','',time(0)),extent,node('span','',time(times.length-1)));
    const legend = node('div','signal-values','');
    card.append(heading,legend,chart,scale);
    const marker = svg('line',{y1:2,y2:98,stroke:'currentColor','stroke-dasharray':'3 3',visibility:'hidden'});
    for (const level of [8,51,94]) chart.append(svg('line',{x1:4,x2:396,y1:level,y2:level,stroke:'currentColor',opacity:0.1}));
    for (const s of series) {
      const fmt = v => Number.isFinite(v) ? format(v) : '—';
      const key = node('div','signal-key',s.title);
      key.style.setProperty('--line',s.stroke);
      const value = node('strong','','');
      key.append(value);
      legend.append(key);
      const stats = node('div','signal-stats','');
      stats.append(node('span','',s.title+' 均值 '+fmt(s.mean)),node('span','','峰值 '+fmt(s.peak)));
      card.append(stats);
      let path = '', area = '', segment = '', first, last;
      function finish() {
        if (!segment) return;
        path += segment;
        area += segment+'L'+last+' 94H'+first+'Z';
        segment = '';
      }
      s.data.forEach((v,i) => {
        if (!Number.isFinite(v) || rows[i].gap || times[i]-times[i-1]>gap || times[i]<times[i-1]) finish();
        if (!Number.isFinite(v)) return;
        last = x(i).toFixed(2);
        if (!segment) first = last;
        segment += (segment?'L':'M')+last+' '+y(v).toFixed(2)+'h0.01';
      });
      finish();
      chart.append(svg('path',{d:area,fill:s.stroke,opacity:0.09}),
        svg('path',{d:path,stroke:s.stroke,'stroke-width':1.8,'stroke-linecap':'round','stroke-linejoin':'round',fill:'none','vector-effect':'non-scaling-stroke'}));
      cursors.push(i => { value.textContent = fmt(i == null ? s.data.at(-1) : s.data[i]); });
    }
    chart.append(marker);
    cursors.push(i => {
      when.textContent = i == null ? '最新' : time(i);
      marker.setAttribute('visibility',i == null ? 'hidden':'visible');
      if (i != null) for (const attr of ['x1','x2']) marker.setAttribute(attr,x(i));
    });
    chart.onpointermove = chart.onpointerdown = e => {
      const box = chart.getBoundingClientRect();
      const t = start + span * ((e.clientX-box.left)*400/box.width-4)/392;
      inspect(times.reduce((best,v,i) => Math.abs(v-t)<Math.abs(times[best]-t) ? i : best,0));
    };
    chart.onpointerleave = chart.onpointercancel = () => inspect(null);
    grid.append(card);
  }
  inspect(null);
}

// Both endpoints expose host values with the same units. Older Server records
// store only CPU and used memory at the top level.
function resourceCharts(bytes, pct) {
  const rate = v => bytes(v) + '/s';
  const number = v => v.toFixed(2);
  const teal = '#0d9584', blue = '#487bd7', amber = '#c17b23';
  return {
    cpu: ['CPU 使用率',pct,teal,[['全机',s=>s.host?.cpu_percent ?? s.cpu_percent]],100],
    memory: ['内存',bytes,blue,[['已用',s=>s.host?.memory_used_bytes ?? s.memory_used_bytes],['可用',s=>s.host?.memory_available_bytes,teal]]],
    network: ['网络吞吐',rate,teal,[['接收 ↓',s=>s.host?.net_rx_bytes_per_sec],['发送 ↑',s=>s.host?.net_tx_bytes_per_sec,blue]]],
    disk: ['磁盘占用率',pct,amber,[['最高占用',s=>s.host?.disk_max_used_percent]],100],
    io: ['磁盘 I/O',rate,blue,[['单盘最大读',s=>s.host?.disk_max_read_bytes_per_sec],['单盘最大写',s=>s.host?.disk_max_write_bytes_per_sec,amber]]],
    swap: ['交换空间',bytes,'#8a63c7',[['已用',s=>s.host?.swap_used_bytes]]],
    load: ['系统负载',number,teal,[['1 分钟',s=>s.host?.load_average?.[0]],['5 分钟',s=>s.host?.load_average?.[1],blue],['15 分钟',s=>s.host?.load_average?.[2],amber]]],
    temp: ['最高温度',v=>v.toFixed(1)+' °C','#cd5746',[['传感器',s=>s.host?.max_temperature_celsius]]],
    sampling: ['采集时效',v=>Math.round(v)+' ms',teal,[['采集耗时',s=>s.collection?.duration_ms],['上报时样本年龄',s=>s.collection?.age_ms,blue]]],
    alerts: ['告警与锁定',String,'#cf5345',[['严重检查',s=>s.critical ?? s.checks_critical],['锁定服务',s=>s.fatal ?? s.recovery_fatal,amber]]],
  };
}

// Keep the kernel's core numbering. An unavailable core gets no fill.
function coreMeters(box, cores) {
  box.replaceChildren(...(cores || []).map((v,i) => {
    const item = document.createElement('span');
    item.textContent = '#' + i + '  ' + (v == null ? '—' : v.toFixed(1) + '%');
    if (v != null) {
      item.style.setProperty('--usage', Math.max(0,Math.min(100,v)) + '%');
      item.style.setProperty('--tone', v >= 90 ? '#cf5345' : v >= 75 ? '#c17b23' : '#0d9584');
    }
    return item;
  }));
}
