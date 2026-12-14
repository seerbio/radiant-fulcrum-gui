/* Exercise the real browser UI and HTTP execution endpoints with the local Docker shim. */
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const { chromium } = require('playwright');
const { expect: baseExpect } = require('playwright/test');
const expect = baseExpect.configure({ timeout: 15_000 });

const baseUrl = process.env.QUEUE_TEST_URL || 'http://127.0.0.1:8080';
const eventsPath = process.env.QUEUE_TEST_EVENTS;
const resultsDirectory = path.resolve(__dirname, '../../test-results/browser');
const queueKey = 'radiant_fulcrum_queue';
const marker = '[queue-browser-simulation]';
const report = { baseUrl, startedAt: new Date().toISOString(), cases: [], pageErrors: [] };

async function waitForServer() {
  const deadline = Date.now() + 120_000;
  let lastError;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(baseUrl, { signal: AbortSignal.timeout(3_000) });
      if (response.ok) return;
      lastError = `HTTP ${response.status}`;
    } catch (error) {
      lastError = error.message;
    }
    await new Promise(resolve => setTimeout(resolve, 1_000));
  }
  throw new Error(`Server did not become ready within 120 seconds: ${lastError}`);
}

function config(name, overrides = {}) {
  return {
    library: `/tmp/radiant-browser-fixtures/${name}.tsv`,
    fasta: '/tmp/radiant-browser-fixtures/proteins.fasta',
    config: '/tmp/radiant-browser-fixtures/custom.toml',
    search_mode: 'Mbr',
    fdr_thresh: '0.005',
    threads: '3',
    results_dir: `/tmp/radiant-browser-fixtures/results-${name}`,
    mzml_files: [
      '/tmp/radiant-browser-fixtures/sample one.mzML',
      '/tmp/radiant-browser-fixtures/測定.mzML',
    ],
    img: 'seerbio/radiant-fulcrum:browser-test',
    check_image_updates: false,
    ...overrides,
  };
}

function step(name, overrides = {}) {
  return { id: `browser-${name}`, config: config(name, overrides) };
}

function toml(steps) {
  if (!steps.length) return 'steps = []\n';
  return steps.map(item => {
    const fields = Object.entries(item.config)
      .filter(([, value]) => value !== null && value !== undefined)
      .map(([key, value]) => `${key} = ${JSON.stringify(value)}`);
    return `[[steps]]\nid = ${JSON.stringify(item.id)}\n[steps.config]\n${fields.join('\n')}\n`;
  }).join('\n');
}

// Read only the schema emitted by the app's TOML serializer. Fixtures contain
// JSON-compatible basic strings and arrays; this is deliberately not a TOML parser.
function parseSavedQueue(text) {
  if (/^\s*steps\s*=\s*\[\s*\]\s*$/.test(text)) return [];
  return text.split('[[steps]]').slice(1).map(section => {
    const [identity, fields] = section.split('[steps.config]');
    const id = JSON.parse(identity.match(/^\s*id\s*=\s*(.+)$/m)[1]);
    const savedConfig = { config: null, img: null };
    for (const key of Object.keys(config('schema'))) {
      const pattern = key === 'mzml_files'
        ? new RegExp(`^${key}\\s*=\\s*(\\[[\\s\\S]*?\\])`, 'm')
        : new RegExp(`^${key}\\s*=\\s*(.+)$`, 'm');
      const match = fields.match(pattern);
      if (match) savedConfig[key] = JSON.parse(match[1].replace(/,\s*\]/g, ']'));
    }
    return { id, config: savedConfig };
  });
}

function events() {
  if (!fs.existsSync(eventsPath)) return [];
  return fs.readFileSync(eventsPath, 'utf8').split('\n').filter(Boolean).map(JSON.parse);
}

function verifySequential(recorded, names, exitCodes = names.map(() => 0)) {
  assert.deepEqual(
    recorded.map(item => [item.event, item.step]),
    names.flatMap(name => [['start', `${name}.tsv`], ['end', `${name}.tsv`]]),
    'Exactly one start/end pair must occur for each expected workflow.',
  );
  for (let index = 0; index < names.length; index += 1) {
    assert.equal(recorded[index * 2 + 1].exit_code, exitCodes[index]);
    assert.ok(recorded[index * 2].time_ns <= recorded[index * 2 + 1].time_ns);
    if (index > 0) {
      assert.ok(recorded[index * 2 - 1].time_ns <= recorded[index * 2].time_ns,
        'The next workflow must start after the previous workflow ends.');
    }
  }
}

async function main() {
  assert.equal(process.env.QUEUE_BROWSER_TEST, '1',
    'Set QUEUE_BROWSER_TEST=1 for both this harness and the controlled app server.');
  assert.ok(eventsPath && path.isAbsolute(eventsPath),
    'Set QUEUE_TEST_EVENTS to the same absolute path used by the controlled app server.');
  const dockerPath = execFileSync('which', ['docker'], { encoding: 'utf8' }).trim();
  assert.equal(fs.realpathSync(dockerPath), fs.realpathSync(path.join(__dirname, 'docker')),
    'The browser-test Docker shim must be first on PATH.');
  assert.ok(['127.0.0.1', 'localhost', '[::1]'].includes(new URL(baseUrl).hostname),
    'Use a local controlled server.');
  fs.mkdirSync(resultsDirectory, { recursive: true });
  for (const entry of fs.readdirSync(resultsDirectory)) {
    if (/-page\.txt$/.test(entry) || /^[QR]\d.*\.png$/.test(entry)
      || ['results.json', 'docker-events.jsonl', 'console-success.log'].includes(entry)) {
      fs.unlinkSync(path.join(resultsDirectory, entry));
    }
  }
  fs.writeFileSync(eventsPath, '');
  await waitForServer();

  const browser = await chromium.launch({
    headless: process.env.QUEUE_TEST_HEADED !== '1',
    args: ['--no-sandbox'],
  });
  const context = await browser.newContext({ viewport: { width: 1440, height: 1100 }, acceptDownloads: true });
  const page = await context.newPage();
  page.setDefaultTimeout(15_000);
  page.on('pageerror', error => report.pageErrors.push(error.message));
  const output = page.locator('pre');
  const rows = page.locator('section ol > li');
  const button = name => page.getByRole('button', { name, exact: true });
  const namedInput = name => page.locator(`input[name=${JSON.stringify(name)}]`);
  // Server-rendered controls are visible before the WebAssembly event handlers
  // exist. Wait for Dioxus hydration before sending the first browser event.
  const hydrated = () => page.waitForFunction(() => typeof window.hydration_callback === 'function');
  const saveQueue = async () => {
    await button('Save queue').click();
    await expect(output).toContainText('Queue order and settings saved.');
    return parseSavedQueue(await page.evaluate(key => localStorage.getItem(key), queueKey));
  };
  const seed = async (steps, rawText = toml(steps)) => {
    await page.evaluate(({ key, value }) => {
      localStorage.setItem(key, value);
      localStorage.removeItem('radiant_fulcrum_last_files');
    }, { key: queueKey, value: rawText });
    await page.reload({ waitUntil: 'domcontentloaded' });
    await hydrated();
    await expect(page.getByRole('heading', { name: `Steps in queue (${steps.length})`, exact: true })).toBeVisible();
    await expect(rows).toHaveCount(steps.length);
  };
  const advanced = async () => {
    if (!await page.getByText('FDR Threshold', { exact: true }).isVisible()) {
      await page.getByRole('button', { name: /Advanced/ }).click();
    }
    await expect(page.locator('input[type="number"]').first()).toBeVisible();
  };
  const rowOrder = async expected => {
    await expect(rows).toHaveCount(expected.length);
    for (let index = 0; index < expected.length; index += 1) {
      await expect(rows.nth(index)).toContainText(`Step ${index + 1}:`);
      await expect(rows.nth(index)).toContainText(expected[index].config.results_dir);
    }
  };
  const check = async (id, title, task) => {
    const started = Date.now();
    const result = { id, title, status: 'running' };
    report.cases.push(result);
    try {
      await task();
      result.status = 'passed';
      console.log(`PASS ${id}: ${title}`);
    } catch (error) {
      result.status = 'failed';
      result.error = error.stack;
      fs.writeFileSync(path.join(resultsDirectory, `${id}-page.txt`), await page.locator('body').innerText());
      throw error;
    } finally {
      result.durationMs = Date.now() - started;
      result.screenshot = `${id}.png`;
      await page.screenshot({ path: path.join(resultsDirectory, result.screenshot), fullPage: true });
      fs.writeFileSync(path.join(resultsDirectory, 'results.json'), JSON.stringify(report, null, 2));
    }
  };

  try {
    await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
    await hydrated();
    await expect(button('Add to queue')).toBeVisible();

    await check('Q00', 'Add and Run reject missing required fields without launching a workflow', async () => {
      await button('Add to queue').click();
      await expect(output).toContainText('Cannot add step: Library is required.');
      await button('Run').click();
      await expect(output).toContainText('Cannot start run: Step 1: Library is required.');
      await expect(rows).toHaveCount(0);
      assert.equal(events().length, 0);
      await expect(button('Run queue')).toBeDisabled();
    });

    await check('Q01', 'Restored steps are numbered and Add takes an independent form snapshot', async () => {
      const original = step('A', { check_image_updates: true });
      await seed([original]);
      await rowOrder([original]);
      await button('Edit step 1').click();
      await namedInput('Library').fill('/tmp/radiant-browser-fixtures/snapshot.tsv');
      await button('Add to queue').click();
      await expect(rows).toHaveCount(2);
      await namedInput('Library').fill('/tmp/radiant-browser-fixtures/later-form-edit.tsv');
      const saved = await saveQueue();
      assert.deepEqual(saved[0], original);
      assert.notEqual(saved[1].id, original.id);
      assert.deepEqual(saved[1].config, {
        ...original.config,
        library: '/tmp/radiant-browser-fixtures/snapshot.tsv',
      });
      await expect(rows.nth(1)).toContainText('Step 2:');
    });

    await check('Q02', 'Edit restores every form option and explicit Update preserves step identity', async () => {
      const original = [step('A', { check_image_updates: true }), step('B')];
      await seed(original);
      await button('Edit step 1').click();
      await advanced();
      await expect(namedInput('Library')).toHaveValue('A.tsv');
      await expect(namedInput('FASTA')).toHaveValue('proteins.fasta');
      await expect(namedInput('Results Directory')).toHaveValue('results-A');
      await expect(namedInput('Radiant Config (optional)')).toHaveValue('custom.toml');
      await expect(page.locator('input[type="number"]').nth(0)).toHaveValue('0.005');
      await expect(page.locator('input[type="number"]').nth(1)).toHaveValue('3');
      await expect(page.getByRole('radio', { name: 'Match Between Runs (MBR)', exact: true })).toBeChecked();
      await expect(page.getByRole('switch', { name: 'Check for Docker image updates', exact: true })).toBeChecked();
      for (const filename of ['sample one.mzML', '測定.mzML']) {
        await expect(page.getByTitle(`/tmp/radiant-browser-fixtures/${filename}`, { exact: true })).toBeVisible();
      }
      await namedInput('Library').fill('/tmp/radiant-browser-fixtures/updated.tsv');
      await namedInput('FASTA').fill('/tmp/radiant-browser-fixtures/updated.fasta');
      await namedInput('Results Directory').fill('/tmp/radiant-browser-fixtures/results-updated');
      await namedInput('Radiant Config (optional)').fill('/tmp/radiant-browser-fixtures/updated.toml');
      await page.locator('input[type="number"]').nth(0).fill('0.02');
      await page.locator('input[type="number"]').nth(1).fill('7');
      await page.getByRole('radio', { name: 'Library-free', exact: true }).click();
      await page.getByRole('switch', { name: 'Check for Docker image updates', exact: true }).click();
      // Unsubmitted edits must leave the queue unchanged.
      assert.deepEqual(await saveQueue(), original);
      await button('Update step').click();
      await expect(button('Update step')).toHaveCount(0);
      const saved = await saveQueue();
      assert.equal(saved[0].id, original[0].id);
      assert.deepEqual(saved[1], original[1]);
      assert.deepEqual(saved[0].config, config('updated', {
        fasta: '/tmp/radiant-browser-fixtures/updated.fasta',
        config: '/tmp/radiant-browser-fixtures/updated.toml',
        search_mode: 'LibraryFree',
        fdr_thresh: '0.02',
        threads: '7',
      }));
    });

    await check('Q03', 'Deleting an edited step resets selection and an empty queue can be saved', async () => {
      const original = [step('A'), step('B'), step('C')];
      await seed(original);
      await button('Edit step 2').click();
      await expect(button('Update step')).toBeVisible();
      await button('Delete step 2').click();
      await expect(button('Update step')).toHaveCount(0);
      await expect(button('Cancel edit')).toHaveCount(0);
      assert.deepEqual(await saveQueue(), [original[0], original[2]]);
      await button('Delete step 1').click();
      await button('Delete step 1').click();
      await expect(rows).toHaveCount(0);
      await expect(button('Run queue')).toBeDisabled();
      assert.deepEqual(await saveQueue(), []);
      await page.reload({ waitUntil: 'domcontentloaded' });
      await expect(page.getByRole('heading', { name: 'Steps in queue (0)', exact: true })).toBeVisible();
    });

    await check('Q05-Q08', 'Move up/down enforces boundaries and Save restores order and all settings', async () => {
      const original = [
        step('A', { check_image_updates: true }),
        step('B', { config: null, img: null, search_mode: 'LibraryFree', threads: '0' }),
        step('C'),
      ];
      await seed(original);
      await expect(button('Move step 1 up')).toBeDisabled();
      await expect(button('Move step 3 down')).toBeDisabled();
      await button('Move step 2 up').click();
      await rowOrder([original[1], original[0], original[2]]);
      await button('Move step 1 down').click();
      await rowOrder(original);
      await button('Move step 2 down').click();
      const ordered = [original[0], original[2], original[1]];
      await rowOrder(ordered);
      assert.deepEqual(await saveQueue(), ordered);
      await page.reload({ waitUntil: 'domcontentloaded' });
      await rowOrder(ordered);
      assert.deepEqual(await saveQueue(), ordered);
    });

    await check('Q04-Q06-Q07', 'Queue runs once in order, locks controls, clears live output, and exports exact log bytes', async () => {
      const original = [step('A'), step('B'), step('C')];
      await seed(original);
      await button('Edit step 1').click();
      const eventOffset = events().length;
      // Two immediate browser clicks must still produce one queue.
      await button('Run queue').evaluate(element => { element.click(); element.click(); });
      await expect(page.locator('form button[type="submit"]')).toBeDisabled();
      await expect(page.locator('section button').first()).toBeDisabled();
      for (const name of ['Add to queue', 'Save queue', 'Update step', 'Cancel edit', 'Edit step 1', 'Delete step 1', 'Move step 2 up']) {
        await expect(button(name)).toBeDisabled();
      }
      await expect(output).toContainText(`${marker} start A.tsv`);
      await expect(rows.nth(0).getByRole('status')).toHaveText('Running');
      await button('Clear log').click();
      await expect(output).toHaveText('');
      await expect(output).toContainText(`${marker} progress A.tsv 🧬`);
      assert.ok(!(await output.textContent()).includes(`${marker} start A.tsv`),
        'Cleared lines must not be restored by a later full-output poll.');
      await expect(output).toContainText('Queue finished with exit code 0', { timeout: 45_000 });
      await expect(button('Run queue')).toBeEnabled();
      for (let index = 0; index < 3; index += 1) {
        await expect(rows.nth(index).getByRole('status')).toHaveText('Completed');
      }
      verifySequential(events().slice(eventOffset), ['A', 'B', 'C']);
      const visible = await output.textContent();
      assert.ok(visible.includes(`${marker} finish C.tsv`), 'Execution must use the simulation shim.');
      assert.ok(!visible.includes(`${marker} start A.tsv`));
      const downloaded = page.waitForEvent('download');
      await button('Save log').click();
      const download = await downloaded;
      assert.equal(download.suggestedFilename(), 'radiant-fulcrum.log');
      const target = path.join(resultsDirectory, 'console-success.log');
      await download.saveAs(target);
      assert.equal(fs.readFileSync(target, 'utf8'), visible);
      assert.deepEqual(await saveQueue(), original);
    });

    await check('R02', 'A failed second step stops the queue and marks the final step skipped', async () => {
      await seed([step('before'), step('fail'), step('after')]);
      const eventOffset = events().length;
      await button('Run queue').click();
      await expect(output).toContainText(`${marker} start before.tsv`);
      await expect(output).toContainText('Queue finished with exit code 17', { timeout: 30_000 });
      for (const [index, status] of ['Completed', 'Failed', 'Skipped'].entries()) {
        await expect(rows.nth(index).getByRole('status')).toHaveText(status);
      }
      await expect(output).toContainText('Remaining steps skipped because a step failed.');
      verifySequential(events().slice(eventOffset), ['before', 'fail'], [0, 17]);
      assert.ok(!(await output.textContent()).includes(`${marker} start after.tsv`));
    });

    await check('R11', 'Original Run executes the current form once and preserves all queued configurations', async () => {
      const original = [step('A'), step('B')];
      await seed(original);
      await button('Edit step 1').click();
      await namedInput('Library').fill('/tmp/radiant-browser-fixtures/single.tsv');
      const eventOffset = events().length;
      await button('Run').click();
      await expect(output).toContainText(`${marker} start single.tsv`);
      await expect(output).toContainText('Queue finished with exit code 0', { timeout: 20_000 });
      verifySequential(events().slice(eventOffset), ['single']);
      assert.deepEqual(await saveQueue(), original);
      await expect(rows).toHaveCount(2);
    });

    await check('R08', 'Corrupt browser queue storage reports an error and leaves a usable empty queue', async () => {
      await seed([], 'steps = [');
      await expect(output).toContainText('Unable to restore saved queue:');
      await expect(rows).toHaveCount(0);
      await expect(button('Add to queue')).toBeEnabled();
      await button('Add to queue').click();
      await expect(output).toContainText('Cannot add step: Library is required.');
    });

    assert.deepEqual(report.pageErrors, [], 'The browser must not emit unhandled JavaScript errors.');
    report.status = 'passed';
  } catch (error) {
    report.status = 'failed';
    report.error = error.stack;
    throw error;
  } finally {
    report.finishedAt = new Date().toISOString();
    report.events = events();
    fs.writeFileSync(path.join(resultsDirectory, 'results.json'), JSON.stringify(report, null, 2));
    fs.copyFileSync(eventsPath, path.join(resultsDirectory, 'docker-events.jsonl'));
    await browser.close();
  }
}

main().catch(error => {
  report.status = 'failed';
  report.error = error.stack;
  report.finishedAt = new Date().toISOString();
  fs.mkdirSync(resultsDirectory, { recursive: true });
  fs.writeFileSync(path.join(resultsDirectory, 'results.json'), JSON.stringify(report, null, 2));
  console.error(error);
  process.exitCode = 1;
});
