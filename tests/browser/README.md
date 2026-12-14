# Queue browser smoke tests

These tests drive the actual web GUI and HTTP execution endpoints. The `docker`
executable in this directory replaces Docker with controlled, sequential
workflows. It never invokes real Docker or processes scientific data.

Requirements: Node.js 18 or later, npm, Python 3, a Rust/Dioxus development
environment, and Chromium supported by Playwright.

Install the pinned browser-test dependencies:

```bash
cd tests/browser
npm ci
npx playwright install chromium
cd ../..
```

Start a dedicated local web/server build from the repository root, with the shim
first on the server's PATH:

```bash
export PATH="$PWD/tests/browser:$PATH"
export QUEUE_BROWSER_TEST=1
export QUEUE_TEST_EVENTS=/tmp/radiant-queue-browser-events.jsonl
dx serve --web --port 8080
```

In a second terminal, use the same environment and run the harness:

```bash
export PATH="$PWD/tests/browser:$PATH"
export QUEUE_BROWSER_TEST=1
export QUEUE_TEST_EVENTS=/tmp/radiant-queue-browser-events.jsonl
node tests/browser/smoke.cjs
```

Set `QUEUE_TEST_URL` if the dedicated local server uses a different address. Set
`QUEUE_TEST_HEADED=1` to show Chromium. Both commands must use the same event-file
path. Do not point the harness at another developer's running server: the server
must have the shim and guard variables above. The harness also checks its own
Docker resolution and confirms simulation markers in the displayed workflow log.

The suite covers required-field validation, numbered restored steps, independent
configuration snapshots, explicit updates, deletion during editing, move
boundaries, queue save/reload, explicit **Load queue** after unsaved changes,
missing/corrupt saves without losing the queue or editor, loading an explicitly
saved empty queue, sequential execution, duplicate-click prevention, disabled
mutation controls, Clear log during execution, exact downloaded log bytes,
failure/skip behavior, the original single-workflow Run button, and corrupt
browser storage.

The fifteen scenarios include **Stop** for both a queue and a single Run.
The shim starts a separate simulated container worker that survives termination
of its Docker CLI process. A controlled removal gate lets the harness verify
that editing and Load queue stay disabled while termination is pending. The
harness then releases the gate and requires actual worker termination and
container removal before the UI unlocks; later queued workflows must never
start. This verifies container cancellation rather than just killing the CLI.
An additional failure scenario disconnects the Docker CLI while its simulated
container remains alive and verifies cleanup before the queue unlocks.
Normal workflow execution takes about 3.5 seconds per simulated step.

Screenshots, the JSON result report, the downloaded console log, and recorded
start/end and container-termination events are written to the ignored
`test-results/browser/` directory. Simulated container state is stored beside
`QUEUE_TEST_EVENTS` in a `.containers` directory. Use a dedicated event path for
each concurrent test run.
A failing case saves the visible page text and exits nonzero. The harness waits
up to 120 seconds for the local HTTP server to become ready.

To reuse an existing Playwright installation without installing local modules:

```bash
NODE_PATH=/path/to/node_modules node tests/browser/smoke.cjs
```
