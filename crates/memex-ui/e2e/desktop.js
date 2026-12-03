// End-to-end suite of the desktop mode: onboarding, sync status, conflicts,
// "This device". The local instance is played by a test double
// (desktop-double.js) in front of the real test server, unless DESKTOP_BASE
// points to a real local instance.
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, sleep, enc, LANG, PASSWORD } = require('./lib');
const double = require('./desktop-double');

const BASE = process.env.BASE;
const EMAIL = process.env.ADMIN_EMAIL || 'matteo.leroy@example.org';
const SLUG = 'mon-agence';

const T = {
  en: { insecure: 'not encrypted', invalid: 'does not look like a server address', wrong: 'Wrong e-mail or password', offline: 'You are offline', needs: 'Needs a connection', pending: '3 changes to send', conflict: '1 conflict', upToDate: 'Up to date', copy: 'my version' },
  fr: { insecure: 'pas chiffrée', invalid: 'ne ressemble pas à une adresse', wrong: 'E-mail ou mot de passe incorrect', offline: 'Tu es hors ligne', needs: 'Connexion nécessaire', pending: '3 modifications à envoyer', conflict: '1 conflit', upToDate: 'À jour', copy: 'ma version' },
}[LANG];

(async () => {
  const browser = await chromium.launch();
  // The capability probe: a real local instance answers /desktop/state.
  let local = null;
  let url = process.env.DESKTOP_BASE || '';
  let real = false;
  if (url) {
    real = await fetch(url + '/api/v1/desktop/state').then((r) => r.ok).catch(() => false);
  }
  if (!real) {
    local = await double.start(BASE);
    url = local.url;
  }
  const { test, skip, watch, unwatch, newContext, api, row, shot, finish, consoleErrors } = suite('desktop', url);
  console.log(`== desktop suite on ${url} (${real ? 'real local instance' : 'test double of the local instance'}) ==`);
  if (real) {
    // The double-only controls (forced sync states) are not available on a real instance.
    skip('forced sync states, conflicts and offline', 'these steps drive the test double; run without DESKTOP_BASE');
  }
  const control = (patch) => fetch(url + '/__double/sync', { method: 'POST', body: JSON.stringify(patch) }).then((r) => r.json());
  const calls = () => fetch(url + '/__double/log').then((r) => r.json());

  // A separate admin session on the real server, to prepare data.
  const serverCtx = await newContext(browser);
  const S = api(serverCtx, BASE);
  await S.post('/auth/login', { email: EMAIL, password: PASSWORD });

  const ctx = await newContext(browser, { deviceScaleFactor: 2 });
  const page = await ctx.newPage();
  watch(page, 'desktop');
  const step = (n) => page.locator(`[data-connect][data-step="${n}"]`);

  await test('onboarding: welcome, language, server address checks', async () => {
    await page.goto(url + '/');
    await page.waitForURL('**/connect');
    await step(1).waitFor();
    assert((await page.locator('html').getAttribute('data-theme')) === 'dark', 'dark by default');
    const other = LANG === 'en' ? 'fr' : 'en';
    await page.locator(`[data-lang=${other}]`).click();
    await eventually(async () => (await page.locator('html').getAttribute('lang')) === other, 'language choice applies at once');
    await page.locator(`[data-lang=${LANG}]`).click();
    await eventually(async () => (await page.locator('html').getAttribute('lang')) === LANG, 'and back');
    await shot(page, 'connect-1-welcome');
    await page.locator('[data-action=next]').click();
    await step(2).waitFor();
    await page.fill('input[name=server]', 'two words');
    await page.locator('[data-action=next]').click();
    await page.locator('.form-error', { hasText: T.invalid }).waitFor();
    await page.fill('input[name=server]', 'http://192.168.1.50:8787');
    await page.locator('[data-notice=insecure]', { hasText: T.insecure }).waitFor();
    await shot(page, 'connect-2-server');
    // Unreachable: the connect call says so, and we are back on the address.
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    await page.fill('input[name=email]', EMAIL);
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await step(2).waitFor();
    await page.locator('.form-error').waitFor();
    // Not a Memex server: a desktop-specific code, shown with its message.
    await page.fill('input[name=server]', 'https://not-memex.test');
    await page.locator('[data-action=next]').click();
    await page.locator('[data-action=connect]').click();
    await step(2).waitFor();
    // Shown in the interface language once the server-side catalog has the code.
    await page
      .locator('.form-error', { hasText: /does not answer like a Memex server|ne répond pas comme un serveur Memex/ })
      .waitFor();
  });

  await test('onboarding: an invitation link fills the server and the invitation', async () => {
    await page.fill('input[name=server]', `${BASE}/invite/AbC123_token-xyz`);
    await page.locator('[data-notice=invitation]').waitFor();
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    assert((await page.locator('[data-method=invitation] input').isChecked()), 'the invitation method is selected');
    assert((await page.inputValue('input[name=invitation]')) === 'AbC123_token-xyz', 'the token is filled in');
    await page.locator('input[name=name]').waitFor();
    // Deep link: same result without typing.
    const p2 = await ctx.newPage();
    watch(p2, 'deep-link');
    await p2.goto(`${url}/connect?server=${encodeURIComponent(BASE)}&invitation=Tok_en-12345`);
    await p2.locator('[data-connect][data-step="3"]').waitFor();
    assert((await p2.inputValue('input[name=invitation]')) === 'Tok_en-12345', 'invitation from the link');
    await p2.close();
    unwatch(p2);
  });

  await test('onboarding: sign in, choose the folder, first sync, open', async () => {
    await page.locator('[data-method=password]').click();
    assert((await page.locator('input[name=invitation]').count()) === 0, 'only the fields of the chosen method');
    await page.fill('input[name=email]', EMAIL);
    await page.fill('input[name=password]', 'not the password');
    await shot(page, 'connect-3-signin');
    await page.locator('[data-action=connect]').click();
    await page.locator('.form-error', { hasText: T.wrong }).waitFor(); // translated server code
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await step(4).waitFor();
    await page.locator('[data-folder]', { hasText: '/home/demo/Memex' }).waitFor();
    await page.locator('[data-action=change-folder]').click();
    await page.fill('input[name=local_folder]', 'relative/path');
    await page.keyboard.press('Enter');
    await page.locator('.form-error').waitFor();
    await page.fill('input[name=local_folder]', '/home/demo/Notes');
    await page.keyboard.press('Enter');
    await page.locator('[data-folder]', { hasText: '/home/demo/Notes' }).waitFor();
    await shot(page, 'connect-4-folder');
    await page.locator('[data-action=next]').click();
    await step(5).waitFor();
    const brain = page.locator(`[data-list=first-sync] [data-brain=${SLUG}]`);
    await brain.waitFor();
    await shot(page, 'connect-5-sync');
    await eventually(async () => (await brain.getAttribute('data-done')) === 'true', 'the first sync finishes', 15000);
    await page.locator('[data-action=open]').click();
    await page.waitForURL(`**/b/${SLUG}`);
    await row(page, 'Clients').waitFor();
    assert((await page.locator('.avatar-btn').count()) === 1, 'signed in without a login screen');
  });

  if (!real) {
    await test('sync status: footer, panel, sync now, open folder', async () => {
      const button = page.locator('.sync-btn');
      await button.waitFor();
      await eventually(async () => (await button.innerText()).includes(T.upToDate), 'idle after the first sync');
      await control({ brains: [{ slug: SLUG, pending: 3 }] });
      await eventually(async () => (await button.innerText()).includes(T.pending), 'pending changes arrive over the event stream');
      await button.click();
      const panel = page.locator('.dialog [data-sync-panel]');
      await panel.locator(`.sync-row[data-brain=${SLUG}]`, { hasText: T.pending }).waitFor();
      await shot(page, 'sync-panel');
      await panel.locator('[data-action=sync-now]').click();
      await eventually(async () => (await panel.locator(`.sync-row[data-brain=${SLUG}]`).innerText()).includes(T.upToDate), 'sync now empties the queue');
      await panel.locator('[data-action=open-folder]').click();
      await eventually(async () => (await calls()).some((c) => c.call === 'open-folder'), 'open folder reaches the device');
      assert((await calls()).some((c) => c.call === 'sync'), 'sync was requested');
      await page.keyboard.press('Escape');
    });

    await test('offline: banner, and server screens say "needs a connection" without toasts', async () => {
      await control({ offline: true });
      const button = page.locator('.sync-btn');
      await eventually(async () => (await button.getAttribute('data-sync')) === 'offline', 'the footer shows offline');
      await button.click();
      await page.locator('.dialog [data-notice=offline]', { hasText: T.offline }).waitFor();
      await shot(page, 'sync-offline');
      await page.keyboard.press('Escape');
      // Notes still open (they are local).
      await page.goto(`${url}/b/${SLUG}/${enc('Clients/Boulangerie Martin/brief.md')}`);
      await page.locator('h1.note-title').waitFor();
      for (const screen of ['/admin/members', '/admin/invitations', '/settings/connected', '/admin/audit']) {
        await page.goto(url + screen);
        await page.locator('[data-notice=needs-connection]', { hasText: T.needs }).waitFor();
        await sleep(300);
        assert((await page.locator('.toast.error').count()) === 0, `no error toast on ${screen}`);
      }
      await shot(page, 'needs-connection');
      await control({ offline: false });
      await page.goto(url + '/admin/members');
      await page.locator('[data-table=members] tbody tr').first().waitFor();
      assert((await page.locator('[data-notice=needs-connection]').count()) === 0, 'back online: the notice is gone');
    });

    await test('conflicts: side-by-side diff, keep mine / keep theirs / keep both', async () => {
      const make = async (name) => {
        const path = `Clients/${name}.md`;
        const copy = `Clients/${name} (conflict).md`;
        await S.write(SLUG, path, `# ${name}\n\nRendez-vous lundi matin avec le client pour dire bonjour.\nLigne commune.\n`);
        await S.write(SLUG, copy, `# ${name}\n\nRendez-vous lundi matin avec le client pour dire bonsoir.\nLigne commune.\n`);
        return { path, conflict_path: copy };
      };
      const [a, b, c] = [await make('conflit-a'), await make('conflit-b'), await make('conflit-c')];
      await control({ brains: [{ slug: SLUG, conflicts: [a, b, c] }] });
      await page.goto(`${url}/b/${SLUG}`);
      const button = page.locator('.sync-btn');
      await eventually(async () => (await button.getAttribute('data-sync') || '').startsWith('conflicts'), 'the footer shows conflicts');
      const openConflict = async (conflict) => {
        if (!(await page.locator('.dialog [data-sync-panel]').count())) await button.click();
        await page.locator(`[data-list=conflicts] [data-conflict="${conflict.path}"]`).click();
        await page.locator('[data-conflict-dialog] .diff-pair').first().waitFor();
      };
      // Keep mine: the note takes my text, the copy goes.
      await openConflict(a);
      const dialog = page.locator('[data-conflict-dialog]');
      assert((await dialog.locator('.del .w').allInnerTexts()).join(' ').includes('bonjour'), 'their words are marked');
      assert((await dialog.locator('.add .w').allInnerTexts()).join(' ').includes('bonsoir'), 'my words are marked');
      await shot(page, 'conflict');
      await dialog.locator('[data-action=keep-mine]').click();
      await eventually(async () => (await S.read(SLUG, a.path)).includes('bonsoir'), 'my version is now the note');
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(a.conflict_path)}`)).status() === 404, 'the copy is deleted');
      await eventually(async () => (await page.locator(`[data-conflict="${a.path}"]`).count()) === 0, 'the conflict leaves the list');
      // Keep theirs: only the copy goes.
      await openConflict(b);
      await dialog.locator('[data-action=keep-theirs]').click();
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(b.conflict_path)}`)).status() === 404, 'the copy is deleted');
      assert((await S.read(SLUG, b.path)).includes('bonjour'), 'the server version stays');
      // Keep both: the copy becomes an ordinary note.
      await eventually(async () => (await page.locator(`[data-conflict="${b.path}"]`).count()) === 0, 'second conflict resolved');
      await openConflict(c);
      await dialog.locator('[data-action=keep-both]').click();
      const kept = `Clients/conflit-c (${T.copy}).md`;
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(kept)}`)).status() === 200, 'the copy is kept under a plain name');
      assert((await S.read(SLUG, c.path)).includes('bonjour') && (await S.read(SLUG, kept)).includes('bonsoir'), 'both versions exist');
      await eventually(async () => (await button.innerText()).includes(T.upToDate), 'no conflict left');
      for (const f of [a.path, b.path, c.path, kept]) await S.del(`/brains/${SLUG}/files/${enc(f)}`);
    });
  }

  await test('this device: details, update check and external links through the shell', async () => {
    await page.goto(url + '/settings/device');
    const panel = page.locator('[data-panel=device]');
    await panel.locator('[data-field=server]').waitFor();
    if (!real) {
      assert((await panel.locator('[data-field=server]').innerText()) === BASE, 'server address');
      assert((await panel.locator('[data-field=folder]').innerText()) === '/home/demo/Notes', 'local folder');
    }
    assert((await page.locator('[data-action=check-updates]').count()) === 0, 'no update button outside the shell');
    await page.locator('[data-panel=sync] [data-sync-panel]').waitFor();
    await shot(page, 'device');
    // Inside the shell: the button exists, and links that leave the app go through it.
    const shell = await ctx.newPage();
    watch(shell, 'shell');
    await shell.addInitScript(() => {
      window.__invoked = [];
      window.__TAURI__ = { core: { invoke: (command, args) => { window.__invoked.push([command, args]); return Promise.resolve(null); } } };
    });
    await shell.goto(url + '/settings/device');
    await shell.locator('[data-action=check-updates]').click();
    await eventually(async () => (await shell.evaluate(() => window.__invoked.map((c) => c[0]))).includes('check_for_updates'), 'the shell is asked to check for updates');
    await S.write(SLUG, 'Clients/liens.md', '# Liens\n\n[Site externe](https://example.org/page)\n');
    await shell.goto(`${url}/b/${SLUG}/Clients/liens.md`);
    if (await shell.locator('.cm-content').count()) await shell.locator('[data-action=toggle-edit]').click();
    await shell.locator('.md a.external').click();
    await eventually(async () => (await shell.evaluate(() => window.__invoked)).some((c) => c[0] === 'open_external' && c[1].url === 'https://example.org/page'), 'external links are handed to the shell');
    assert(new URL(shell.url()).pathname.endsWith('liens.md') && (await ctx.pages()).length === 2, 'the app window did not navigate or open a tab');
    await S.del(`/brains/${SLUG}/files/Clients/liens.md`);
    await shell.close();
    unwatch(shell);
  });

  await test('phone: onboarding and sync status at phone size', async () => {
    const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await ctx.storageState() });
    const mp = await phone.newPage();
    watch(mp, 'phone');
    await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await mp.goto(url + '/settings/more');
    await mp.locator('[data-list=settings] a[href="/settings/device"]').tap();
    await mp.locator('[data-panel=sync] [data-sync-panel]').waitFor();
    assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'fits the screen');
    await shot(mp, 'mobile-device');
    await phone.close();
    unwatch(mp);
  });

  await test('disconnect: typed confirmation when local notes are deleted too', async () => {
    await page.goto(url + '/settings/device');
    await page.locator('[data-action=disconnect]').click();
    const confirm = page.locator('[data-action=disconnect-confirm]');
    assert(!(await page.locator('input[name=remove_local_data]').isChecked()), 'deleting local notes is off by default');
    assert(await confirm.isEnabled(), 'a plain disconnect needs no typing');
    await page.locator('input[name=remove_local_data]').check();
    assert(await confirm.isDisabled(), 'deleting local notes needs the typed confirmation');
    await page.fill('input[name=confirm-host]', new URL(real ? url : BASE).host);
    await confirm.click();
    await page.waitForURL('**/connect');
    await page.locator('[data-connect][data-step="1"]').waitFor();
    if (!real) {
      const last = (await calls()).filter((c) => c.call === 'disconnect').pop();
      assert(last && last.body.remove_local_data === true, 'the choice reaches the device');
    }
    // Onboarding at phone size.
    const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    const mp = await phone.newPage();
    watch(mp, 'phone-onboarding');
    await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await mp.goto(url + '/');
    await mp.locator('[data-connect][data-step="1"]').waitFor();
    assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'onboarding fits a phone');
    await mp.locator('[data-action=next]').tap();
    await mp.locator('input[name=server]').waitFor();
    await shot(mp, 'mobile-connect');
    await phone.close();
    unwatch(mp);
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  await browser.close();
  if (local) local.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
