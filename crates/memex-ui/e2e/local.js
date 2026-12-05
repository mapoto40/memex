// End-to-end suite of Local mode in the desktop app: choosing it at first
// run, working without a server, what the interface no longer offers, and
// connecting to a server afterwards.
//
// Like desktop.js, it runs against the test double of the local instance,
// or against a real one when DESKTOP_BASE is set. With a real instance the
// caller restarts the app between two runs:
//   PHASE=first    from the first-run screen to a brain with notes
//   PHASE=restart  everything is still there, then Local → server
// The double plays both in one run; it cannot show edits made on disk, a
// restart, or the hand-over of the brains (the core's own tests and the
// real instance cover those).
'use strict';
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright');
const { suite, assert, eventually, LANG, PASSWORD } = require('./lib');
const double = require('./desktop-double');

const BASE = process.env.BASE;
const EMAIL = process.env.ADMIN_EMAIL || 'matteo.leroy@example.org';
const PHASE = process.env.PHASE || 'all';
const BRAIN = 'Carnet local';
const SLUG = 'carnet-local';

const T = {
  en: { badge: 'On this device only', nothing: 'Nothing leaves it', backup: 'back up the notes folder yourself', ai: 'AI assistants cannot connect in Local mode', needs: 'This needs a Memex server', uploaded: 'uploaded to the account', stays: 'stays in Local mode' },
  fr: { badge: 'Sur cet appareil uniquement', nothing: 'Rien n’en sort', backup: 'sauvegarde toi-même le dossier des notes', ai: 'Les assistants IA ne peuvent pas se connecter en mode local', needs: 'Ceci demande un serveur Memex', uploaded: 'envoyés sur le compte', stays: 'reste en mode local' },
}[LANG];

(async () => {
  const browser = await chromium.launch();
  let local = null;
  let url = '';
  let secret = '';
  let real = false;
  if (process.env.DESKTOP_BASE) {
    const entry = new URL(process.env.DESKTOP_BASE);
    url = entry.origin;
    secret = entry.searchParams.get('secret') || '';
    real = await fetch(url + '/api/v1/desktop/state', { headers: { cookie: `memex_desktop=${secret}` } })
      .then((r) => r.ok)
      .catch(() => false);
  }
  if (!real && process.env.SETUP_KEY) {
    // A server of its own: the account is created here.
    const res = await fetch(BASE + '/api/v1/auth/bootstrap', {
      method: 'POST', headers: { 'content-type': 'application/json', origin: BASE },
      body: JSON.stringify({ key: process.env.SETUP_KEY, email: EMAIL, name: 'Mattéo Leroy', password: PASSWORD }),
    });
    assert(res.ok, 'the test account is created: ' + res.status);
  }
  if (!real) {
    local = await double.start(BASE);
    url = local.url;
    // The account that plays the local instance behind the double.
    const standIn = await fetch(url + '/__double/local-account', { method: 'POST', body: JSON.stringify({ email: EMAIL, password: PASSWORD }) });
    assert(standIn.ok, 'the stand-in account signs in');
  }
  const { test, skip, watch, unwatch, newContext, api, row, shot, finish, consoleErrors } = suite('local', url);
  console.log(`== local mode suite on ${url} (${real ? `real local instance, phase ${PHASE}` : 'test double of the local instance'}) ==`);
  const first = PHASE !== 'restart';
  const second = PHASE !== 'first';

  const serverCtx = await newContext(browser);
  const S = api(serverCtx, BASE);
  await S.post('/auth/login', { email: EMAIL, password: PASSWORD });

  const ctx = await newContext(browser, { deviceScaleFactor: 2 });
  if (real) await ctx.addCookies([{ name: 'memex_desktop', value: secret, url }]);
  const D = api(ctx, url);
  const page = await ctx.newPage();
  watch(page, 'local');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
  const step = (n) => page.locator(`[data-connect][data-step="${n}"]`);
  const refused = async (p) => {
    const res = await D.raw(p);
    return res.status() === 409 && (await res.json()).error.code === 'error-local-mode';
  };

  if (first) {
    await test('first run: Local is one of three answers, and says what it means', async () => {
      // A device that was linked to a server starts over, without its replicas.
      const before = await D.get('/desktop/state');
      if (before.connected) await D.post('/desktop/disconnect', { remove_local_data: true });
      await page.goto(url + '/');
      await page.waitForURL('**/connect');
      await step(1).waitFor();
      await page.locator('[data-action=next]').click();
      await step(2).waitFor();
      for (const mode of ['hosted', 'self_hosted', 'local']) await page.locator(`[data-mode=${mode}]`).waitFor();
      assert((await page.locator('[data-notice=local]').count()) === 0, 'nothing about Local before it is chosen');
      await page.locator('[data-mode=local]').click();
      const notice = page.locator('[data-notice=local]');
      await notice.waitFor();
      const text = await notice.innerText();
      for (const said of [T.nothing, T.backup, T.ai]) assert(text.includes(said), `the choice says: ${said}\n${text}`);
      assert((await page.locator('input[name=server], input[name=email], input[name=password]').count()) === 0, 'no address, no account, no password');
      await page.fill('input[name=local_name]', 'Ada');
      await shot(page, 'connect-local');
      await page.locator('[data-action=next]').click();
      // No sign-in step: straight to the folder, then into the app.
      await step(4).waitFor();
      await page.locator('[data-folder]').waitFor();
      await page.locator('[data-action=next]').click();
      await eventually(async () => !page.url().includes('/connect'), 'the app opens without a first sync');
      const state = await D.get('/desktop/state');
      assert(state.mode === 'local' && state.connected === false && state.server_url === null, 'Local: ' + JSON.stringify([state.mode, state.connected, state.server_url]));
      assert(state.user.name === 'Ada' && state.user.email === '', 'an identity without an address: ' + JSON.stringify(state.user));
      const status = await D.get('/status');
      assert(status.local === true && status.connected === false, 'the status says Local');
    });

    await test('local: a brain and its notes are created without a server', async () => {
      await page.goto(url + '/admin/brains');
      await page.locator('[data-action=new-brain]').click();
      await page.fill('input[name=brain-name]', BRAIN);
      await page.keyboard.press('Enter');
      await page.waitForURL(`**/b/${SLUG}`);
      await D.write(SLUG, 'Idées.md', '# Idées\n\nÉcrit hors ligne, mot-repère.\n');
      await D.write(SLUG, 'Projets/Plan.md', '# Plan\n');
      await row(page, 'Idées.md').waitFor();
      await row(page, 'Idées.md').click();
      await page.locator('.md', { hasText: 'mot-repère' }).waitFor();
      const found = await D.get(`/brains/${SLUG}/search?q=mot-rep%C3%A8re`);
      assert(found.hits.length === 1, 'the note is indexed locally');
      const history = await D.get(`/brains/${SLUG}/history/Id%C3%A9es.md`);
      assert(history.changes.length === 1, 'and has a local history');
      await shot(page, 'local-note');
    });

    if (real) {
      await test('local: an edit made by another program shows up', async () => {
        const folder = (await D.get('/desktop/state')).local_folder;
        assert(fs.existsSync(path.join(folder, SLUG, 'Idées.md')), 'the note is a plain file in the notes folder');
        fs.writeFileSync(path.join(folder, SLUG, 'Depuis un éditeur.md'), '# Écrit ailleurs\n\nligne-externe\n');
        fs.appendFileSync(path.join(folder, SLUG, 'Idées.md'), '\nAjouté dans un autre éditeur.\n');
        await row(page, 'Depuis un éditeur.md').waitFor({ timeout: 15000 });
        await eventually(async () => (await D.read(SLUG, 'Idées.md')).includes('Ajouté dans un autre éditeur'), 'the edit is read back');
        const history = await D.get(`/brains/${SLUG}/history/Id%C3%A9es.md`);
        assert(history.changes.length === 2 && history.changes[0].via === 'external', 'recorded as made outside the app: ' + JSON.stringify(history.changes.map((c) => c.via)));
      });
    } else {
      skip('local: an edit made by another program shows up', 'the test double has no folder; run-desktop.sh covers it');
    }

    await test('local: nothing is offered that needs a server', async () => {
      await page.goto(`${url}/b/${SLUG}`);
      await page.locator('[data-local-mode]', { hasText: T.badge }).waitFor();
      assert((await page.locator('[data-sync], [data-sync-dot]').count()) === 0, 'no sync status: nothing syncs');
      assert((await page.locator('[data-action=share-folder]').count()) === 0, 'no sharing');
      await page.locator('.avatar-btn').click();
      await page.locator('[data-field=account-line]', { hasText: T.badge }).waitFor();
      const menu = page.locator('.menu');
      assert((await menu.locator('a[href="/admin/brains"]').count()) === 1, 'brains are managed from the menu');
      assert((await menu.locator('a[href="/settings/connected"], a[href="/admin/members"], a[href="/admin/settings"], [data-action=sign-out]').count()) === 0, 'no connected AIs, members, administration or sign-out in the menu');
      await page.keyboard.press('Escape');

      await page.goto(url + '/settings/profile');
      await page.locator('[data-note=local-profile]').waitFor();
      assert((await page.locator('input[name=email], [data-panel=password], [data-panel=delete-account]').count()) === 0, 'no address, password or account to delete');
      assert((await page.locator('.subnav a[href="/settings/notifications"]').count()) === 0, 'no notifications tab');
      await page.locator('[data-panel=usage]').waitFor();
      await page.goto(url + '/settings/notifications');
      await page.locator('[data-panel=needs-server]', { hasText: T.needs }).waitFor();
      await page.goto(url + '/settings/connected');
      await page.locator('[data-panel=local-ai]', { hasText: T.ai }).waitFor();

      await page.goto(url + '/settings/device');
      const device = page.locator('[data-panel=device]');
      await device.locator('[data-field=mode][data-mode=local]').waitFor();
      assert((await device.locator('[data-field=server]').innerText()) === '', 'no server to name');
      const explained = await page.locator('[data-panel=local-mode]').innerText();
      for (const said of [T.nothing, T.backup, T.ai]) assert(explained.includes(said), `"This device" says: ${said}`);
      assert((await page.locator('[data-action=disconnect], [data-panel=sync]').count()) === 0, 'nothing to disconnect from, nothing to sync');
      await page.locator('[data-action=connect-server]').waitFor();
      await shot(page, 'device-local');

      // "Members and sharing" is the list of brains, which can be renamed.
      await page.goto(url + '/admin/members');
      const brains = page.locator('[data-table=brains]');
      await brains.locator(`[data-brain=${SLUG}]`).waitFor();
      assert((await page.locator('.subnav a[href="/admin/members"], .subnav a[href="/admin/invitations"]').count()) === 0, 'no members, no invitations');
      await brains.locator(`[data-brain=${SLUG}] [data-action=rename]`).click();
      await page.fill('input[name=brain-name]', BRAIN + ' 2');
      await page.keyboard.press('Enter');
      await brains.locator(`[data-brain=${SLUG}]`, { hasText: BRAIN + ' 2' }).waitFor();
      await brains.locator(`[data-brain=${SLUG}] [data-action=delete]`).click();
      await page.locator('[data-note=local-delete]').waitFor();
      await page.keyboard.press('Escape');

      // What only a server does is refused by the app itself, not relayed.
      for (const p of ['/users', '/invitations', '/me/authorizations', '/me/notifications', `/brains/${SLUG}/grants`]) {
        assert(await refused(p), `${p} is refused in Local mode`);
      }
      const res = await ctx.request.post(url + '/api/v1/desktop/disconnect', { data: { remove_local_data: true }, headers: { origin: url } });
      assert(res.status() === 409, 'no request removes the only copy');

      // At phone size.
      const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await ctx.storageState() });
      const mp = await phone.newPage();
      watch(mp, 'phone-local');
      await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
      await mp.goto(url + '/settings/more');
      await mp.locator('[data-list=tools] a[href="/admin/brains"]').waitFor();
      assert((await mp.locator('a[href="/settings/connected"], a[href="/settings/notifications"], a[href="/admin/members"], [data-action=sign-out]').count()) === 0, 'the same on a phone');
      await mp.locator('[data-list=settings] a[href="/settings/device"]').tap();
      await mp.locator('[data-panel=local-mode]').waitFor();
      assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'fits the screen');
      await shot(mp, 'mobile-device-local');
      await phone.close();
      unwatch(mp);
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });
  }

  if (second) {
    if (real) {
      await test('restart: Local mode, the brain and every note are still there', async () => {
        const state = await D.get('/desktop/state');
        assert(state.mode === 'local' && state.user.name === 'Ada', 'still Local, same identity: ' + JSON.stringify([state.mode, state.user]));
        await page.goto(`${url}/b/${SLUG}`);
        for (const note of ['Idées.md', 'Depuis un éditeur.md', 'Projets']) await row(page, note).waitFor();
        assert((await D.read(SLUG, 'Idées.md')).includes('Ajouté dans un autre éditeur'), 'with the edit made outside the app');
        const brains = (await D.get('/brains')).brains;
        assert(brains.length === 1 && brains[0].name === BRAIN + ' 2', 'the renamed brain: ' + JSON.stringify(brains.map((b) => b.name)));
        // Written while the app was closed.
        fs.writeFileSync(path.join(state.local_folder, SLUG, 'Pendant la pause.md'), 'écrit application fermée\n');
        await row(page, 'Pendant la pause.md').waitFor({ timeout: 15000 });
      });
    } else {
      skip('restart: Local mode, the brain and every note are still there', 'the test double has no restart; run-desktop.sh covers it');
    }

    await test('local → server: the screen says what happens, then links the device', async () => {
      await page.goto(url + '/settings/device');
      await page.locator('[data-action=connect-server]').click();
      await page.waitForURL('**/connect');
      await step(2).waitFor();
      const notice = page.locator('[data-notice=adopt]');
      await notice.waitFor();
      const text = await notice.innerText();
      for (const said of [T.uploaded, T.stays]) assert(text.includes(said), `the screen says: ${said}\n${text}`);
      assert((await page.locator('[data-mode=local]').count()) === 0, 'Local is not an answer here');
      await shot(page, 'connect-adopt');
      await page.locator('[data-mode=self_hosted]').click();
      await page.fill('input[name=server]', BASE);
      await page.locator('[data-action=next]').click();
      await step(3).waitFor();
      await page.fill('input[name=email]', EMAIL);
      await page.fill('input[name=password]', 'not the password');
      await page.locator('[data-action=connect]').click();
      await page.locator('.form-error').waitFor();
      assert((await D.get('/desktop/state')).mode === 'local', 'a refused sign-in leaves Local mode as it was');
      await page.fill('input[name=password]', PASSWORD);
      await page.locator('[data-action=connect]').click();
      await step(4).waitFor();
      const state = await D.get('/desktop/state');
      // Under run-desktop.sh the test server also stands in for the official instance.
      assert(state.connected && state.mode !== 'local' && state.server_url === BASE, 'linked: ' + JSON.stringify([state.mode, state.server_url]));
      await page.locator('[data-action=next]').click();
      await step(5).waitFor();
      await page.locator('[data-action=open]').click();
      await eventually(async () => !page.url().includes('/connect'), 'the app opens');
      await page.locator('.avatar-btn').click();
      await page.locator('[data-field=account-line]', { hasText: EMAIL }).waitFor();
      assert((await page.locator('.menu a[href="/settings/connected"]').count()) === 1, 'an ordinary connected app again');
      await page.keyboard.press('Escape');
    });

    if (real) {
      await test('local → server: the brain of the device is now a brain of the account', async () => {
        const adopted = await eventually(async () => (await S.get('/brains')).brains.find((b) => b.name === BRAIN + ' 2'), 'the brain exists on the server');
        await eventually(async () => (await S.raw(`/brains/${adopted.id}/files/Projets/Plan.md`)).ok(), 'its notes reach the server', 20000);
        for (const [note, said] of [['Idées.md', 'Ajouté dans un autre éditeur'], ['Depuis un éditeur.md', 'ligne-externe'], ['Pendant la pause.md', 'application fermée']]) {
          await eventually(async () => (await S.read(adopted.id, note)).includes(said), `${note} is on the server`, 20000);
        }
        const state = await D.get('/desktop/state');
        const folder = path.join(state.local_folder, adopted.slug);
        assert(fs.readFileSync(path.join(folder, 'Idées.md'), 'utf8').includes('mot-repère'), 'the folder stayed on the device, under the name of the brain');
        assert(!fs.existsSync(path.join(state.local_folder, '.memex-orphaned')), 'nothing was set aside');
        await eventually(async () => {
          const brain = (await D.get('/desktop/state')).sync.brains.find((b) => b.id === adopted.id);
          return brain && brain.pending === 0 && brain.status === 'idle';
        }, 'the brain is in sync', 20000);
        // And back: the server's edits arrive in the same folder.
        await S.write(adopted.id, 'Depuis le serveur.md', 'retour\n');
        await eventually(async () => fs.existsSync(path.join(folder, 'Depuis le serveur.md')), 'a note written on the server lands in the folder', 20000);
      });
    } else {
      skip('local → server: the brain of the device is now a brain of the account', 'the test double moves no brain; run-desktop.sh covers it');
      // The double created the brain on the shared test server: leave it as it was.
      const made = (await S.get('/brains')).brains.find((b) => b.slug === SLUG);
      if (made) await S.del(`/brains/${made.id}`);
    }
  }

  await browser.close();
  if (local) local.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
