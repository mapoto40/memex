// TEST DOUBLE of the desktop app's local instance — not product code.
//
// It answers the `/api/v1/desktop/*` contract from memory and proxies every
// other request (WebSocket included) to a real Memex server, adding the
// session it obtained when the UI "connected". The desktop end-to-end suite
// uses it to exercise onboarding, the sync status and conflict resolution
// until the real local instance exists.
//
// Extra endpoints, for the tests only:
//   POST /__double/sync   merge the JSON body into the sync state and announce it
//   GET  /__double/log    what the UI asked the "device" to do (open-folder…)
//   DELETE /api/v1/me is answered here too, so no real account is deleted
//   POST /__double/ai-request   {client_name, remote} a request of an AI
//        client appears in the app, as if its browser had been sent to the
//        device's endpoint. The double has no such endpoint and runs no
//        tunnel: it only plays what the app window is told.
//   POST /__double/local-account   {email, password} of the account on the
//        real server that plays the local instance of Local mode. The UI
//        never sees it: in Local mode the double presents an identity
//        without address and refuses what needs a server.
'use strict';
const http = require('http');
const net = require('net');

function start(upstream, opts = {}) {
  const target = new URL(upstream);
  const state = {
    connected: false,
    cookie: '',
    user: null,
    localFolder: opts.localFolder || '/home/demo/Memex',
    version: '0.1.0-double',
    // The instance offered as "Hosted by OpenMemex": the upstream server.
    hostedUrl: opts.hostedUrl || upstream,
    hostedDown: false,
    mode: null,
    // Local mode: no server; `standIn` is the session that plays the local instance.
    local: false,
    standIn: '',
    offline: false,
    sync: { status: 'idle', last_sync: null, error: null, brains: [] },
    // Local mode: AI access, as the app window is told about it.
    ai: { enabled: false, tunnel: 'off', hostname: null, hasToken: false, requests: [] },
  };
  const log = [];
  const sockets = new Set();

  const now = () => Math.floor(Date.now() / 1000);
  const json = (res, status, body) => {
    const text = JSON.stringify(body);
    res.writeHead(status, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) });
    res.end(text);
  };
  const fail = (res, status, code, message) => json(res, status, { error: { kind: 'invalid', code, message } });
  const readBody = (req) => new Promise((resolve) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks)));
  });
  const view = () => ({
    desktop: true,
    connected: state.connected,
    server_url: state.connected ? upstream : null,
    mode: state.connected ? state.mode : (state.local ? 'local' : null),
    hosted_url: state.hostedUrl,
    user: state.user,
    local_folder: state.localFolder,
    version: state.version,
    // A field the UI does not know: it must be ignored.
    language: 'fr',
    sync: state.sync,
  });
  // Unmasked text frame, server to client.
  const frame = (text) => {
    const payload = Buffer.from(text);
    const head = payload.length < 126 ? Buffer.from([0x81, payload.length])
      : Buffer.from([0x81, 126, payload.length >> 8, payload.length & 255]);
    return Buffer.concat([head, payload]);
  };
  const announce = () => {
    const message = frame(JSON.stringify({ type: 'sync_state', sync: state.sync }));
    for (const s of sockets) { try { s.write(message); } catch (_) {} }
  };
  const AI_PORT = 47821;
  const aiView = () => {
    const on = state.local && state.ai.enabled;
    const tunnel = on ? state.ai.tunnel : 'off';
    const host = tunnel === 'named' ? state.ai.hostname : 'double-tunnel.trycloudflare.com';
    return {
      available: state.local,
      enabled: state.ai.enabled,
      listening: on,
      port: state.ai.enabled ? AI_PORT : null,
      url: on ? `http://127.0.0.1:${AI_PORT}/mcp` : null,
      error: null,
      tunnel: {
        available: true, cloudflared: true, mode: tunnel, status: tunnel === 'off' ? 'off' : 'on',
        url: tunnel === 'off' ? null : `https://${host}/mcp`,
        hostname: state.ai.hostname, has_token: state.ai.hasToken, retrying: false,
      },
      requests: on ? state.ai.requests.filter((r) => r.expires_at > now()) : [],
    };
  };
  const announceAi = () => {
    const message = frame(JSON.stringify({ type: 'ai', ai: aiView() }));
    for (const s of sockets) { try { s.write(message); } catch (_) {} }
  };
  // The app's side of AI access in Local mode.
  async function ai(req, res, rest, body) {
    if (req.method === 'GET' && rest === '') return json(res, 200, aiView());
    if (req.method === 'POST' && rest === '') {
      if (!state.local) return fail(res, 409, 'error-ai-unavailable', 'AI access is for Local mode on a computer');
      state.ai.enabled = !!body.enabled;
      if (!state.ai.enabled) Object.assign(state.ai, { tunnel: 'off', requests: [] });
      return json(res, 200, aiView());
    }
    if (req.method === 'POST' && rest === 'tunnel') {
      if (!state.ai.enabled) return fail(res, 409, 'error-ai-off', 'turn AI access on before opening a tunnel');
      if (body.mode === 'named') {
        const hostname = (body.hostname || state.ai.hostname || '').trim();
        if (!/^[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(hostname)) return fail(res, 400, 'error-tunnel-hostname', 'the public host name of the tunnel is required');
        if (!(body.token || '').trim() && !state.ai.hasToken) return fail(res, 400, 'error-tunnel-token', 'the token of the tunnel is required');
        Object.assign(state.ai, { hostname, hasToken: true });
      }
      state.ai.tunnel = body.mode;
      return json(res, 200, aiView());
    }
    const asked = /^requests\/([^/]+)$/.exec(rest);
    const request = asked && aiView().requests.find((r) => r.id === asked[1]);
    if (asked && !request) return fail(res, 404, 'error-not-found', 'request not found');
    if (request && req.method === 'GET') {
      // The consent of the real core comes from the local instance; here
      // it is put together from the brains of the stand-in account.
      const brains = [];
      for (const b of (await (await upstreamFetch('/api/v1/brains')).json()).brains) {
        const tree = await (await upstreamFetch(`/api/v1/brains/${b.id}/tree`)).json();
        const folders = (tree.entries || []).filter((e) => e.is_dir && !e.path.includes('/'))
          .map((e) => ({ path: e.path, level: 'editor', partial: false }));
        brains.push({ id: b.id, name: b.name, slug: b.slug, root_level: 'editor', folders });
      }
      return json(res, 200, {
        client: { id: 'mcp_double', name: request.client_name, kind: 'dcr', redirect_host: request.redirect_host },
        scope: 'brain:read brain:write', can_write: true, can_create_brains: true,
        user: { name: state.user.name, email: '' }, brains, request,
      });
    }
    if (request && req.method === 'POST') {
      state.ai.requests = state.ai.requests.filter((r) => r.id !== request.id);
      log.push({ call: 'ai-decision', body: { ...body, client_name: request.client_name } });
      announceAi();
      return json(res, 200, { decision: body.approve ? 'approved' : 'refused' });
    }
    return fail(res, 404, 'error-not-found', 'endpoint');
  }

  const upstreamFetch = (path, init = {}) => fetch(upstream + path, {
    ...init,
    headers: { ...(init.headers || {}), cookie: state.cookie, origin: upstream },
  });
  const refreshBrains = async (status) => {
    const res = await upstreamFetch('/api/v1/brains');
    const brains = res.ok ? (await res.json()).brains : [];
    state.sync.brains = brains.map((b) => {
      const known = state.sync.brains.find((k) => k.id === b.id) || {};
      return {
        id: b.id, slug: b.slug, name: b.name, level: b.level,
        status: status || known.status || 'idle',
        pending: known.pending || 0,
        last_sync: status === 'syncing' ? null : (known.last_sync || now()),
        error: null,
        conflicts: known.conflicts || [],
      };
    });
  };
  const finishSync = () => {
    state.sync.status = state.offline ? 'offline' : 'idle';
    state.sync.last_sync = now();
    for (const b of state.sync.brains) { b.status = 'idle'; b.pending = 0; b.last_sync = now(); }
    announce();
  };

  // A conflict is over once its copy is gone (resolved through the file endpoints).
  async function prune() {
    for (const b of state.sync.brains) {
      const kept = [];
      for (const c of b.conflicts || []) {
        const path = c.conflict_path.split('/').map(encodeURIComponent).join('/');
        const res = await upstreamFetch(`/api/v1/brains/${b.slug}/files/${path}`);
        if (res.ok) kept.push(c);
      }
      b.conflicts = kept;
    }
  }

  async function connect(body, res) {
    if (body.mode === 'local') {
      if (state.connected) return fail(res, 409, 'error-already-connected', 'already connected');
      if (!state.standIn) return fail(res, 500, 'error-internal', 'the double has no account to play Local mode with');
      if (!state.local) {
        state.local = true;
        state.cookie = state.standIn;
        state.user = { name: (body.name || '').trim() || 'Local', email: '' };
      }
      return json(res, 200, view());
    }
    const hosted = body.mode === 'hosted';
    if (body.mode && !hosted && body.mode !== 'self_hosted') return fail(res, 400, 'error-invalid', 'unknown mode');
    // The official instance is named by the app; it may not answer.
    if (hosted && state.hostedDown) return fail(res, 503, 'error-server-unreachable', 'The server cannot be reached.');
    let wanted;
    try { wanted = new URL(hosted ? state.hostedUrl : body.server_url); } catch (_) { return fail(res, 400, 'error-invalid', 'server_url is not a URL'); }
    // Only the upstream server exists in this little world.
    if (wanted.host === 'not-memex.test') return fail(res, 502, 'error-server-not-memex', 'This address does not answer like a Memex server.');
    if (wanted.host !== target.host) return fail(res, 502, 'error-network', `Cannot reach ${wanted.host}.`);
    let login;
    if (body.method === 'password') {
      login = await fetch(upstream + '/api/v1/auth/login', {
        method: 'POST', headers: { 'content-type': 'application/json', origin: upstream },
        body: JSON.stringify({ email: body.email, password: body.password }),
      });
    } else if (body.method === 'invitation') {
      login = await fetch(`${upstream}/api/v1/invite/${encodeURIComponent(body.invitation || '')}`, {
        method: 'POST', headers: { 'content-type': 'application/json', origin: upstream },
        body: JSON.stringify({ email: body.email, name: body.name, password: body.password }),
      });
    } else {
      return fail(res, 400, 'error-setup-done', 'This instance is already set up.');
    }
    if (!login.ok) {
      res.writeHead(login.status, { 'content-type': 'application/json' });
      return res.end(await login.text());
    }
    const account = (await login.json()).user;
    state.cookie = (login.headers.getSetCookie() || []).map((c) => c.split(';')[0]).join('; ');
    state.user = { name: account.name, email: account.email };
    state.password = body.password;
    state.mode = wanted.origin === new URL(state.hostedUrl).origin ? 'hosted' : 'self_hosted';
    // From Local mode the real core hands the local brains to the account;
    // here they already live on the server that plays both parts.
    state.local = false;
    state.ai = { enabled: false, tunnel: 'off', hostname: null, hasToken: false, requests: [] };
    state.connected = true;
    // The first sync starts right away and takes a moment.
    state.sync = { status: 'syncing', last_sync: null, error: null, brains: [] };
    await refreshBrains('syncing');
    for (const b of state.sync.brains) b.pending = 12;
    setTimeout(finishSync, opts.firstSyncMs || 1500);
    json(res, 200, view());
  }

  async function desktop(req, res, path) {
    const raw = await readBody(req);
    let body = {};
    try { body = raw.length ? JSON.parse(raw.toString()) : {}; } catch (_) { return fail(res, 400, 'error-invalid', 'bad JSON'); }
    if (path === 'state' && req.method === 'GET') {
      await prune();
      return json(res, 200, view());
    }
    if (path === 'ai' || path.startsWith('ai/')) return ai(req, res, path.slice(3), body);
    if (req.method !== 'POST') return fail(res, 404, 'error-not-found', 'endpoint');
    log.push({ call: path, body });
    switch (path) {
      case 'connect': return connect(body, res);
      case 'disconnect':
        if (state.local) return fail(res, 409, 'error-local-mode', 'There is no server to disconnect from in Local mode.');
        Object.assign(state, { connected: false, cookie: '', user: null, sync: { status: 'idle', last_sync: null, error: null, brains: [] } });
        for (const s of sockets) s.destroy();
        return json(res, 200, view());
      case 'sync':
        if (state.local) return json(res, 200, view());
        if (!state.connected) return fail(res, 409, 'error-invalid', 'not connected');
        if (!state.offline) {
          state.sync.status = 'syncing';
          await refreshBrains();
          announce();
          setTimeout(finishSync, 400);
        }
        return json(res, 200, view());
      case 'open-folder':
        // The local instance answers with the folder; revealing it is the shell's job.
        return json(res, 200, { path: body.brain ? `${state.localFolder}/${body.brain}` : state.localFolder });
      case 'settings':
        if (typeof body.local_folder === 'string') {
          if (!body.local_folder.startsWith('/')) return fail(res, 400, 'error-path-invalid', 'This path is not valid.');
          state.localFolder = body.local_folder;
        }
        return json(res, 200, view());
      default: return fail(res, 404, 'error-not-found', 'endpoint');
    }
  }

  // Features that live on the server: unreachable while offline.
  const needsServer = (path) => /^\/api\/v1\/(users|invitations|admin|me\/authorizations|me\/notifications)/.test(path)
    || /^\/api\/v1\/brains\/[^/]+\/grants/.test(path);

  // What Local mode refuses: everything only a server does. The AI
  // clients of the device are its own to list and revoke.
  const serverOnly = (path, method) => (needsServer(path) && !path.startsWith('/api/v1/me/authorizations'))
    || /^\/api\/v1\/(invite|oauth|password-reset|me\/password)/.test(path)
    || /^\/api\/v1\/brains\/[^/]+\/shares/.test(path)
    || (path === '/api/v1/me' && method === 'DELETE');

  // Local mode: the identity of the device, not the account that plays it.
  async function localMe(req, res) {
    if (req.method === 'PATCH') {
      const body = JSON.parse((await readBody(req)).toString() || '{}');
      if (typeof body.name === 'string' && body.name.trim()) state.user.name = body.name.trim();
    }
    const up = await upstreamFetch('/api/v1/me');
    const me = await up.json();
    me.user = { ...me.user, name: state.user.name, email: '', role: 'member' };
    me.can_create_brain = true;
    return json(res, 200, req.method === 'PATCH' ? { user: me.user } : me);
  }

  async function proxy(req, res) {
    const body = await readBody(req);
    const headers = { ...req.headers, host: target.host, origin: upstream, cookie: state.cookie };
    delete headers.connection;
    const out = http.request({ host: target.hostname, port: target.port, path: req.url, method: req.method, headers }, (up) => {
      const h = { ...up.headers };
      delete h['set-cookie'];
      if (req.url.split('?')[0] === '/api/v1/status') {
        // The local instance adds its own two fields to the status.
        const chunks = [];
        up.on('data', (c) => chunks.push(c));
        up.on('end', () => {
          let status = {};
          try { status = JSON.parse(Buffer.concat(chunks).toString()); } catch (_) {}
          json(res, 200, { ...status, desktop: true, connected: state.connected, local: state.local, setup_required: false });
        });
        return;
      }
      res.writeHead(up.statusCode, h);
      up.pipe(res);
    });
    out.on('error', () => fail(res, 503, 'error-network', 'The server cannot be reached.'));
    out.end(body);
  }

  const server = http.createServer(async (req, res) => {
    const path = req.url.split('?')[0];
    try {
      if (path === '/__double/sync' && req.method === 'POST') {
        const patch = JSON.parse((await readBody(req)).toString() || '{}');
        if (typeof patch.offline === 'boolean') {
          state.offline = patch.offline;
          state.sync.status = patch.offline ? 'offline' : 'idle';
        }
        if (patch.status) state.sync.status = patch.status;
        if ('error' in patch) state.sync.error = patch.error;
        if (typeof patch.last_admin === 'boolean') state.lastAdmin = patch.last_admin;
        if (typeof patch.hosted_down === 'boolean') state.hostedDown = patch.hosted_down;
        for (const b of patch.brains || []) {
          const known = state.sync.brains.find((k) => k.slug === b.slug);
          if (known) Object.assign(known, b);
        }
        announce();
        return json(res, 200, view());
      }
      if (path === '/__double/log') return json(res, 200, log);
      if (path === '/__double/ai-request' && req.method === 'POST') {
        const asked = JSON.parse((await readBody(req)).toString() || '{}');
        const n = state.ai.requests.length + 1;
        const request = {
          id: `double-request-${Date.now()}-${n}`, code: `DBL-00${n}`, client_name: asked.client_name || 'Assistant',
          redirect_host: asked.remote ? 'assistant.example' : '127.0.0.1', remote: !!asked.remote,
          created_at: now(), expires_at: now() + 300,
        };
        if (!state.local || !state.ai.enabled) return fail(res, 409, 'error-ai-off', 'AI access is off');
        state.ai.requests.push(request);
        announceAi();
        return json(res, 200, request);
      }
      if (path === '/__double/local-account' && req.method === 'POST') {
        const login = await fetch(upstream + '/api/v1/auth/login', {
          method: 'POST', headers: { 'content-type': 'application/json', origin: upstream }, body: await readBody(req),
        });
        if (!login.ok) return fail(res, 400, 'error-invalid', 'the stand-in account cannot sign in');
        state.standIn = (login.headers.getSetCookie() || []).map((c) => c.split(';')[0]).join('; ');
        return json(res, 200, {});
      }
      if (state.local && path.startsWith('/api/v1/')) {
        if (serverOnly(path, req.method)) return fail(res, 409, 'error-local-mode', 'This needs a server: in Local mode the notes exist on this device only.');
        if (path === '/api/v1/me' && (req.method === 'GET' || req.method === 'PATCH')) return await localMe(req, res);
      }
      if (path === '/api/v1/me' && req.method === 'DELETE') {
        // Account deletion is only played here: the account on the test server is kept.
        const body = JSON.parse((await readBody(req)).toString() || '{}');
        log.push({ call: 'delete-account', body: { password: body.password ? '(given)' : '' } });
        if (!state.connected) return fail(res, 401, 'error-unauthorized', 'Please sign in.');
        if (body.password !== state.password) return fail(res, 403, 'error-credentials', 'Wrong e-mail or password.');
        if (state.lastAdmin) return fail(res, 409, 'error-last-admin', 'The last administrator cannot be removed or demoted.');
        Object.assign(state, { connected: false, cookie: '', user: null, sync: { status: 'idle', last_sync: null, error: null, brains: [] } });
        for (const s of sockets) s.destroy();
        res.writeHead(204);
        return res.end();
      }
      if (path.startsWith('/api/v1/desktop/')) return await desktop(req, res, path.slice('/api/v1/desktop/'.length));
      if (path.startsWith('/api/v1/') && path !== '/api/v1/status') {
        if (!state.connected && !state.local) return fail(res, 401, 'error-unauthorized', 'Please sign in.');
        if (state.offline && needsServer(path)) return fail(res, 503, 'error-network', 'The server cannot be reached.');
      }
      return await proxy(req, res);
    } catch (e) {
      fail(res, 500, 'error-internal', String(e));
    }
  });

  // The event stream: piped to the server, and kept so sync states can be injected.
  server.on('upgrade', (req, socket, head) => {
    if (!state.connected && !state.local) return socket.destroy();
    const up = net.connect(Number(target.port), target.hostname, () => {
      const headers = { ...req.headers, host: target.host, origin: upstream, cookie: state.cookie };
      const lines = [`${req.method} ${req.url} HTTP/1.1`, ...Object.entries(headers).map(([k, v]) => `${k}: ${v}`), '', ''];
      up.write(lines.join('\r\n'));
      if (head && head.length) up.write(head);
      up.pipe(socket);
      socket.pipe(up);
      sockets.add(socket);
    });
    const close = () => { sockets.delete(socket); socket.destroy(); up.destroy(); };
    up.on('error', close);
    socket.on('error', close);
    socket.on('close', close);
  });

  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve({
      url: `http://127.0.0.1:${server.address().port}`,
      state,
      close: () => { for (const s of sockets) s.destroy(); server.close(); },
    }));
  });
}

module.exports = { start };
