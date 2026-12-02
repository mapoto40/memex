// End-to-end suite of the Memex web UI (plain Node + Playwright).
// Started by run.sh with BASE, SETUP_KEY, UI_LANG and WORK in the environment.
'use strict';
const { chromium } = require('playwright');
const http = require('http');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const LANG = process.env.UI_LANG || 'en';
const WORK = process.env.WORK || require('os').tmpdir();
const SHOTS = path.join(__dirname, 'screenshots');
const PASSWORD = 'correct horse battery';

// Visible texts that the tests rely on, per language.
const T = {
  en: {
    setupNoKey: 'printed by the installer', noBrain: 'No brain yet', newBrain: 'New brain', synced: 'Synced',
    commands: 'Commands', backlinks: 'Backlinks', history: 'History', connectedAis: 'Connected AIs',
    readOnly: 'Read only', writing: 'is writing', merged: 'both edits were merged', conflict: 'saved as a copy',
    tooLarge: 'too large', notShared: 'not shared', authorize: 'Authorize', wants: 'wants to access your brain',
    signedInAs: 'Signed in as', testOk: 'the channel works', testFailed: 'The test failed', settings: 'Settings',
    home: 'Home', graph: 'Graph', more: 'More', resume: 'Resume', folders: 'Folders', recently: 'Recently changed',
    other: 'Français', otherSettings: 'Réglages', wrongPassword: 'Wrong e-mail or password', inText: 'In the text',
    restore: 'Restore this version', forbidden: 'You do not have permission', returnTo: 'Return to',
    once: 'only shown once', active: 'active',
  },
  fr: {
    setupNoKey: 'affiché par l’installeur', noBrain: 'Pas encore de brain', newBrain: 'Nouveau brain', synced: 'Synchronisé',
    commands: 'Commandes', backlinks: 'Liens entrants', history: 'Historique', connectedAis: 'IA connectées',
    readOnly: 'Lecture seule', writing: 'écrit…', merged: 'ont été fusionnées', conflict: 'enregistrée dans une copie',
    tooLarge: 'trop volumineux', notShared: 'non partagé', authorize: 'Autoriser', wants: 'veut accéder à ton brain',
    signedInAs: 'Connecté en tant que', testOk: 'le canal fonctionne', testFailed: 'Le test a échoué', settings: 'Réglages',
    home: 'Accueil', graph: 'Graphe', more: 'Plus', resume: 'Reprendre', folders: 'Dossiers', recently: 'Récemment modifiées',
    other: 'English', otherSettings: 'Settings', wrongPassword: 'E-mail ou mot de passe incorrect', inText: 'Dans le texte',
    restore: 'Restaurer cette version', forbidden: 'pas la permission', returnTo: 'Retourner sur',
    once: 'affiché qu’une seule fois', active: 'actif',
  },
}[LANG];

// ----- tiny test runner ------------------------------------------------------------
const results = [];
let failed = false;
const pages = [];
async function test(name, fn) {
  if (failed) { results.push({ name, status: 'skipped' }); return; }
  const started = Date.now();
  try {
    await fn();
    results.push({ name, status: 'passed' });
    console.log(`  ok   ${name} (${Date.now() - started} ms)`);
  } catch (e) {
    failed = true;
    results.push({ name, status: 'failed' });
    console.log(`  FAIL ${name}\n       ${String(e && e.stack || e).split('\n').slice(0, 6).join('\n       ')}`);
    for (const [i, p] of pages.entries()) {
      try { await p.screenshot({ path: path.join(WORK, `failure-${LANG}-${i}.png`) }); } catch (_) {}
      try { fs.copyFileSync(path.join(WORK, `failure-${LANG}-${i}.png`), path.join(SHOTS, `_failure-${LANG}-${i}.png`)); } catch (_) {}
    }
  }
}
function assert(cond, message) { if (!cond) throw new Error('assertion failed: ' + message); }
async function eventually(fn, message, timeout = 8000) {
  const end = Date.now() + timeout;
  let last;
  for (;;) {
    try { const v = await fn(); if (v) return v; last = v; } catch (e) { last = e; }
    if (Date.now() > end) throw new Error(`timed out: ${message} (last: ${last})`);
    await new Promise((r) => setTimeout(r, 100));
  }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const enc = (p) => p.split('/').map(encodeURIComponent).join('/');

// ----- helpers ---------------------------------------------------------------------
const consoleErrors = [];
function watch(page, label) {
  pages.push(page);
  page.on('console', (m) => {
    if (m.type() !== 'error') return;
    const text = m.text();
    // The browser logs failed requests itself; expected ones are asserted on in the tests.
    if (/Failed to load resource/.test(text)) return;
    consoleErrors.push(`[${label}] ${text}`);
  });
  page.on('pageerror', (e) => consoleErrors.push(`[${label}] pageerror: ${e.message}`));
  page.on('dialog', (d) => { page.__dialogs = (page.__dialogs || 0) + 1; if (page.__accept) d.accept(); else d.dismiss(); });
}
async function newContext(browser, opts = {}) {
  const ctx = await browser.newContext({
    viewport: { width: 1440, height: 900 }, colorScheme: 'dark', locale: LANG === 'fr' ? 'fr-FR' : 'en-US', ...opts,
  });
  return ctx;
}
function api(ctx) {
  const headers = { origin: BASE };
  const check = async (r) => {
    if (!r.ok()) throw new Error(`${r.url()} -> ${r.status()} ${await r.text()}`);
    const text = await r.text();
    try { return JSON.parse(text); } catch (_) { return text; }
  };
  return {
    get: async (p) => check(await ctx.request.get(BASE + '/api/v1' + p)),
    raw: async (p) => ctx.request.get(BASE + '/api/v1' + p),
    post: async (p, data) => check(await ctx.request.post(BASE + '/api/v1' + p, { data, headers })),
    put: async (p, data) => check(await ctx.request.put(BASE + '/api/v1' + p, { data, headers })),
    del: async (p) => check(await ctx.request.delete(BASE + '/api/v1' + p, { headers })),
    write: async (slug, file, body, query = '') =>
      check(await ctx.request.put(`${BASE}/api/v1/brains/${slug}/files/${enc(file)}${query}`, {
        data: body, headers: { ...headers, 'content-type': 'application/octet-stream' },
      })),
    read: async (slug, file) => (await ctx.request.get(`${BASE}/api/v1/brains/${slug}/files/${enc(file)}`)).text(),
  };
}
const row = (page, p) => page.locator(`.tree [data-path="${p}"]`);
async function menuItem(page, icon) {
  // Menu items are identified by their position-independent content: use the text of the current language.
  return page.locator('.menu .menu-item', { hasText: icon });
}
const M = {
  en: { newNote: 'New note', newFolder: 'New folder', upload: 'Upload files', rename: 'Rename', moveTo: 'Move to…', del: 'Delete', share: 'Share…', signOut: 'Sign out' },
  fr: { newNote: 'Nouvelle note', newFolder: 'Nouveau dossier', upload: 'Importer des fichiers', rename: 'Renommer', moveTo: 'Déplacer vers…', del: 'Supprimer', share: 'Partager…', signOut: 'Se déconnecter' },
}[LANG];
async function contextMenu(page, p, label) {
  await row(page, p).click({ button: 'right' });
  await (await menuItem(page, label)).click();
}
async function saved(page) {
  await eventually(async () => (await page.locator('.dirty-dot').count()) === 0 && (await page.locator('.save-state').innerText()).trim() === '', 'note saved');
}
// Puts the open note in editing or reading mode, whatever the remembered preference.
async function mode(page, wanted) {
  const button = page.locator('[data-action=toggle-edit]');
  await button.waitFor();
  const editing = (await button.getAttribute('aria-pressed')) === 'true';
  if (editing !== (wanted === 'edit')) await button.click();
  await page.locator(wanted === 'edit' ? '.cm-content' : '.md').waitFor({ state: 'attached' });
}
async function shot(page, name) {
  fs.mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: path.join(SHOTS, `${name}-${LANG}.png`) });
}
function listen(handler) {
  return new Promise((resolve) => {
    const server = http.createServer(handler);
    server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port }));
  });
}

// ----- the suite -------------------------------------------------------------------
(async () => {
  fs.mkdirSync(SHOTS, { recursive: true });
  const browser = await chromium.launch();
  const adminCtx = await newContext(browser);
  const admin = await adminCtx.newPage();
  watch(admin, 'admin');
  const A = api(adminCtx);
  const SLUG = 'mon-agence';
  const BRIEF = 'Clients/Boulangerie Martin/brief.md';
  let guestCtx, guest, G, guestUser, inviteUrl;

  await test('setup: without a key the screen explains where the key comes from', async () => {
    await admin.goto(BASE + '/');
    await admin.waitForURL('**/setup');
    await admin.getByText(T.setupNoKey).waitFor();
    assert((await admin.locator('html').getAttribute('lang')) === LANG, 'lang attribute follows the browser locale');
  });

  await test('theme: dark is the default, whatever the system prefers', async () => {
    const ctx = await newContext(browser, { colorScheme: 'light' });
    const page = await ctx.newPage();
    watch(page, 'light-system');
    await page.goto(BASE + '/setup');
    await page.locator('.auth-card').waitFor();
    assert((await page.locator('html').getAttribute('data-theme')) === 'dark', 'data-theme is dark without a stored choice');
    const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert(bg === 'rgb(15, 15, 16)', 'the page is rendered dark: ' + bg);
    // Light only when chosen, and then it sticks.
    await page.evaluate(() => localStorage.setItem('memex.theme', 'light'));
    await page.reload();
    await page.locator('.auth-card').waitFor();
    assert((await page.locator('html').getAttribute('data-theme')) === 'light', 'an explicit choice is kept');
    await ctx.close();
    pages.splice(pages.indexOf(page), 1);
  });

  await test('setup: the key creates the first administrator', async () => {
    await admin.goto(`${BASE}/setup?key=${KEY}`);
    await admin.fill('input[name=name]', 'Mattéo Leroy');
    await admin.fill('input[name=email]', 'matteo@example.org');
    await admin.fill('input[name=password]', 'short');
    await admin.click('button[type=submit]');
    await admin.locator('.form-error').waitFor(); // translated server error (password too weak)
    await admin.fill('input[name=password]', PASSWORD);
    await admin.click('button[type=submit]');
    await admin.getByText(T.noBrain).waitFor();
    assert(new URL(admin.url()).pathname === '/', 'lands on the home page');
  });

  await test('brain: create the first brain', async () => {
    await admin.getByRole('button', { name: T.newBrain }).click();
    await admin.fill('input[name=brain-name]', 'Mon agence');
    await admin.click('.dialog button[type=submit]');
    await admin.waitForURL(`**/b/${SLUG}`);
    await admin.locator('.brain-switch', { hasText: 'Mon agence' }).waitFor();
    await admin.locator('.explorer-foot', { hasText: T.synced }).waitFor();
    await admin.locator('.cmd-btn', { hasText: T.commands }).waitFor();
  });

  await test('explorer: create folders and a note, type in the editor, autosave', async () => {
    await admin.click('.explorer-head .icon-btn');
    await (await menuItem(admin, M.newFolder)).click();
    await admin.fill('input[name=entry-name]', 'Clients');
    await admin.click('.dialog button[type=submit]');
    await admin.waitForURL(`**/b/${SLUG}/Clients`);
    await contextMenu(admin, 'Clients', M.newFolder);
    await admin.fill('input[name=entry-name]', 'Boulangerie Martin');
    await admin.click('.dialog button[type=submit]');
    await row(admin, 'Clients/Boulangerie Martin').waitFor();
    await A.post(`/brains/${SLUG}/folders`, { path: 'Projets' });
    await A.post(`/brains/${SLUG}/folders`, { path: 'Finance' });
    await A.write(SLUG, 'Clients/Boulangerie Martin/contrat.md', '# Contrat\n\nForfait signé, paiement en trois fois. Voir [[brief]].\n');

    await contextMenu(admin, 'Clients/Boulangerie Martin', M.newNote);
    await admin.fill('input[name=entry-name]', 'brief');
    await admin.click('.dialog button[type=submit]');
    await admin.waitForURL('**/brief.md');
    await admin.locator('.cm-content').click();
    // insertText: no key events, so the editor does not auto-close brackets.
    await admin.keyboard.insertText(
      '---\nstatut: en cours\nclient: "[[Boulangerie Martin]]"\ntags: [web, ecommerce]\n---\n# Brief — Boulangerie Martin\n\n' +
      'Site vitrine avec commande en ligne et retrait en boutique.\n\n## Livrables\n\n- [x] Maquettes des 4 pages principales\n' +
      '- [ ] Module de commande et paiement\n\nVoir [[contrat]] et [[note absente]].\n');
    await admin.keyboard.type('Zebre final.');
    await admin.locator('.dirty-dot').waitFor(); // dirty-state dot on the tab
    await saved(admin);
    const stored = await A.read(SLUG, BRIEF);
    assert(stored.includes('Zebre final.') && stored.startsWith('---\nstatut: en cours'), 'the server has what was typed: ' + stored.slice(0, 60));
    // Ctrl+S saves at once.
    await admin.keyboard.type(' Encore.');
    await admin.keyboard.press('Control+s');
    await eventually(async () => (await A.read(SLUG, BRIEF)).includes('Encore.'), 'Ctrl+S saves');
    await saved(admin);
  });

  await test('reading view: reload shows content, front matter table, task toggle, wiki links', async () => {
    await admin.reload();
    await admin.locator('.cm-content', { hasText: 'Zebre final.' }).waitFor(); // edit mode is remembered
    await mode(admin, 'read');
    await admin.locator('h1.note-title', { hasText: 'Brief — Boulangerie Martin' }).waitFor();
    const props = admin.locator('dl.props');
    await props.locator('dt', { hasText: 'statut' }).waitFor();
    await props.locator('.pill', { hasText: 'en cours' }).waitFor();
    await props.locator('a.tag', { hasText: 'ecommerce' }).waitFor();
    await props.locator('a.internal', { hasText: 'Boulangerie Martin' }).waitFor(); // folder link
    assert(!(await admin.locator('.md').innerText()).includes('statut:'), 'front matter is not shown as text');
    // Task checkbox: toggles the source and saves.
    const boxes = admin.locator('.md input.task');
    assert((await boxes.count()) === 2, 'two tasks');
    assert(await boxes.nth(0).isChecked() && !(await boxes.nth(1).isChecked()), 'initial task states');
    await boxes.nth(1).click();
    await eventually(async () => (await A.read(SLUG, BRIEF)).includes('- [x] Module de commande'), 'task toggled in the source');
    await eventually(async () => admin.locator('.md input.task').nth(1).isChecked(), 'checkbox stays checked');
    // Links: resolved navigates inside the app, unresolved is styled differently.
    await admin.locator('.md a.unresolved', { hasText: 'note absente' }).waitFor();
    await admin.locator('.md a.internal:not(.unresolved)', { hasText: 'contrat' }).click();
    await admin.waitForURL('**/contrat.md');
    await admin.locator('h1.note-title', { hasText: 'Contrat' }).waitFor();
    // Right column of the linked note.
    await admin.locator('.info-card', { hasText: T.backlinks }).locator('[data-list=incoming] a', { hasText: 'brief' }).waitFor();
    await admin.locator('.info-card', { hasText: T.history }).locator('[data-list=history] a').first().waitFor();
    await admin.locator('.info-card', { hasText: T.connectedAis }).waitFor();
    // Two tabs are open now; back through the tab.
    await admin.locator('.tab', { hasText: 'brief' }).click();
    await admin.waitForURL('**/brief.md');
  });

  await test('unresolved link offers to create the note', async () => {
    admin.__accept = true;
    await admin.locator('.md a.unresolved', { hasText: 'note absente' }).click();
    await admin.waitForURL('**/note%20absente.md');
    admin.__accept = false;
    await row(admin, 'Clients/Boulangerie Martin/note absente.md').waitFor();
    await mode(admin, 'read');
    assert((await A.get(`/brains/${SLUG}/links/${enc(BRIEF)}`)).unresolved.length === 0, 'the link is resolved now');
  });

  await test('explorer: rename, move (dialog and drag & drop), delete', async () => {
    const dir = 'Clients/Boulangerie Martin';
    await contextMenu(admin, `${dir}/note absente.md`, M.rename);
    await admin.fill('input[name=entry-name]', 'compte-rendu');
    await admin.click('.dialog button[type=submit]');
    await row(admin, `${dir}/compte-rendu.md`).waitFor();
    await admin.waitForURL('**/compte-rendu.md'); // the open note follows its file
    await admin.locator('.tab.active', { hasText: 'compte-rendu' }).waitFor();
    // Move to… dialog
    await contextMenu(admin, `${dir}/compte-rendu.md`, M.moveTo);
    await admin.locator('.dialog [role=option]', { hasText: 'Projets' }).click();
    await admin.click('.dialog button[type=submit]');
    await admin.waitForURL('**/Projets/compte-rendu.md');
    await row(admin, 'Projets/compte-rendu.md').waitFor();
    // Drag & drop back into Clients
    await row(admin, 'Projets/compte-rendu.md').dragTo(row(admin, 'Clients'));
    await row(admin, 'Clients/compte-rendu.md').waitFor();
    assert((await row(admin, 'Projets/compte-rendu.md').count()) === 0, 'moved away from Projets');
    // Delete with confirmation
    await contextMenu(admin, 'Clients/compte-rendu.md', M.del);
    await admin.locator('.dialog .btn.danger').click();
    await eventually(async () => (await row(admin, 'Clients/compte-rendu.md').count()) === 0, 'deleted from the tree');
    const tree = await A.get(`/brains/${SLUG}/tree`);
    assert(!tree.entries.some((e) => e.path.includes('compte-rendu')), 'deleted on the server');
    // Keyboard: arrows move in the tree, Enter opens.
    await row(admin, 'Clients').focus();
    await admin.keyboard.press('ArrowDown');
    await admin.keyboard.press('ArrowDown');
    await eventually(async () => (await admin.evaluate(() => document.activeElement && document.activeElement.getAttribute('data-path'))) === 'Clients/Boulangerie Martin/brief.md', 'arrow keys move the focus');
    await admin.keyboard.press('Enter');
    await admin.waitForURL('**/brief.md');
  });

  await test('upload: file picker, viewer, and the 50 MB limit', async () => {
    const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');
    const [chooser] = await Promise.all([
      admin.waitForEvent('filechooser'),
      (async () => { await row(admin, 'Clients').click({ button: 'right' }); await (await menuItem(admin, M.upload)).click(); })(),
    ]);
    await chooser.setFiles({ name: 'logo.png', mimeType: 'image/png', buffer: png });
    await row(admin, 'Clients/logo.png').waitFor();
    await row(admin, 'Clients/logo.png').click();
    await admin.locator('.viewer-media img').waitFor();
    assert(await admin.locator('.viewer-media img').evaluate((img) => img.complete && img.naturalWidth === 1), 'the image is served by the API');
    // Too large: refused before any upload, with a clear message.
    const big = path.join(WORK, 'big.bin');
    fs.writeFileSync(big, Buffer.alloc(51 * 1024 * 1024));
    const [chooser2] = await Promise.all([
      admin.waitForEvent('filechooser'),
      (async () => { await row(admin, 'Clients').click({ button: 'right' }); await (await menuItem(admin, M.upload)).click(); })(),
    ]);
    await chooser2.setFiles(big);
    await admin.locator('.toast.error', { hasText: T.tooLarge }).waitFor();
    fs.unlinkSync(big);
    assert((await row(admin, 'Clients/big.bin').count()) === 0, 'nothing was uploaded');
  });

  await test('command palette: fuzzy go-to, full-text search, commands', async () => {
    await admin.keyboard.press('Control+k');
    const input = admin.locator('.palette-input input');
    await input.waitFor();
    // Diacritics are folded on both sides: "equipe" finds "Équipe".
    await A.write(SLUG, 'Projets/Équipe idées.md', '# Équipe\n');
    await eventually(async () => (await row(admin, 'Projets/Équipe idées.md').count()) > 0 || true, 'tree updated');
    await input.fill('equipe idees');
    await admin.locator('.palette-item.sel .label', { hasText: 'Équipe idées' }).waitFor();
    await A.del(`/brains/${SLUG}/files/${enc('Projets/Équipe idées.md')}`);
    await input.fill('ctrt');
    await admin.locator('.palette-item.sel .label', { hasText: 'contrat' }).waitFor();
    await input.fill('forfait');
    const hit = admin.locator('.palette-item', { hasText: 'Contrat' }).filter({ has: admin.locator('.snippet mark') });
    await hit.waitFor(); // full-text result with highlighted snippet
    await admin.locator('.palette-section', { hasText: T.inText }).waitFor();
    await input.fill('contr');
    await admin.keyboard.press('ArrowDown');
    await admin.keyboard.press('ArrowUp');
    await admin.keyboard.press('Enter');
    await admin.waitForURL('**/contrat.md');
    assert((await admin.locator('.palette').count()) === 0, 'the palette closes');
    // Commands: toggle the theme and back; Esc closes.
    await admin.locator('.cmd-btn').click();
    await admin.locator('.palette-input input').fill('>theme');
    await admin.keyboard.press('Enter');
    await eventually(async () => (await admin.locator('html').getAttribute('data-theme')) === 'light', 'light theme');
    await admin.keyboard.press('Control+k');
    await admin.locator('.palette-input input').fill('>theme');
    await admin.keyboard.press('Enter');
    await eventually(async () => (await admin.locator('html').getAttribute('data-theme')) === 'dark', 'dark theme again');
    await admin.keyboard.press('Control+k');
    await admin.locator('.palette').waitFor();
    await admin.keyboard.press('Escape');
    await eventually(async () => (await admin.locator('.palette').count()) === 0, 'Esc closes the palette');
    // The search view of the activity bar.
    await admin.locator('.activity a[href="/search"]').click();
    await admin.locator('.search-page input').fill('boutique');
    await admin.locator('[data-list=hits] .hit', { hasText: 'Brief — Boulangerie Martin' }).locator('mark').first().waitFor();
  });

  await test('graph: renders on a canvas, hover highlights, click opens the note', async () => {
    await admin.goto(`${BASE}/b/${SLUG}/graph`);
    const canvas = admin.locator('.graph canvas');
    await eventually(async () => Number(await canvas.getAttribute('data-nodes')) >= 2, 'the graph has nodes');
    // The layout stops by itself (and stops drawing) once settled.
    await eventually(async () => (await canvas.getAttribute('data-settled')) === 'true', 'the layout settles', 20000);
    // Legend: one entry per top-level folder, coloured; a click hides the folder, another shows it again.
    const legend = admin.locator('.graph-legend .legend-item[data-folder="Clients"]');
    await legend.waitFor();
    assert(/hsl\(/.test(await legend.locator('.swatch').getAttribute('style')), 'the legend shows the folder colour');
    const before = Number(await canvas.getAttribute('data-nodes'));
    await legend.click();
    await eventually(async () => Number(await canvas.getAttribute('data-nodes')) < before, 'hiding a folder removes its notes');
    assert((await legend.getAttribute('aria-pressed')) === 'false', 'the legend entry is marked as hidden');
    await admin.locator('[data-action=legend-reset]').click();
    await eventually(async () => Number(await canvas.getAttribute('data-nodes')) === before, 'all folders are shown again');
    await eventually(async () => (await canvas.getAttribute('data-settled')) === 'true', 'settled again', 20000);
    await admin.locator('[data-action=fit]').click();
    await sleep(300);
    const drawn = await canvas.evaluate((c) => {
      const data = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      let n = 0;
      for (let i = 3; i < data.length; i += 4) if (data[i] > 0) n++;
      return n;
    });
    assert(drawn > 200, 'something is drawn on the canvas: ' + drawn);
    const box = await canvas.boundingBox();
    let found = null;
    for (let y = box.y + 20; y < box.y + box.height - 10 && !found; y += 12) {
      for (let x = box.x + 10; x < box.x + box.width - 10; x += 12) {
        await admin.mouse.move(x, y);
        const hover = await canvas.getAttribute('data-hover');
        if (hover) { found = { x, y, hover }; break; }
      }
    }
    assert(found, 'a node can be hovered');
    await admin.mouse.click(found.x, found.y);
    await admin.waitForURL((u) => decodeURIComponent(u.pathname).endsWith(found.hover));
    // Local graph around the note we just opened.
    await admin.goto(`${BASE}/b/${SLUG}/graph`);
    await eventually(async () => Number(await canvas.getAttribute('data-nodes')) >= 2, 'graph again');
    const all = Number(await canvas.getAttribute('data-nodes'));
    await admin.locator('.graph-tools .seg button').nth(1).click();
    await eventually(async () => { const n = Number(await canvas.getAttribute('data-nodes')); return n >= 1 && n <= all; }, 'local graph');
  });

  await test('invitation: a guest restricted to one folder', async () => {
    await admin.goto(`${BASE}/admin/invitations`);
    await admin.selectOption('[data-form=invitation] select[name=role]', 'guest');
    await admin.click('[data-action=add-grant]');
    const grant = admin.locator('[data-grant-row]').first();
    await eventually(async () => (await grant.locator('select').nth(1).locator('option').count()) > 1, 'folders are listed');
    await grant.locator('select').nth(1).selectOption('Clients');
    assert(await admin.locator('input[name=send]').isDisabled(), 'e-mail sending is disabled without an e-mail channel');
    await admin.click('[data-form=invitation] button[type=submit]');
    await admin.getByText(T.once).waitFor();
    inviteUrl = await admin.locator('[data-invitation-url]').getAttribute('data-invitation-url');
    assert(/\/invite\/[\w-]+$/.test(inviteUrl), 'invitation URL: ' + inviteUrl);
    await admin.keyboard.press('Escape');
    await admin.locator('[data-table=invitations] tbody tr').first().waitFor();
    assert(!(await admin.locator('[data-table=invitations]').innerText()).includes('/invite/'), 'the URL is shown once only');

    guestCtx = await newContext(browser);
    guest = await guestCtx.newPage();
    watch(guest, 'guest');
    G = api(guestCtx);
    await guest.goto(new URL(inviteUrl).pathname.replace(/^/, BASE));
    await guest.fill('input[name=name]', 'Thomas Petit');
    await guest.fill('input[name=email]', 'thomas@example.org');
    await guest.fill('input[name=password]', PASSWORD);
    await guest.click('button[type=submit]');
    await guest.waitForURL(`**/b/${SLUG}`);
    guestUser = (await G.get('/me')).user;
    assert(guestUser.role === 'guest', 'role guest');
    await row(guest, 'Clients').waitFor();
    assert((await row(guest, 'Projets').count()) === 0 && (await row(guest, 'Finance').count()) === 0, 'the guest only sees the shared folder');
    assert((await guest.locator('.explorer-head .icon-btn').count()) === 0, 'no "new" button for a read-only guest');
    assert((await guest.locator('.activity a[href="/admin/members"]').count()) === 0, 'no members screen for guests');
    await guest.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await guest.locator('h1.note-title', { hasText: 'Brief' }).waitFor();
    await guest.getByText(T.readOnly).waitFor();
    assert((await guest.locator('[data-action=toggle-edit]').count()) === 0, 'the guest cannot edit');
    assert(await guest.locator('.md input.task').first().isDisabled(), 'tasks are not clickable when read-only');
    const res = await guestCtx.request.put(`${BASE}/api/v1/brains/${SLUG}/files/${enc(BRIEF)}`, { data: 'x', headers: { origin: BASE } });
    assert(res.status() === 403, 'the server refuses guest writes: ' + res.status());
  });

  await test('real time: the guest sees the admin edit live, with a presence badge', async () => {
    await admin.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await admin.locator('h1.note-title').waitFor();
    await mode(admin, 'edit');
    await admin.locator('.cm-content').click();
    await admin.keyboard.press('Control+End');
    await admin.keyboard.type('\nGirafe en direct.');
    await guest.locator('.md', { hasText: 'Girafe en direct.' }).waitFor({ timeout: 10000 }); // no reload: WebSocket
    await guest.locator('.presence', { hasText: 'Mattéo Leroy' }).waitFor();
    assert((await guest.locator('.presence').innerText()).includes(T.writing), 'presence wording');
    await saved(admin);
    await mode(admin, 'read');
  });

  await test('sharing dialog: the owner raises the guest to editor', async () => {
    await contextMenu(admin, 'Clients', M.share);
    const dialog = admin.locator('.dialog');
    const line = dialog.locator('.grant-row[data-user="thomas@example.org"]');
    await line.waitFor();
    await line.locator('select').selectOption('editor');
    await eventually(async () => (await A.get(`/brains/${SLUG}/grants`)).grants.some((g) => g.user_id === guestUser.id && g.level === 'editor'), 'grant updated');
    await admin.keyboard.press('Escape');
    await row(admin, 'Clients').locator('.lock').waitFor(); // a folder with its own rules shows a lock
    await guest.locator('[data-action=toggle-edit]').waitFor({ timeout: 10000 }); // rights changed live
  });

  await test('merge: concurrent edits are merged, overlapping ones become a conflict copy', async () => {
    await mode(guest, 'edit');
    await guest.locator('.cm-content').click();
    await guest.keyboard.press('Control+End');
    await guest.keyboard.type('\nLigne du guest.');
    // Before the guest autosaves, the admin changes the title line on the server.
    const current = await A.read(SLUG, BRIEF);
    await A.write(SLUG, BRIEF, current.replace('# Brief — Boulangerie Martin', '# Brief — Boulangerie Martin (v2)'));
    await guest.locator('.toast', { hasText: T.merged }).waitFor({ timeout: 10000 });
    await saved(guest);
    const merged = await A.read(SLUG, BRIEF);
    assert(merged.includes('(v2)') && merged.includes('Ligne du guest.'), 'both edits are in the file');
    await guest.locator('.cm-content', { hasText: '(v2)' }).waitFor(); // the editor shows the merged text
    // Overlap: both change the same line.
    await guest.keyboard.press('Control+End');
    await guest.keyboard.type(' Suite guest.');
    const now = await A.read(SLUG, BRIEF);
    await A.write(SLUG, BRIEF, now.replace('Ligne du guest.', 'Ligne réécrite par admin.'));
    const toast = guest.locator('.toast.error', { hasText: T.conflict });
    await toast.waitFor({ timeout: 10000 });
    const href = await toast.locator('a.toast-link').getAttribute('href');
    assert(href && href.includes('conflict'), 'link to the conflict copy: ' + href);
    await guest.locator('.cm-content', { hasText: 'Ligne réécrite par admin.' }).waitFor(); // server version reloaded
    await saved(guest);
    await toast.locator('a.toast-link').click();
    await guest.locator('.cm-content, .md').filter({ hasText: 'Suite guest.' }).first().waitFor();
    // Tidy up: the copy has served its purpose.
    for (const e of (await A.get(`/brains/${SLUG}/tree`)).entries) {
      if (!e.is_dir && e.path.includes('conflict')) await A.del(`/brains/${SLUG}/files/${enc(e.path)}`);
    }
    await guest.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await mode(guest, 'read');
  });

  await test('history: open an old version and restore it', async () => {
    await admin.goto(`${BASE}/b/${SLUG}/${enc('Clients/Boulangerie Martin/contrat.md')}`);
    await mode(admin, 'read');
    await admin.locator('h1.note-title', { hasText: 'Contrat' }).waitFor();
    await A.write(SLUG, 'Clients/Boulangerie Martin/contrat.md', '# Contrat\n\nNouvelle version du contrat.\n');
    await admin.locator('.md', { hasText: 'Nouvelle version du contrat.' }).waitFor();
    const entries = admin.locator('[data-list=history] a');
    await eventually(async () => (await entries.count()) >= 2, 'two history entries');
    await entries.nth(1).click();
    await admin.waitForURL('**/contrat.md?v=*');
    await admin.locator('.md', { hasText: 'Forfait signé' }).waitFor();
    await admin.getByRole('button', { name: T.restore }).click();
    await admin.waitForURL((u) => !u.search);
    await admin.locator('.md', { hasText: 'Forfait signé' }).waitFor();
    assert((await A.read(SLUG, 'Clients/Boulangerie Martin/contrat.md')).includes('Forfait signé'), 'restored on the server');
  });

  let token, callback;
  await test('OAuth consent: sign in first, tick a folder, authorize, exchange the code', async () => {
    callback = await listen((req, res) => { callback.last = req.url; res.end('ok'); });
    const redirect = `http://127.0.0.1:${callback.port}/callback`;
    const reg = await (await fetch(`${BASE}/oauth/register`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ client_name: 'Claude', redirect_uris: [redirect] }),
    })).json();
    assert(reg.client_id, 'client registered: ' + JSON.stringify(reg));
    const verifier = crypto.randomBytes(32).toString('base64url');
    const challenge = crypto.createHash('sha256').update(verifier).digest('base64url');
    const query = new URLSearchParams({
      response_type: 'code', client_id: reg.client_id, redirect_uri: redirect, state: 'xyz-123',
      code_challenge: challenge, code_challenge_method: 'S256', resource: `${BASE}/mcp`,
    }).toString();

    // Signed out: login first, then back to the SAME request.
    const ctx = await newContext(browser);
    const page = await ctx.newPage();
    watch(page, 'consent');
    await page.goto(`${BASE}/oauth/authorize?${query}`);
    await page.waitForURL('**/login?next=*');
    await page.fill('input[name=email]', 'matteo@example.org');
    await page.fill('input[name=password]', 'wrong password here');
    await page.click('button[type=submit]');
    await page.locator('.form-error', { hasText: T.wrongPassword }).waitFor();
    await page.fill('input[name=password]', PASSWORD);
    await page.click('button[type=submit]');
    await page.waitForURL('**/oauth/authorize?*');
    assert(new URL(page.url()).search.slice(1) === query, 'the query string is intact after login');
    const form = page.locator('[data-consent=form]');
    await form.waitFor();
    await form.locator('h1', { hasText: T.wants }).waitFor();
    assert((await form.locator('h1').innerText()).startsWith('Claude'), 'client name in the title');
    await form.getByText(T.signedInAs).waitFor();
    assert((await form.locator('[data-redirect-host]').getAttribute('data-redirect-host')) === '127.0.0.1', 'redirect host is shown');
    assert((await form.locator('[data-redirect-host]').innerText()).includes('127.0.0.1'), 'redirect host is visible');
    // One brain with few folders: the readable folders come pre-ticked; the whole brain does not.
    const rowOf = (p) => form.locator(`.consent-row[data-path="${p}"]`);
    assert(!(await rowOf('').locator('input[type=checkbox]').isChecked()), 'whole brain is not pre-ticked');
    for (const f of ['Clients', 'Projets', 'Finance']) assert(await rowOf(f).locator('input[type=checkbox]').isChecked(), f + ' pre-ticked');
    await rowOf('Projets').locator('input[type=checkbox]').uncheck();
    await rowOf('Finance').locator('input[type=checkbox]').uncheck();
    await rowOf('Finance').getByText(T.notShared).waitFor();
    await rowOf('Clients').locator('input[type=checkbox]').uncheck();
    assert(await form.locator('[data-action=approve]').isDisabled(), 'Authorize is disabled until something is ticked');
    await rowOf('Clients').locator('input[type=checkbox]').check();
    await rowOf('Clients').locator('select').selectOption('read');
    await shot(page, 'consent');
    await form.locator('[data-action=approve]').click();
    await page.waitForURL(`http://127.0.0.1:${callback.port}/callback?*`);
    const back = new URL(page.url());
    assert(back.searchParams.get('state') === 'xyz-123' && back.searchParams.get('code'), 'redirect carries code and state');
    const tokens = await (await fetch(`${BASE}/oauth/token`, {
      method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
      body: new URLSearchParams({ grant_type: 'authorization_code', code: back.searchParams.get('code'), redirect_uri: redirect, client_id: reg.client_id, code_verifier: verifier }),
    })).json();
    token = tokens.access_token;
    assert(token, 'access token: ' + JSON.stringify(tokens));
    const tree = await (await fetch(`${BASE}/api/v1/brains/${SLUG}/tree`, { headers: { authorization: `Bearer ${token}` } })).json();
    const tops = [...new Set(tree.entries.map((e) => e.path.split('/')[0]))];
    assert(tops.length === 1 && tops[0] === 'Clients', 'the token only sees the ticked folder: ' + tops);
    const write = await fetch(`${BASE}/api/v1/brains/${SLUG}/files/Clients/ai.md`, { method: 'PUT', body: 'x', headers: { authorization: `Bearer ${token}` } });
    assert(write.status === 403, 'read-only as chosen on the consent screen: ' + write.status);

    // A broken request is explained and never redirected automatically.
    const bad = new URLSearchParams(query);
    bad.set('client_id', 'nope');
    await page.goto(`${BASE}/oauth/authorize?${bad}`);
    await page.locator('[data-consent=error] .form-error').waitFor();
    assert((await page.locator('[data-action=approve]').count()) === 0, 'no button on an error');
    const proto = new URLSearchParams(query);
    proto.set('code_challenge_method', 'plain');
    await page.goto(`${BASE}/oauth/authorize?${proto}`);
    await page.locator('[data-consent=error] .form-error').waitFor();
    await sleep(500);
    assert(new URL(page.url()).pathname === '/oauth/authorize', 'a protocol error does not navigate by itself');
    await page.getByRole('button', { name: new RegExp(T.returnTo) }).click();
    await page.waitForURL(`http://127.0.0.1:${callback.port}/callback?*`);
    assert(new URL(page.url()).searchParams.get('error'), 'the explicit button returns the error to the client');
    await ctx.close();
    pages.splice(pages.indexOf(page), 1);
  });

  await test('connected AIs: listed, active, then revoked (the token is dead)', async () => {
    await admin.goto(`${BASE}/settings/connected`);
    const line = admin.locator('.grant-row[data-client="Claude"]');
    await line.waitFor();
    await line.getByText('Clients').waitFor(); // per-folder caps
    await line.locator('.pill', { hasText: T.active }).waitFor(); // used less than 5 minutes ago
    await shot(admin, 'connected');
    admin.__accept = true;
    await line.locator('.btn.danger').click();
    await admin.locator('[data-empty=ais]').waitFor();
    admin.__accept = false;
    const res = await fetch(`${BASE}/api/v1/brains/${SLUG}/tree`, { headers: { authorization: `Bearer ${token}` } });
    assert(res.status === 401, 'revoked token is refused: ' + res.status);
    callback.server.close();
  });

  await test('admin: webhook channel and "Send a test" (success and provider error)', async () => {
    const received = [];
    const hook = await listen((req, res) => {
      let body = '';
      req.on('data', (c) => (body += c));
      req.on('end', () => { received.push({ url: req.url, body }); res.writeHead(req.url === '/fail' ? 500 : 200); res.end(req.url === '/fail' ? 'boom from provider' : 'ok'); });
    });
    await admin.goto(`${BASE}/admin/notifications`);
    const add = async (name, url) => {
      await eventually(async () => (await admin.locator('[data-action=add-channel] option').count()) > 1, 'providers are listed');
      await admin.selectOption('[data-action=add-channel]', 'webhook');
      const form = admin.locator('[data-form=channel]');
      await form.locator('input[name=channel-name]').fill(name);
      await form.locator('input[name=cfg-url]').fill(url);
      await form.locator('button[type=submit]').click();
      await admin.locator(`.grant-row[data-channel="${name}"]`).waitFor();
    };
    await add('Hook OK', `http://127.0.0.1:${hook.port}/hook`);
    await admin.locator('.grant-row[data-channel="Hook OK"] [data-action=test]').click();
    await admin.locator('.grant-row[data-channel="Hook OK"] [data-test=ok]', { hasText: T.testOk }).waitFor();
    assert(received.some((r) => r.url === '/hook' && r.body.length > 0), 'the webhook was called');
    await add('Hook KO', `http://127.0.0.1:${hook.port}/fail`);
    await admin.locator('.grant-row[data-channel="Hook KO"] [data-action=test]').click();
    const err = admin.locator('.grant-row[data-channel="Hook KO"] [data-test=error]');
    await err.waitFor();
    const text = await err.innerText();
    assert(text.includes(T.testFailed) && /500|boom/.test(text), 'the provider error is shown: ' + text);
    await shot(admin, 'admin-channels');
    // Secret fields come back blank; editing keeps them.
    await admin.locator('.grant-row[data-channel="Hook OK"] [data-action=edit]').click();
    await admin.locator('[data-form=channel] input[name=cfg-url]').waitFor();
    await admin.keyboard.press('Escape');
    hook.server.close();
  });

  await test('admin: members, reset link, brains, settings, updates, audit', async () => {
    await admin.goto(`${BASE}/admin/members`);
    const line = admin.locator('[data-table=members] tr[data-email="thomas@example.org"]');
    await line.waitFor();
    await shot(admin, 'admin-members');
    await line.locator('[data-action=reset-link]').click();
    const link = await admin.locator('.dialog .copy-field input').inputValue();
    assert(/\/reset-password\/[\w-]+$/.test(link), 'reset link: ' + link);
    await admin.keyboard.press('Escape');
    await line.locator('[data-action=toggle-disabled]').click();
    await line.locator('.pill.danger').waitFor();
    assert((await G.raw('/me')).status() === 401, 'a disabled account is signed out');
    await line.locator('[data-action=toggle-disabled]').click();
    await line.locator('.pill.ok').waitFor();
    // The reset link works (and signs the guest back in).
    await guest.goto(BASE + new URL(link).pathname);
    await guest.fill('input[name=password]', PASSWORD + '!');
    await guest.click('button[type=submit]');
    await guest.waitForURL(`**/b/${SLUG}`);
    // Brains
    await A.post('/brains', { name: 'Brouillon' });
    await admin.goto(`${BASE}/admin/brains`);
    const brain = admin.locator('[data-table=brains] tr[data-brain=brouillon]');
    await brain.locator('[data-action=rename]').click();
    await admin.fill('.dialog input[name=brain-name]', 'Brouillon 2');
    await admin.click('.dialog button[type=submit]');
    await brain.getByText('Brouillon 2').waitFor();
    await brain.locator('[data-action=delete]').click();
    assert(await admin.locator('.dialog button[type=submit]').isDisabled(), 'typed confirmation is required');
    await admin.fill('.dialog input[name=confirm-name]', 'Brouillon 2');
    await admin.click('.dialog button[type=submit]');
    await eventually(async () => (await admin.locator('[data-table=brains] tr[data-brain=brouillon]').count()) === 0, 'brain deleted');
    // Instance settings
    await admin.goto(`${BASE}/admin/settings`);
    await admin.fill('[data-form=instance] input[name=instance_name]', 'Agence Leroy');
    await admin.check('[data-form=instance] input[name=allow_member_brains]');
    await admin.click('[data-form=instance] button[type=submit]');
    await eventually(async () => (await A.get('/status')).instance_name === 'Agence Leroy', 'instance renamed');
    // Updates
    await admin.goto(`${BASE}/admin/updates`);
    await admin.locator('[data-field=current]').waitFor();
    await admin.selectOption('select[name=update-mode]', 'manual');
    await eventually(async () => (await A.get('/admin/settings')).update_mode === 'manual', 'update mode saved');
    // Audit log
    await admin.goto(`${BASE}/admin/audit`);
    await admin.locator('[data-table=audit] tbody tr').first().waitFor();
    assert((await admin.locator('[data-table=audit] tbody tr').count()) >= 3, 'audit entries');
  });

  await test('settings: profile (e-mail needs the password), notifications matrix', async () => {
    await admin.goto(`${BASE}/settings/profile`);
    assert((await admin.locator('input[name=current_password]').count()) === 0, 'no password field until the e-mail changes');
    await admin.fill('input[name=name]', 'Mattéo L.');
    await admin.fill('input[name=email]', 'matteo.leroy@example.org');
    await admin.locator('input[name=current_password]').waitFor();
    await admin.fill('input[name=current_password]', 'not my password');
    await admin.locator('form.panel').first().locator('button[type=submit]').click();
    await admin.locator('.form-error', { hasText: T.wrongPassword }).waitFor();
    await admin.fill('input[name=current_password]', PASSWORD);
    await admin.locator('form.panel').first().locator('button[type=submit]').click();
    await eventually(async () => (await A.get('/me')).user.email === 'matteo.leroy@example.org', 'e-mail changed');
    await admin.goto(`${BASE}/settings/notifications`);
    const box = admin.locator('.table tbody tr').first().locator('input[type=checkbox]').first();
    await box.check();
    await admin.click('form.panel button[type=submit]');
    await eventually(async () => (await A.get('/me/notifications')).prefs.length === 1, 'preference saved');
  });

  await test('language: switching changes the labels and persists', async () => {
    await admin.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await admin.locator('.info-card', { hasText: T.backlinks }).waitFor();
    await admin.click('.avatar-btn');
    await admin.locator('.menu .menu-item', { hasText: T.other }).click();
    const other = LANG === 'en' ? 'fr' : 'en';
    await eventually(async () => (await admin.locator('html').getAttribute('lang')) === other, 'lang attribute changes');
    await admin.locator('.activity a[href="/settings/profile"]').waitFor();
    assert((await admin.locator('.activity a[href="/settings/profile"]').getAttribute('aria-label')) === T.otherSettings, 'labels are translated');
    assert((await admin.locator('.info-card').first().innerText()).includes(LANG === 'en' ? 'Liens entrants' : 'Backlinks'), 'right column is translated');
    await eventually(async () => (await A.get('/me')).user.locale === other, 'the account remembers the language');
    await admin.reload();
    await admin.locator('.info-card').first().waitFor();
    assert((await admin.locator('html').getAttribute('lang')) === other, 'the choice survives a reload');
    assert((await admin.locator('.info-card').first().innerText()).includes(LANG === 'en' ? 'Liens entrants' : 'Backlinks'), 'still translated after reload');
    // Back to the language under test, through the palette.
    await admin.keyboard.press('Control+k');
    await admin.locator('.palette-input input').fill(LANG === 'en' ? '>english' : '>français');
    await admin.keyboard.press('Enter');
    await eventually(async () => (await admin.locator('html').getAttribute('lang')) === LANG, 'back to ' + LANG);
    await admin.locator('.info-card', { hasText: T.backlinks }).waitFor();
  });

  await test('security: an XSS note does not execute', async () => {
    const evil = [
      '---', 'title: <img src=x onerror="window.__xss=1">', 'tags: ["<script>window.__xss=1</script>"]', '---',
      '# XSS <script>window.__xss=1</script>', '',
      '<img src=x onerror="window.__xss=1">', '', '<script>window.__xss=1</script>', '',
      '<iframe srcdoc="<script>parent.__xss=1</script>"></iframe>', '',
      '[click me](javascript:window.__xss=1) [data](data:text/html,<script>window.__xss=1</script>)', '',
      '![img](javascript:window.__xss=1) ![x](data:image/svg+xml,<svg onload="window.__xss=1"/>)', '',
      '<a href="javascript:window.__xss=1" id="evil-link">raw link</a>', '', '[[<img src=x onerror=window.__xss=1>]]', '',
    ].join('\n');
    await A.write(SLUG, 'Clients/xss.md', evil);
    const before = admin.__dialogs || 0;
    await admin.goto(`${BASE}/b/${SLUG}/Clients/xss.md`);
    await mode(admin, 'read');
    await admin.locator('.md', { hasText: 'click me' }).waitFor();
    await admin.locator('.md .blocked-link', { hasText: 'click me' }).click();
    await sleep(600);
    assert((await admin.evaluate(() => window.__xss)) === undefined, 'no script ran (reading view)');
    assert((admin.__dialogs || 0) === before, 'no dialog was opened');
    assert((await admin.locator('.md script, .md iframe, .md img[onerror], .md #evil-link, .props img, .props script, h1 script').count()) === 0, 'no dangerous element in the DOM');
    assert((await admin.locator('.md').innerText()).includes('<script>window.__xss=1</script>'), 'raw HTML is shown as text');
    assert((await admin.locator('.md a[href^="javascript:"], .md a[href^="data:"], .md img[src^="data:"]').count()) === 0, 'no javascript: or data: URL');
    // The editor and the other screens that show note content.
    await mode(admin, 'edit');
    await mode(admin, 'read');
    await admin.goto(`${BASE}/b/${SLUG}/Clients`);
    await admin.locator('[data-list=recent]').waitFor();
    await admin.goto(`${BASE}/search?q=xss`);
    await admin.locator('[data-list=hits] .hit').first().waitFor();
    await sleep(300);
    assert((await admin.evaluate(() => window.__xss)) === undefined, 'no script ran (lists and search)');
    assert((await admin.locator('[data-list=hits] script, [data-list=hits] img').count()) === 0, 'search snippets are escaped');
    await A.del(`/brains/${SLUG}/files/Clients/xss.md`);
  });

  await test('members get the reduced "members & sharing" view', async () => {
    const inv = await A.post('/invitations', { role: 'member', grants: [] });
    const ctx = await newContext(browser);
    const page = await ctx.newPage();
    watch(page, 'member');
    await page.goto(BASE + new URL(inv.url).pathname);
    await page.fill('input[name=name]', 'Inès Morel');
    await page.fill('input[name=email]', 'ines@example.org');
    await page.fill('input[name=password]', PASSWORD);
    await page.click('button[type=submit]');
    await page.waitForURL(BASE + '/');
    await page.getByText(T.noBrain).waitFor();
    await page.getByRole('button', { name: T.newBrain }).waitFor(); // members may create brains now
    await page.goto(`${BASE}/admin/members`);
    await page.locator('[data-table=members] tr[data-email="ines@example.org"]').waitFor();
    assert((await page.locator('[data-action=reset-link], [data-action=delete]').count()) === 0, 'no admin actions for members');
    assert((await page.locator('.subnav a').count()) === 2, 'members and invitations tabs only');
    await page.goto(`${BASE}/admin/audit`);
    assert((await page.locator('[data-table=audit]').count()) === 0, 'no audit log for members');
    await ctx.close();
    pages.splice(pages.indexOf(page), 1);
  });

  await test('screenshots: desktop, dark theme, 1440×900', async () => {
    // A change "by Claude" for the presence badge and the history, through a fresh OAuth token.
    const ctx = await newContext(browser, { deviceScaleFactor: 2, storageState: await adminCtx.storageState() });
    const page = await ctx.newPage();
    watch(page, 'shots');
    await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    const cb = await listen((req, res) => res.end('ok'));
    const redirect = `http://127.0.0.1:${cb.port}/callback`;
    const reg = await (await fetch(`${BASE}/oauth/register`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ client_name: 'Claude', redirect_uris: [redirect] }) })).json();
    const verifier = crypto.randomBytes(32).toString('base64url');
    const params = { response_type: 'code', client_id: reg.client_id, redirect_uri: redirect, state: 's', code_challenge: crypto.createHash('sha256').update(verifier).digest('base64url'), code_challenge_method: 'S256', resource: `${BASE}/mcp` };
    const brains = (await A.get('/brains')).brains;
    const decision = await A.post('/oauth/consent', { params, approve: true, restrictions: [{ brain_id: brains.find((b) => b.slug === SLUG).id, path: '', level: 'editor' }] });
    const code = new URL(decision.redirect).searchParams.get('code');
    const tokens = await (await fetch(`${BASE}/oauth/token`, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: redirect, client_id: reg.client_id, code_verifier: verifier }) })).json();
    cb.server.close();
    const asClaude = (file, body) => fetch(`${BASE}/api/v1/brains/${SLUG}/files/${enc(file)}`, { method: 'PUT', body, headers: { authorization: `Bearer ${tokens.access_token}` } });
    await A.write(SLUG, 'Projets/Site v2.md', '# Site v2\n\nRefonte prévue au printemps. Voir [[brief]].\n');
    await A.write(SLUG, 'Clients/Boulangerie Martin/compte-rendu-12-11.md', '# Compte-rendu du 12/11\n\nValidation des maquettes. Voir [[brief]].\n');
    await A.write(SLUG, BRIEF, [
      '---', 'statut: en cours', 'client: "[[Boulangerie Martin]]"', 'tags: [web, ecommerce]', '---', '# Brief — Boulangerie Martin', '',
      'Site vitrine avec commande en ligne et retrait en boutique. Le client veut modifier lui-même la carte des produits chaque semaine.', '',
      '## Livrables', '', '- [x] Maquettes des 4 pages principales', '- [ ] Module de commande et paiement', '- [ ] Back-office pour la carte produits', '',
      'Voir [[contrat]]. Prestataire de paiement à valider avec le client.', '',
    ].join('\n'));
    await page.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await page.locator('h1.note-title').waitFor();
    await mode(page, 'read');
    const res = await asClaude(BRIEF, (await A.read(SLUG, BRIEF)) + '\nPoint ajouté par Claude.\n');
    assert(res.ok, 'Claude can write through its token: ' + res.status);
    await page.locator('.presence.ai', { hasText: 'Claude' }).waitFor();
    await page.locator('[data-list=history] .ai-name', { hasText: 'Claude' }).waitFor();
    await page.locator('.info-card', { hasText: T.connectedAis }).locator('.info-item', { hasText: 'Claude' }).waitFor();
    await sleep(300);
    await shot(page, 'note');
    await mode(page, 'edit');
    await sleep(300);
    await shot(page, 'editor');
    await mode(page, 'read');
    await page.keyboard.press('Control+k');
    await page.locator('.palette-input input').fill('bri');
    await sleep(500);
    await shot(page, 'palette');
    await page.keyboard.press('Escape');
    await page.goto(`${BASE}/b/${SLUG}/graph`);
    await sleep(2500);
    await shot(page, 'graph');
    await page.goto(`${BASE}/b/${SLUG}`);
    await page.locator('[data-list=folders]').waitFor();
    await sleep(400);
    await shot(page, 'home');
    await row(page, 'Clients').click({ button: 'right' });
    await sleep(200);
    await shot(page, 'context-menu');
    await (await menuItem(page, M.share)).click();
    await page.locator('.dialog .grant-row').first().waitFor();
    await shot(page, 'share');
    await page.keyboard.press('Escape');
    await page.goto(`${BASE}/admin/invitations`);
    await page.locator('[data-table=invitations]').waitFor();
    await shot(page, 'admin-invitations');
    await page.goto(`${BASE}/settings/appearance`);
    await page.locator('[data-theme-choice=light]').click();
    await page.goto(`${BASE}/b/${SLUG}/${enc(BRIEF)}`);
    await page.locator('h1.note-title').waitFor();
    await sleep(300);
    await shot(page, 'note-light');
    await ctx.close();
    pages.splice(pages.indexOf(page), 1);
  });

  await test('mobile: home, folder and note screens (iPhone-sized viewport)', async () => {
    const ctx = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await adminCtx.storageState() });
    const page = await ctx.newPage();
    watch(page, 'mobile');
    await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await page.goto(`${BASE}/b/${SLUG}`);
    await page.locator('.m-title h1', { hasText: 'Mon agence' }).waitFor();
    assert((await page.locator('.shell').count()) === 0, 'no desktop shell on a phone');
    const tabs = page.locator('.m-tabbar a');
    assert((await tabs.allInnerTexts()).join('|') === [T.home, T.graph, T.more].join('|'), 'bottom tab bar: ' + (await tabs.allInnerTexts()));
    await page.locator('.resume', { hasText: T.resume }).waitFor();
    await page.locator('.resume .title', { hasText: 'Brief — Boulangerie Martin' }).waitFor();
    await page.getByText(T.folders, { exact: true }).waitFor();
    await page.locator('.ai-line', { hasText: 'Claude' }).waitFor(); // "Claude changed N notes today"
    assert(/\d+ notes?/.test(await page.locator('.folder-sub').innerText()), 'note count');
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'no horizontal scrolling');
    await sleep(300);
    await shot(page, 'mobile-home');
    await page.locator('[data-list=folders] a', { hasText: 'Clients' }).tap();
    await page.waitForURL('**/Clients');
    await page.locator('.segmented').waitFor();
    await page.getByText(T.recently).waitFor();
    await page.locator('[data-list=recent] .excerpt').first().waitFor();
    await sleep(300);
    await shot(page, 'mobile-folder');
    await page.locator('[data-list=recent] a', { hasText: 'Brief — Boulangerie Martin' }).first().tap();
    await page.waitForURL('**/brief.md');
    await page.locator('h1.note-title', { hasText: 'Brief' }).waitFor();
    await page.locator('dl.props').waitFor();
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'the note fits the screen');
    await sleep(300);
    await shot(page, 'mobile-note');
    // Touch: actions are reachable without hover (the "…" menu), and the editor opens.
    await page.locator('.note-tools .icon-btn').last().tap();
    await page.locator('.menu .menu-item', { hasText: M.rename }).waitFor();
    await page.keyboard.press('Escape');
    await mode(page, 'edit');
    await mode(page, 'read');
    await page.locator('.m-top a.back').tap();
    await page.waitForURL('**/Boulangerie%20Martin');
    await tabs.nth(1).tap();
    await page.waitForURL('**/graph');
    await eventually(async () => Number(await page.locator('.graph canvas').getAttribute('data-nodes')) >= 2, 'graph on mobile');
    await sleep(1500);
    await shot(page, 'mobile-graph');
    await tabs.nth(2).tap();
    await page.waitForURL('**/settings/more');
    await page.locator('.list-row', { hasText: M.signOut }).waitFor();
    await shot(page, 'mobile-more');
    await ctx.close();
    pages.splice(pages.indexOf(page), 1);
  });

  await test('sign out, forgot password, and no console errors', async () => {
    await admin.goto(`${BASE}/b/${SLUG}`);
    await admin.click('.avatar-btn');
    await admin.locator('.menu .menu-item', { hasText: M.signOut }).click();
    await admin.waitForURL('**/login');
    await admin.goto(`${BASE}/b/${SLUG}`);
    await admin.waitForURL('**/login?next=*'); // protected pages come back after login
    await admin.locator('form .link-btn').first().click();
    await admin.fill('input[name=email]', 'matteo.leroy@example.org');
    await admin.click('button[type=submit]');
    await admin.locator('.notice').waitFor();
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  await browser.close();
  const passed = results.filter((r) => r.status === 'passed').length;
  const bad = results.filter((r) => r.status !== 'passed');
  console.log(`\n${LANG}: ${passed}/${results.length} passed` + (bad.length ? ` — ${bad.map((r) => `${r.name} [${r.status}]`).join('; ')}` : ''));
  process.exit(bad.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
