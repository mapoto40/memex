// End-to-end suite of hybrid search and its administration.
//
// Two parts:
// - "contract": the UI against canned answers that follow the documented
//   contract (Playwright request interception — a test double, clearly not
//   the backend), so the mode switch, the badges and the admin section are
//   exercised on every run;
// - "backend": the same screens against the real server, only when it
//   reports semantic search; otherwise skipped with a visible line.
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, sleep, LANG, PASSWORD } = require('./lib');

const BASE = process.env.BASE;
const EMAIL = process.env.ADMIN_EMAIL || 'matteo.leroy@example.org';
const SLUG = 'mon-agence';
const T = {
  en: { hybrid: 'Hybrid', exact: 'Exact words', meaning: 'By meaning', badge: 'by meaning', unavailable: 'Not available on this server', installed: 'installed' },
  fr: { hybrid: 'Hybride', exact: 'Mots exacts', meaning: 'Par le sens', badge: 'par le sens', unavailable: 'Indisponible sur ce serveur', installed: 'installé' },
}[LANG];

(async () => {
  const browser = await chromium.launch();
  const { test, skip, watch, newContext, api, shot, finish, consoleErrors } = suite('semantic', BASE);
  const ctx = await newContext(browser, { deviceScaleFactor: 2 });
  const A = api(ctx);
  await A.post('/auth/login', { email: EMAIL, password: PASSWORD });
  const page = await ctx.newPage();
  watch(page, 'semantic');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);

  // The capability probe.
  const probe = await A.raw('/admin/semantic');
  const search = await A.get(`/brains/${SLUG}/search?q=contrat`);
  const available = probe.status() === 200 && search.semantic_available === true;
  console.log(`== semantic suite on ${BASE} (backend ${available ? 'available' : 'not available'}) ==`);

  // ----- contract double -----------------------------------------------------------
  const seen = [];
  const status = {
    enabled: true, installed: false,
    model: { id: 'multilingual-e5-small', name: 'Multilingual E5 small', dimensions: 384, size_bytes: 118 * 1024 * 1024, license: 'MIT' },
    install: { state: 'downloading', progress: 0.42, error: null },
    index: { state: 'idle', notes_indexed: 0, notes_total: 9, chunks: 0 },
  };
  const posts = [];
  const stub = async () => {
    await page.route('**/api/v1/brains/*/search?*', async (route) => {
      const url = new URL(route.request().url());
      const mode = url.searchParams.get('mode');
      seen.push(mode);
      const q = url.searchParams.get('q');
      const keyword = { path: 'Clients/Boulangerie Martin/contrat.md', title: 'Contrat', snippet: 'Forfait <mark>signé</mark>, paiement en trois fois.', score: 2.1, match: 'keyword' };
      const meaning = { path: 'Clients/Boulangerie Martin/brief.md', title: 'Brief — Boulangerie Martin', snippet: 'Site vitrine avec commande en ligne &lt;b&gt;et retrait&lt;/b&gt;.', score: 0.71, match: 'semantic' };
      const used = mode || 'hybrid';
      let hits = used === 'keyword' ? [keyword] : used === 'semantic' ? [meaning] : [{ ...keyword, match: 'both' }, meaning];
      if (q === 'introuvable') hits = used === 'keyword' ? [] : [meaning];
      await route.fulfill({ json: { hits, mode: used, semantic_available: true } });
    });
    await page.route('**/api/v1/admin/semantic', async (route) => {
      if (route.request().method() === 'POST') {
        const body = route.request().postDataJSON();
        posts.push(['settings', body]);
        status.enabled = body.enabled;
        return route.fulfill({ status: 204, body: '' });
      }
      await route.fulfill({ json: status });
    });
    await page.route('**/api/v1/admin/semantic/*', async (route) => {
      posts.push([route.request().url().split('/').pop(), null]);
      if (route.request().url().endsWith('reindex')) status.index = { state: 'indexing', notes_indexed: 3, notes_total: 9, chunks: 14 };
      if (route.request().url().endsWith('purge')) Object.assign(status, { installed: false, index: { state: 'idle', notes_indexed: 0, notes_total: 9, chunks: 0 } });
      await route.fulfill({ status: 204, body: '' });
    });
  };

  await test('contract: mode switch appears, is remembered, and drives the request', async () => {
    await stub();
    await page.goto(`${BASE}/search?q=contrat`);
    const modes = page.locator('[data-mode-switch]');
    await modes.waitFor();
    assert((await modes.locator('button').allInnerTexts()).join('|') === [T.hybrid, T.exact, T.meaning].join('|'), 'three modes: ' + (await modes.locator('button').allInnerTexts()));
    await page.locator('[data-list=hits] .hit').nth(1).waitFor();
    // Found by meaning only: a badge, and no highlight in the snippet.
    const byMeaning = page.locator('[data-list=hits] .hit', { hasText: 'Brief' });
    await byMeaning.locator('[data-badge=meaning]', { hasText: T.badge }).waitFor();
    assert((await byMeaning.locator('mark').count()) === 0 && (await byMeaning.locator('b').count()) === 0, 'snippets stay escaped');
    assert((await page.locator('[data-list=hits] .hit', { hasText: 'Contrat' }).locator('[data-badge=meaning]').count()) === 0, 'no badge on keyword hits');
    await shot(page, 'search-hybrid');
    await modes.locator('[data-mode=keyword]').click();
    await eventually(async () => (await page.locator('[data-list=hits] .hit').count()) === 1, 'exact words: one hit');
    assert(seen.includes('keyword'), 'the chosen mode is sent: ' + seen);
    // Nothing by words: a hint towards "by meaning".
    await page.locator('.search-page input').fill('introuvable');
    await page.locator('[data-action=try-semantic]').click();
    await page.locator('[data-list=hits] [data-badge=meaning]').waitFor();
    assert((await modes.locator('[data-mode=semantic]').getAttribute('aria-pressed')) === 'true', 'the hint switches the mode');
    await shot(page, 'search-meaning');
    // Remembered across reloads, and offered in the palette too.
    await page.reload();
    await page.locator('[data-mode-switch] [data-mode=semantic][aria-pressed=true]').waitFor();
    assert((await page.evaluate(() => localStorage.getItem('memex.search.mode'))) === 'semantic', 'stored on the device');
    await page.keyboard.press('Control+k');
    await page.locator('.palette-input input').fill('vitrine');
    await page.locator('.palette [data-mode-switch]').waitFor();
    await page.locator('.palette-item', { hasText: 'Brief' }).locator('.detail', { hasText: T.badge }).waitFor();
    await shot(page, 'palette-modes');
    await page.locator('.palette [data-mode=hybrid]').click();
    await page.keyboard.press('Escape');
    assert((await page.evaluate(() => localStorage.getItem('memex.search.mode'))) === 'hybrid', 'back to the default');
  });

  await test('contract: admin section — model, download and indexing progress, reindex, purge', async () => {
    await page.goto(`${BASE}/admin/semantic`);
    const panel = page.locator('[data-panel=semantic]');
    await panel.locator('[data-model="multilingual-e5-small"]').waitFor();
    await panel.locator('[data-progress=install]', { hasText: '42%' }).waitFor();
    assert(await panel.locator('input[name=semantic-enabled]').isChecked(), 'enabled');
    await shot(page, 'admin-semantic-download');
    // The page polls while something is in progress: the next answers show up by themselves.
    Object.assign(status, { installed: true, install: { state: 'idle', progress: null, error: null }, index: { state: 'indexing', notes_indexed: 4, notes_total: 9, chunks: 21 } });
    await panel.locator('.pill.ok', { hasText: T.installed }).waitFor({ timeout: 10000 });
    await panel.locator('[data-progress=index]', { hasText: '4' }).waitFor();
    status.index = { state: 'idle', notes_indexed: 9, notes_total: 9, chunks: 47 };
    await panel.locator('[data-progress=index]', { hasText: '47' }).waitFor({ timeout: 10000 });
    await shot(page, 'admin-semantic');
    page.__accept = true;
    await panel.locator('[data-action=reindex]').click();
    await eventually(() => posts.some((p) => p[0] === 'reindex'), 'reindex is requested after confirmation');
    await panel.locator('[data-progress=index]', { hasText: '3' }).waitFor();
    status.index = { state: 'idle', notes_indexed: 9, notes_total: 9, chunks: 47 };
    await panel.locator('[data-action=purge]').click();
    await eventually(() => posts.some((p) => p[0] === 'purge'), 'purge is requested after confirmation');
    page.__accept = false;
    await panel.locator('input[name=semantic-enabled]').uncheck();
    await eventually(() => posts.some((p) => p[0] === 'settings' && p[1].enabled === false), 'the switch posts the setting');
    // A failed download shows the server's reason.
    Object.assign(status, { enabled: true, install: { state: 'failed', progress: null, error: 'checksum mismatch' } });
    await page.reload();
    await page.locator('[data-panel=semantic] .form-error', { hasText: 'checksum mismatch' }).waitFor();
    await page.unrouteAll({ behavior: 'ignoreErrors' });
  });

  // ----- real backend ---------------------------------------------------------------
  if (!available) {
    skip('backend: search modes against the real index', 'backend not available (GET /admin/semantic → ' + probe.status() + ', semantic_available: ' + search.semantic_available + ')');
    skip('backend: admin section against the real server', 'backend not available');
    await test('without the backend: nothing changes in the UI', async () => {
      await page.evaluate(() => localStorage.removeItem('memex.search.mode'));
      await page.goto(`${BASE}/search?q=contrat`);
      await page.locator('[data-list=hits] .hit').first().waitFor();
      assert((await page.locator('[data-mode-switch]').count()) === 0, 'no mode switch');
      if (probe.status() === 404) {
        await page.goto(`${BASE}/admin/semantic`);
        await page.locator('[data-panel=semantic] .empty', { hasText: T.unavailable }).waitFor();
        assert((await page.locator('.toast.error').count()) === 0, 'a missing endpoint is not an error');
      }
    });
  } else {
    await test('backend: search modes against the real index', async () => {
      await page.goto(`${BASE}/search?q=contrat`);
      await page.locator('[data-mode-switch]').waitFor();
      for (const m of ['keyword', 'semantic', 'hybrid']) {
        await page.locator(`[data-mode-switch] [data-mode=${m}]`).click();
        await sleep(600);
        const res = await A.get(`/brains/${SLUG}/search?q=contrat&mode=${m}`);
        assert(res.mode === m, `the server honors mode=${m}: ${res.mode}`);
        await eventually(async () => (await page.locator('[data-list=hits] .hit').count()) === res.hits.length || res.hits.length > 50, `hits in ${m} mode`);
      }
    });
    await test('backend: admin section against the real server', async () => {
      await page.goto(`${BASE}/admin/semantic`);
      await page.locator('[data-panel=semantic] input[name=semantic-enabled]').waitFor();
      const s = await A.get('/admin/semantic');
      assert((await page.locator('[data-panel=semantic] input[name=semantic-enabled]').isChecked()) === s.enabled, 'the switch reflects the server');
    });
  }
  assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  await browser.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
