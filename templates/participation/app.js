(() => {
  const params = new URL(location.href).searchParams;
  const endpoint = new URL(params.get('ws') || '/ws', location.href);
  if (endpoint.protocol === 'http:') endpoint.protocol = 'ws:';
  if (endpoint.protocol === 'https:') endpoint.protocol = 'wss:';
  endpoint.searchParams.set('participation', '1');

  const raw = params.get('maxQueue');
  const maxQueue = /^-?\d+$/.test(raw) ? Math.max(1, Math.min(20, Number(raw))) : 8;
  const card = document.querySelector('main');
  const encoder = new TextEncoder();
  let current = null;

  function validList(names, total) {
    return Number.isSafeInteger(total) && total >= 0 && Array.isArray(names)
      && names.length === Math.min(total, 20)
      && names.every(name => typeof name === 'string' && name.trim() && encoder.encode(name).length <= 128);
  }

  function section(id, names, total, limit) {
    const rows = names.slice(0, limit).map(name => {
      const row = document.createElement('li');
      const label = document.createElement('bdi');
      label.textContent = name;
      row.append(label);
      return row;
    });
    document.getElementById(id).replaceChildren(...rows);
    document.getElementById(id + '-total').textContent = total + ' 人';
    const remaining = total - rows.length;
    document.getElementById(id + '-note').textContent =
      !total ? 'なし' : remaining ? 'ほか ' + remaining + ' 人' : '';
  }

  function render() {
    card.hidden = !current;
    if (!current) {
      section('active', [], 0, 0);
      section('waiting', [], 0, 0);
      return;
    }
    // 見出し・余白と両方の「ほか」を確保。高いソースのみ待機枠を拡張。
    const height = window.innerHeight;
    const [active, waiting] = height >= 600 ? [6, 8 + Math.floor((height - 600) / 28)]
      : height >= 440 ? [3, 5] : height >= 340 ? [2, 3] : [1, 1];
    section('active', current.active, current.activeTotal, active);
    section('waiting', current.waiting, current.waitingTotal, Math.min(waiting, maxQueue));
  }

  let delay = 1000;
  let retry;
  function reconnect() {
    current = null;
    render();
    clearTimeout(retry);
    retry = setTimeout(connect, delay);
    delay = Math.min(30000, delay * 2);
  }

  function connect() {
    let socket;
    try {
      socket = new WebSocket(endpoint.href);
    } catch {
      reconnect();
      return;
    }
    socket.onclose = reconnect;
    socket.onmessage = ({ data }) => {
      if (typeof data !== 'string' || data.length > 32768 || data.startsWith('[')
          || encoder.encode(data).length > 32768) return;
      let state;
      try {
        state = JSON.parse(data)?.participation;
      } catch {
        return;
      }
      if (typeof state?.open !== 'boolean'
          || !validList(state.active, state.activeTotal)
          || !validList(state.waiting, state.waitingTotal)
          || (!state.open && (state.activeTotal || state.waitingTotal))) return;
      delay = 1000;
      current = state.open && (state.activeTotal || state.waitingTotal) ? state : null;
      render();
    };
  }

  window.addEventListener('resize', render);
  connect();
})();
