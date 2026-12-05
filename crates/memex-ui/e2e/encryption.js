// End-to-end suite of encrypted brains: the operator offers them, a person
// creates one (recovery key first), encrypts an existing one, and resets a
// password with the recovery key.
//
// Started by run.sh against a server of its own (BASE, SETUP_KEY, WORK):
// it changes an instance setting and scans the data directory.
'use strict';
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright');
const { suite, assert, eventually, LANG, WORK, PASSWORD } = require('./lib');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const EMAIL = 'admin.encrypted@example.org';
const SECRET = 'zqsecretmarkerxk';
const FOLDER = 'zqfoldermarkerxk';
const T = {
  en: { saved: 'Saved', locked: 'This brain is encrypted', warning: 'encrypted brain' },
  fr: { saved: 'Enregistrée', locked: 'Ce brain est chiffré', warning: 'brain(s) chiffré(s)' },
}[LANG];

// True when `marker` shows in the name or the bytes of a file under `dir`.
function onDisk(dir, marker) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.name.includes(marker)) return true;
    if (entry.isDirectory()) {
      if (onDisk(full, marker)) return true;
    } else if (fs.readFileSync(full).includes(marker)) {
      return true;
    }
  }
  return false;
}

(async () => {
  const browser = await chromium.launch();
  const { test, watch, newContext, api, shot, finish } = suite('encryption', BASE);
  console.log(`== encryption suite on ${BASE} ==`);
  const ctx = await newContext(browser);
  const A = api(ctx);
  await A.post('/auth/bootstrap', { key: KEY, email: EMAIL, name: 'Admin Encrypted', password: PASSWORD });
  const page = await ctx.newPage();
  watch(page, 'admin');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
  let recoveryKey = '';

  const recoveryDialog = async () => {
    await page.fill('input[name=recovery-password]', PASSWORD);
    await page.click('[data-form=recovery-password] button[type=submit]');
    const shown = page.locator('[data-recovery-key]');
    await shown.waitFor();
    const key = (await shown.innerText()).trim();
    assert(key.split('-').length === 13, `a recovery key of 13 groups: ${key}`);
    const go = page.locator('[data-action=recovery-confirm]');
    assert(await go.isDisabled(), 'the key must be confirmed as saved first');
    await shot(page, 'encryption-recovery-key');
    await page.check('input[name=recovery-saved]');
    await go.click();
    return key;
  };

  await test('nothing about encryption is shown until the operator offers it', async () => {
    assert((await A.get('/me')).encryption === undefined, 'no encryption block in /me');
    await page.goto(`${BASE}/admin/brains`);
    await page.click('[data-action=new-brain]');
    await page.locator('input[name=brain-name]').waitFor();
    assert((await page.locator('input[name=brain-encrypted]').count()) === 0, 'no checkbox');
    await page.keyboard.press('Escape');
    await page.goto(`${BASE}/settings/profile`);
    await page.locator('[data-panel=password]').waitFor();
    assert((await page.locator('[data-panel=encryption]').count()) === 0, 'no panel in the account page');
  });

  await test('the operator offers encrypted brains; the key pair comes with the next sign-in', async () => {
    await page.goto(`${BASE}/admin/settings`);
    const form = page.locator('[data-form=instance]');
    await form.locator('select[name=brain_encryption]').selectOption('optional');
    await form.locator('button[type=submit]').click();
    await eventually(async () => (await A.get('/admin/settings')).brain_encryption === 'optional', 'setting saved');
    // This session was opened before: it is told to sign in again.
    await page.goto(`${BASE}/admin/brains`);
    await page.click('[data-action=new-brain]');
    const box = page.locator('input[name=brain-encrypted]');
    await box.waitFor();
    assert(await box.isDisabled(), 'the box is there, disabled, until the next sign-in');
    await page.keyboard.press('Escape');
    await A.post('/auth/login', { email: EMAIL, password: PASSWORD });
    assert((await A.get('/me')).encryption.unlocked === true, 'the new session holds the account key');
  });

  await test('creating an encrypted brain shows the recovery key first, then a badge', async () => {
    await page.goto(`${BASE}/admin/brains`);
    await page.click('[data-action=new-brain]');
    await page.fill('input[name=brain-name]', 'Vault');
    const box = page.locator('input[name=brain-encrypted]');
    assert(!(await box.isChecked()), 'unchecked by default when the setting is "optional"');
    await box.check();
    await page.click('.dialog-actions button[type=submit]');
    recoveryKey = await recoveryDialog();
    await page.waitForURL(/\/b\/vault|\/vault/);
    await A.write('vault', `${FOLDER}/plan.md`, `# Plan\n\nThe ${SECRET} plan.\n`);
    await page.goto(`${BASE}/admin/brains`);
    await page.locator('tr[data-brain=vault] [data-badge=encrypted]').waitFor();
    assert((await page.locator('tr[data-brain=vault] [data-action=encrypt]').count()) === 0, 'nothing left to encrypt');
    await shot(page, 'encryption-badge');
    assert((await A.read('vault', `${FOLDER}/plan.md`)).includes(SECRET), 'its member reads it');
    assert(!onDisk(path.join(WORK, 'data'), SECRET) && !onDisk(path.join(WORK, 'data'), FOLDER), 'nothing readable on disk');
    // The account page says where things stand.
    await page.goto(`${BASE}/settings/profile`);
    await page.locator('[data-panel=encryption] [data-encryption-session=unlocked]').waitFor();
    await page.locator('[data-panel=encryption]', { hasText: T.saved }).waitFor();
  });

  await test('an existing brain is encrypted from its row, after a confirmation that says what it costs', async () => {
    const made = await A.post('/brains', { name: 'Journal' });
    await A.write(made.brain.slug, 'day.md', `Dear ${SECRET}.\n`);
    assert(onDisk(path.join(WORK, 'data'), SECRET), 'a clear brain is readable on disk');
    await page.goto(`${BASE}/admin/brains`);
    await page.click(`tr[data-brain=${made.brain.slug}] [data-action=encrypt]`);
    const go = page.locator('[data-action=confirm-encrypt]');
    await go.waitFor();
    assert(await go.isDisabled(), 'the consequences must be acknowledged first');
    assert((await page.locator('[data-form=encrypt-brain] li').count()) === 5, 'five consequences are listed');
    await shot(page, 'encryption-convert');
    await page.check('input[name=encrypt-understood]');
    await go.click();
    await page.locator(`tr[data-brain=${made.brain.slug}] [data-badge=encrypted]`).waitFor();
    assert((await A.read(made.brain.slug, 'day.md')).includes(SECRET), 'still readable by its member');
    assert(!onDisk(path.join(WORK, 'data'), SECRET), 'and no longer on disk');
  });

  const resetPage = async (session) => {
    const me = await session.get('/me');
    const link = await session.post(`/users/${me.user.id}/reset-link`, {});
    const other = await newContext(browser);
    const reset = await other.newPage();
    watch(reset, 'reset');
    await reset.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await reset.goto(BASE + new URL(link.url).pathname);
    await reset.locator('[data-panel=reset-encrypted]', { hasText: T.warning }).waitFor();
    return { other, reset, submit: reset.locator('button[type=submit]') };
  };
  let afterReset;

  await test('a password reset says what is at stake and keeps the brains with the recovery key', async () => {
    const { other, reset, submit } = await resetPage(A);
    await reset.fill('input[name=password]', PASSWORD + ' 2');
    assert(await submit.isDisabled(), 'no reset without the recovery key or an explicit forfeit');
    await shot(reset, 'encryption-reset');
    await reset.fill('input[name=recovery_key]', recoveryKey);
    await submit.click();
    await reset.waitForURL((u) => !u.pathname.startsWith('/reset'));
    afterReset = api(other);
    assert((await afterReset.read('vault', `${FOLDER}/plan.md`)).includes(SECRET), 'the recovery key kept the brain');
  });

  await test('without the recovery key the account goes on and its encrypted brains stay locked', async () => {
    const { other, reset, submit } = await resetPage(afterReset);
    await reset.fill('input[name=password]', PASSWORD + ' 3');
    await reset.check('input[name=forfeit_encrypted]');
    await submit.click();
    await reset.waitForURL((u) => !u.pathname.startsWith('/reset'));
    const brains = (await api(other).get('/brains')).brains;
    assert(brains.every((b) => b.locked === 'error-brain-key-lost'), 'listed, locked: ' + JSON.stringify(brains));
    await reset.goto(`${BASE}/b/vault`);
    await reset.locator('[data-state=brain-locked]', { hasText: T.locked }).waitFor();
    await shot(reset, 'encryption-locked');
    assert(!onDisk(path.join(WORK, 'data'), SECRET), 'still nothing readable on disk');
  });

  const code = finish();
  await browser.close();
  process.exit(code);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
