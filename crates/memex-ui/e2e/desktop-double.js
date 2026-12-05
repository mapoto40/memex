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
//   Spaces: the double keeps a list of them, each with the session it got
//        on the upstream server (two accounts of that one server make two
//        spaces; the Local space is played by the stand-in account). A
//        request goes to the space named by `X-Memex-Space`, else to the
//        current one. Copying a brain to another space is played through
//        the API of the server: the real core does it on the disk.
//   POST /__double/local-account   {email, password} of the account on the
//        real server that plays the local instance of Local mode. The UI
//        never sees it: in Local mode the double presents an identity
//        without address and refuses what needs a server.
'use strict';
const http = require('http');
const net = require('net');

function start(upstream, opts = {}) {
  const target = new URL(upstream);
  const noSync = () => ({ status: 'idle', last_sync: null, error: null, brains: [] });
  const state = {
    // Each: { id, name, mode, folder, cookie, user, password, connected, sync }.
    spaces: [],
    current: null,
    moves: [],
    localFolder: opts.localFolder || '/home/demo/Memex',
    version: '0.1.0-double',
    // The instance offered as "Hosted by OpenMemex": the upstream server.
    hostedUrl: opts.hostedUrl || upstream,
    hostedDown: false,
    // `standIn` is the session that plays the Local space.
    standIn: '',
    offline: false,
    // The Local space: AI access, as the app window is told about it.
    ai: { enabled: false, tunnel: 'off', hostname: null, hasToken: false, requests: [] },
  };
  const here = () => state.spaces.find((s) => s.id === state.current) || null;
  const localSpace = () => state.spaces.find((s) => s.mode === 'local') || null;
  const signedIn = (s) => !!s && s.mode !== 'local' && s.connected;
  // What the tests and the rest of the double read about the current space.
  Object.defineProperties(state, {
    connected: { get: () => signedIn(here()) },
    local: { get: () => !!here() && here().mode === 'local' },
    cookie: { get: () => (here() ? here().cookie : '') },
    user: { get: () => (here() ? here().user : null) },
    password: { get: () => (here() ? here().password : '') },
    mode: { get: () => (here() ? here().mode : null) },
    sync: { get: () => (here() ? here().sync : noSync()), set: (v) => { if (here()) here().sync = v; } },
  });
  let serial = 0;
  const addSpace = (space) => {
    serial += 1;
    const taken = (folder) => state.spaces.some((s) => s.folder.toLowerCase() === folder.toLowerCase());
    let folder = space.folder;
    for (let n = 2; taken(folder); n += 1) folder = `${space.folder} ${n}`;
    const added = { connected: false, password: '', sync: noSync(), ...space, id: `space-${serial}`, folder };
    state.spaces.push(added);
    state.current = added.id;
    return added;
  };
  const dropSpace = (space) => {
    state.spaces = state.spaces.filter((s) => s !== space);
    state.moves = state.moves.filter((m) => m.from_space !== space.id && m.to_space !== space.id);
    if (space.mode === 'local') state.ai = { enabled: false, tunnel: 'off', hostname: null, hasToken: false, requests: [] };
    if (state.current === space.id) state.current = state.spaces.length ? state.spaces[0].id : null;
  };
  const spaceView = (s) => ({
    id: s.id, name: s.name, mode: s.mode,
    server_url: s.mode === 'local' ? null : upstream,
    user: s.user, connected: signedIn(s),
    folder: `${state.localFolder}/${s.folder}`,
    status: signedIn(s) ? s.sync.status : 'idle',
    pending: s.sync.brains.reduce((n, b) => n + (b.pending || 0), 0),
    error: s.sync.error,
  });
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
  // The fields about a connection describe the current space, and are
  // empty while it is signed out.
  const view = () => ({
    desktop: true,
    connected: state.connected,
    server_url: state.connected ? upstream : null,
    mode: state.connected || state.local ? state.mode : null,
    hosted_url: state.hostedUrl,
    user: state.connected || state.local ? state.user : null,
    local_folder: here() ? `${state.localFolder}/${here().folder}` : state.localFolder,
    notes_folder: state.localFolder,
    version: state.version,
    // A field the UI does not know: it must be ignored.
    language: 'fr',
    sync: state.connected ? state.sync : noSync(),
    space: state.current,
    spaces: state.spaces.map(spaceView),
    moves: state.moves,
  });
  // Unmasked text frame, server to client.
  const frame = (text) => {
    const payload = Buffer.from(text);
    const head = payload.length < 126 ? Buffer.from([0x81, payload.length])
      : Buffer.from([0x81, 126, payload.length >> 8, payload.length & 255]);
    return Buffer.concat([head, payload]);
  };
  const tell = (event) => {
    const message = frame(JSON.stringify(event));
    for (const s of sockets) { try { s.write(message); } catch (_) {} }
  };
  const announceSpaces = () => tell({ type: 'spaces', space: state.current, spaces: state.spaces.map(spaceView), moves: state.moves });
  const announce = () => {
    tell({ type: 'sync_state', sync: state.sync });
    announceSpaces();
  };
  const AI_PORT = 47821;
  const aiView = () => {
    const on = !!localSpace() && state.ai.enabled;
    const tunnel = on ? state.ai.tunnel : 'off';
    const host = tunnel === 'named' ? state.ai.hostname : 'double-tunnel.trycloudflare.com';
    return {
      available: !!localSpace(),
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
  const announceAi = () => tell({ type: 'ai', ai: aiView() });
  // The app's side of AI access in Local mode.
  async function ai(req, res, rest, body) {
    if (req.method === 'GET' && rest === '') return json(res, 200, aiView());
    if (req.method === 'POST' && rest === '') {
      if (!localSpace()) return fail(res, 409, 'error-ai-unavailable', 'AI access is for Local mode on a computer');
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
      const as = localSpace();
      for (const b of (await (await upstreamFetch('/api/v1/brains', {}, as)).json()).brains) {
        const tree = await (await upstreamFetch(`/api/v1/brains/${b.id}/tree`, {}, as)).json();
        const folders = (tree.entries || []).filter((e) => e.is_dir && !e.path.includes('/'))
          .map((e) => ({ path: e.path, level: 'editor', partial: false }));
        brains.push({ id: b.id, name: b.name, slug: b.slug, root_level: 'editor', folders });
      }
      return json(res, 200, {
        client: { id: 'mcp_double', name: request.client_name, kind: 'dcr', redirect_host: request.redirect_host },
        scope: 'brain:read brain:write', can_write: true, can_create_brains: true,
        user: { name: as.user.name, email: '' }, brains, request,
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

  const upstreamFetch = (path, init = {}, space = here()) => fetch(upstream + path, {
    ...init,
    headers: { ...(init.headers || {}), cookie: space ? space.cookie : '', origin: upstream },
  });
  const refreshBrains = async (status, space = here()) => {
    const res = await upstreamFetch('/api/v1/brains', {}, space);
    const brains = res.ok ? (await res.json()).brains : [];
    space.sync.brains = brains.map((b) => {
      const known = space.sync.brains.find((k) => k.id === b.id) || {};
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
  const finishSync = (space = here()) => {
    if (!space || !state.spaces.includes(space)) return;
    space.sync.status = state.offline ? 'offline' : 'idle';
    space.sync.last_sync = now();
    for (const b of space.sync.brains) { b.status = 'idle'; b.pending = 0; b.last_sync = now(); }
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
      if (!state.standIn) return fail(res, 500, 'error-internal', 'the double has no account to play Local mode with');
      // One Local space is all a device has: asking again shows it.
      if (localSpace()) state.current = localSpace().id;
      else addSpace({ name: 'Local', mode: 'local', folder: 'Local', cookie: state.standIn, user: { name: (body.name || '').trim() || 'Local', email: '' } });
      announceSpaces();
      return json(res, 200, view());
    }
    // Signing in again to a space: only on its server, only as its account.
    const again = body.space ? state.spaces.find((s) => s.id === body.space) : null;
    if (body.space && !again) return fail(res, 409, 'error-space-gone', 'this space no longer exists');
    if (again && signedIn(again)) return fail(res, 409, 'error-already-connected', 'this space is already signed in');
    const hosted = again ? again.mode === 'hosted' : body.mode === 'hosted';
    if (body.mode && !hosted && body.mode !== 'self_hosted') return fail(res, 400, 'error-invalid', 'unknown mode');
    // The official instance is named by the app; it may not answer.
    if (hosted && state.hostedDown) return fail(res, 503, 'error-server-unreachable', 'The server cannot be reached.');
    let wanted;
    try { wanted = new URL(hosted ? state.hostedUrl : (again ? upstream : body.server_url)); } catch (_) { return fail(res, 400, 'error-invalid', 'server_url is not a URL'); }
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
    const cookie = (login.headers.getSetCookie() || []).map((c) => c.split(';')[0]).join('; ');
    const logout = () => fetch(upstream + '/api/v1/auth/logout', { method: 'POST', headers: { cookie, origin: upstream } }).catch(() => {});
    const same = (s) => s.mode !== 'local' && s.user && s.user.email === account.email;
    if (again && !same(again)) {
      await logout();
      return fail(res, 409, 'error-space-account', 'this space belongs to another account');
    }
    // An account has one space on a server: any other account gets its own.
    const known = again || state.spaces.find(same);
    if (known && known !== again && signedIn(known)) {
      await logout();
      return fail(res, 409, 'error-already-connected', 'this account is already connected on this device');
    }
    // The official instance is itself, however its address was given.
    const official = wanted.origin === new URL(state.hostedUrl).origin;
    const mode = official ? 'hosted' : 'self_hosted';
    const space = known || addSpace({
      name: official ? 'OpenMemex' : wanted.host, mode, folder: wanted.host.replace(/[^A-Za-z0-9._-]+/g, '-'),
      user: { name: account.name, email: account.email },
    });
    Object.assign(space, { cookie, password: body.password, connected: true, user: { name: account.name, email: account.email } });
    state.current = space.id;
    // The first sync starts right away and takes a moment.
    space.sync = { status: 'syncing', last_sync: null, error: null, brains: [] };
    await refreshBrains('syncing', space);
    for (const b of space.sync.brains) b.pending = 12;
    setTimeout(() => finishSync(space), opts.firstSyncMs || 1500);
    announceSpaces();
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
      case 'disconnect': {
        // Signs a space out: it stays, with its notes. With
        // `remove_local_data` it leaves the device (its notes are moved
        // aside by the real core, never deleted).
        const space = body.space ? state.spaces.find((s) => s.id === body.space) : here();
        if (!space) return json(res, 200, view());
        if (space.mode === 'local') return fail(res, 409, 'error-local-mode', 'There is no server to disconnect from in Local mode.');
        if (body.remove_local_data) return removeSpace(space, res);
        signOut(space);
        return json(res, 200, view());
      }
      case 'spaces/current': {
        const space = state.spaces.find((s) => s.id === body.space);
        if (!space) return fail(res, 409, 'error-space-gone', 'this space no longer exists');
        state.current = space.id;
        for (const s of sockets) s.destroy();
        return json(res, 200, view());
      }
      case 'spaces/remove': {
        const space = state.spaces.find((s) => s.id === body.space);
        if (!space) return fail(res, 409, 'error-space-gone', 'this space no longer exists');
        return removeSpace(space, res);
      }
      case 'moves': return startMove(body, res);
      case 'sync': {
        // Every space that is signed in syncs, each on its own.
        const syncing = state.offline ? [] : state.spaces.filter(signedIn);
        for (const space of syncing) {
          space.sync.status = 'syncing';
          await refreshBrains(undefined, space);
          setTimeout(() => finishSync(space), 400);
        }
        if (syncing.length) announce();
        return json(res, 200, view());
      }
      case 'open-folder': {
        // The local instance answers with the folder; revealing it is the shell's job.
        const root = here() ? `${state.localFolder}/${here().folder}` : state.localFolder;
        return json(res, 200, { path: body.brain ? `${root}/${body.brain}` : root });
      }
      case 'settings':
        if (typeof body.local_folder === 'string') {
          if (!body.local_folder.startsWith('/')) return fail(res, 400, 'error-path-invalid', 'This path is not valid.');
          state.localFolder = body.local_folder;
        }
        return json(res, 200, view());
      default: {
        const dismissed = /^moves\/([^/]+)\/dismiss$/.exec(path);
        if (dismissed) {
          const move = state.moves.find((m) => m.id === dismissed[1]);
          if (move && (move.stage === 'copying' || move.stage === 'uploading')) return fail(res, 409, 'error-move-unfinished', 'this copy is still running');
          state.moves = state.moves.filter((m) => m !== move);
          announceSpaces();
          return json(res, 200, view());
        }
        return fail(res, 404, 'error-not-found', 'endpoint');
      }
    }
  }

  function signOut(space) {
    Object.assign(space, { connected: false, cookie: '', sync: noSync() });
    if (space.id === state.current) for (const s of sockets) s.destroy();
    announceSpaces();
  }
  function removeSpace(space, res) {
    const shown = space.id === state.current;
    dropSpace(space);
    if (shown) for (const s of sockets) s.destroy();
    announceSpaces();
    return json(res, 200, view());
  }

  // Copies a brain to another space: a new brain there, every file, then
  // the check. The source only goes when asked, and only from the Local
  // space.
  async function startMove(body, res) {
    const from = body.from ? state.spaces.find((s) => s.id === body.from) : here();
    const to = state.spaces.find((s) => s.id === body.to);
    if (!from || !to || from === to) return fail(res, 409, 'error-space-gone', 'this space no longer exists');
    const usable = (s) => s.mode === 'local' || signedIn(s);
    if (!usable(from) || !usable(to)) return fail(res, 409, 'error-not-connected', 'sign in to the space first');
    const take = body.mode === 'move';
    if (take && from.mode !== 'local') return fail(res, 409, 'error-move-source-server', 'a brain that lives on a server can be copied, not moved');
    const brains = (await (await upstreamFetch('/api/v1/brains', {}, from)).json()).brains || [];
    const brain = brains.find((b) => b.id === body.brain || b.slug === body.brain);
    if (!brain) return fail(res, 404, 'error-not-found', 'brain not found');
    if (brain.level !== 'owner') return fail(res, 403, 'error-move-not-owner', 'only the owner of a brain can copy it to another space');
    if (brain.encrypted) return fail(res, 409, 'error-move-encrypted', 'an encrypted brain cannot be copied to another space');
    if (state.moves.some((m) => m.from_brain === brain.id && m.to_space === to.id && m.stage !== 'done' && m.stage !== 'failed')) {
      return fail(res, 409, 'error-move-unfinished', 'this brain is already being copied to this space');
    }
    // The target says no before anything is done.
    const created = await upstreamFetch('/api/v1/brains', {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: brain.name }),
    }, to);
    if (!created.ok) {
      const refusal = await created.json().catch(() => ({}));
      const code = (refusal.error || {}).code === 'error-quota-brains' ? 'error-adopt-quota-brains' : 'error-adopt-not-allowed';
      return fail(res, 409, code, 'the space cannot take this brain');
    }
    const copy = (await created.json()).brain;
    serial += 1;
    const move = {
      id: `move-${serial}`, name: brain.name, from_space: from.id, to_space: to.id, to_slug: copy.slug,
      remove_source: take, stage: 'copying', error: null, from_brain: brain.id,
    };
    state.moves.push(move);
    announceSpaces();
    json(res, 200, view());
    const step = (stage, error = null) => { Object.assign(move, { stage, error }); announceSpaces(); };
    try {
      const tree = await (await upstreamFetch(`/api/v1/brains/${brain.id}/tree`, {}, from)).json();
      const files = (tree.entries || []).filter((e) => !e.is_dir);
      const at = (id, file) => `/api/v1/brains/${id}/files/${file.path.split('/').map(encodeURIComponent).join('/')}`;
      for (const file of files) {
        const bytes = Buffer.from(await (await upstreamFetch(at(brain.id, file), {}, from)).arrayBuffer());
        const put = await upstreamFetch(at(copy.id, file), { method: 'PUT', headers: { 'content-type': 'application/octet-stream' }, body: bytes }, to);
        if (!put.ok) throw new Error('error-move-verify');
      }
      await new Promise((done) => setTimeout(done, opts.moveMs || 600));
      step('uploading');
      await new Promise((done) => setTimeout(done, opts.moveMs || 600));
      const there = await (await upstreamFetch(`/api/v1/brains/${copy.id}/tree`, {}, to)).json();
      const got = new Map((there.entries || []).filter((e) => !e.is_dir).map((e) => [e.path, e.hash]));
      if (files.some((f) => got.get(f.path) !== f.hash)) throw new Error('error-move-verify');
      if (take) await upstreamFetch(`/api/v1/brains/${brain.id}`, { method: 'DELETE' }, from);
      if (signedIn(to)) await refreshBrains(undefined, to);
      step('done');
    } catch (e) {
      step('failed', /^error-/.test(e.message) ? e.message : 'error-internal');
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
  async function localMe(req, res, space) {
    if (req.method === 'PATCH') {
      const body = JSON.parse((await readBody(req)).toString() || '{}');
      if (typeof body.name === 'string' && body.name.trim()) space.user.name = body.name.trim();
    }
    const up = await upstreamFetch('/api/v1/me', {}, space);
    const me = await up.json();
    me.user = { ...me.user, name: space.user.name, email: '', role: 'member' };
    me.can_create_brain = true;
    return json(res, 200, req.method === 'PATCH' ? { user: me.user } : me);
  }

  async function proxy(req, res, space) {
    const body = await readBody(req);
    const headers = { ...req.headers, host: target.host, origin: upstream, cookie: space ? space.cookie : '' };
    delete headers.connection;
    delete headers['x-memex-space'];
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
          json(res, 200, { ...status, desktop: true, connected: signedIn(space), local: !!space && space.mode === 'local', setup_required: false });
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
        if (!localSpace() || !state.ai.enabled) return fail(res, 409, 'error-ai-off', 'AI access is off');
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
      if (path.startsWith('/api/v1/desktop/')) return await desktop(req, res, path.slice('/api/v1/desktop/'.length));
      // The space a request is for: the one it names, else the current
      // one. A space that left never has its requests land in another.
      const named = req.headers['x-memex-space'];
      const space = named ? state.spaces.find((s) => s.id === named) : here();
      if (named && !space) return fail(res, 409, 'error-space-gone', 'this space no longer exists');
      const local = !!space && space.mode === 'local';
      if (local && path.startsWith('/api/v1/')) {
        if (serverOnly(path, req.method)) return fail(res, 409, 'error-local-mode', 'This needs a server: in Local mode the notes exist on this device only.');
        if (path === '/api/v1/me' && (req.method === 'GET' || req.method === 'PATCH')) return await localMe(req, res, space);
      }
      if (path === '/api/v1/me' && req.method === 'DELETE') {
        // Account deletion is only played here: the account on the test server is kept.
        const body = JSON.parse((await readBody(req)).toString() || '{}');
        log.push({ call: 'delete-account', body: { password: body.password ? '(given)' : '' } });
        if (!signedIn(space)) return fail(res, 401, 'error-unauthorized', 'Please sign in.');
        if (body.password !== space.password) return fail(res, 403, 'error-credentials', 'Wrong e-mail or password.');
        if (state.lastAdmin) return fail(res, 409, 'error-last-admin', 'The last administrator cannot be removed or demoted.');
        // The account is gone: its space is signed out, and stays.
        signOut(space);
        res.writeHead(204);
        return res.end();
      }
      if (path.startsWith('/api/v1/') && path !== '/api/v1/status') {
        if (!signedIn(space) && !local) return fail(res, 401, 'error-unauthorized', 'Please sign in.');
        if (state.offline && !local && needsServer(path)) return fail(res, 503, 'error-network', 'The server cannot be reached.');
      }
      return await proxy(req, res, space);
    } catch (e) {
      fail(res, 500, 'error-internal', String(e));
    }
  });

  // The event stream: piped to the server, and kept so sync states can be injected.
  server.on('upgrade', (req, socket, head) => {
    if (!state.connected && !state.local) return socket.destroy();
    const cookie = state.cookie;
    const up = net.connect(Number(target.port), target.hostname, () => {
      const headers = { ...req.headers, host: target.host, origin: upstream, cookie };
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
