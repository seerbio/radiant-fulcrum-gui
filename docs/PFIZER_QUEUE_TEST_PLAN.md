# Pfizer workflow queue test plan

Base branch: `main`. Implementation branch: `feat/pfizer-workflow-queue`.
Jira: [PF-107](https://seerbio.atlassian.net/browse/PF-107), under epic PF-16;
subtasks PF-108–PF-111, [PF-112 Stop](https://seerbio.atlassian.net/browse/PF-112),
and [PF-113 Load queue](https://seerbio.atlassian.net/browse/PF-113).
All remain **In Progress**, assigned to Iman Mohtashemi, for review.

## Feasibility and behavior

The baseline Rust/Dioxus desktop and web GUI launches one Docker workflow from a `RunConfig`.
The queue retains a complete, independent configuration snapshot per step and reuses that runner.
This supports Pfizer's original eight requested features and the additional **Stop** and
**Load queue** actions without changing scientific workflow algorithms.

The desktop/server owns sequential execution. A failed step stops the queue and leaves later steps
**Skipped**. Editing and conflicting run controls are locked while the page monitors an active run.
The original **Run** action remains available for a single configuration.

**Stop** requests cancellation of either a queue or a single Run. The backend terminates
the active named Docker container, marks the active step **Cancelled**, and marks later steps
**Skipped**. Stop changes to **Stopping...**, and conflicting controls remain locked until
the backend confirms the workflow has stopped. A stopped job has exit code 130. Killing only
the attached Docker command does not count as stopping its container.

**Save queue** explicitly saves configurations and order, not running jobs or progress. Desktop
storage uses the application configuration directory; browser storage uses local storage and is
loaded after hydration. **Load queue** restores the most recent explicit save without restarting
the application, including all step identities and settings. Successful loading clears the editing
selection and displayed step progress. A missing or invalid save reports an error and preserves
the current queue and unsubmitted editor. Loading an explicitly saved empty queue clears the queue.
Save and Load are disabled while a job is active.

A running backend queue continues when the browser leaves or refreshes the
page, but the refreshed page does not reconnect to its live job monitor. Check that the previous
run has finished before starting another after a refresh.

## Feature cases

Use three valid configurations A, B, and C with distinct inputs/output directories. Use a controlled
Docker shim for sequencing and failure cases so test execution does not process scientific data.

| ID | Customer request | Action | Expected result | Automated coverage |
| --- | --- | --- | --- | --- |
| Q01 | Steps in queue | Add A, change the form, add B | Two numbered steps retain independent complete configurations | `queue::tests::adding_snapshots_the_configuration` |
| Q02 | Update step | Edit A, change settings, click Update step | Only A changes; its identity and B's settings remain intact | `queue::tests::updating_preserves_identity_and_other_steps` |
| Q03 | Delete step | Delete the selected middle step, then delete all steps | Remaining order is correct; empty queue is usable | `queue::tests::deleting_and_moving_keep_the_other_steps_in_order` |
| Q04 | Run queue | Run A, B, C with a shim recording start/end events | Each starts only after the preceding step finishes; statuses and combined logs identify every step | `server_fns::shared_impl::tests::runs_every_step_in_order_without_overlap_and_collects_output` |
| Q05 | Move up/down | Move B up/down; try moving first up and last down | Correct order; boundary controls cannot move items outside the queue | `queue::tests::deleting_and_moving_keep_the_other_steps_in_order` |
| Q06 | Clear log | Clear while running, allow another poll and new output | Old text stays cleared; only new output appears | `log::tests::clear_during_polling_never_restores_old_output` |
| Q07 | Save log | Export after a multi-step run; inspect the `.log` file | File equals displayed text, including step boundaries and errors; Unicode is preserved | Console assembly tests; desktop dialog/browser download require GUI checks |
| Q08 | Save queue order | Reorder B, A, C; Save queue; restart or reload | Same order, identities, paths, mode, and every option restore | `storage::tests::queue_round_trip_preserves_order_and_every_setting`; `queue_file_round_trip_replaces_saved_order_and_allows_clearing` |
| Q09 | Load queue | Save B, A, C; update, reorder, and delete current steps; start an unsubmitted edit; click Load queue | Exact saved order, identities, and settings return without a page reload; editing selection and old step progress clear | Browser `Q09`; completed-progress reset also covered by browser `Q04-Q06-Q07` |
| Q10 | Stop | Run A, B; stop while A is active and hold container removal pending | Stop becomes Stopping; controls stay locked until actual container termination; A becomes Cancelled, B becomes Skipped and never starts | Browser `Q10` with independent simulated container worker and gated removal |

The [browser smoke suite](../tests/browser/README.md) exercises these actions against the actual web
GUI and HTTP endpoints, including downloaded log bytes and saved queue restoration. It uses a
guarded Docker shim and records start/end and actual simulated container termination events;
see its README for setup and commands.

## Failure and regression cases

| ID | Action | Expected result | Coverage |
| --- | --- | --- | --- |
| R01 | Run an empty queue or add/update an invalid configuration | Clear validation message; no runner launch; existing queue unchanged | Queue and `types` validation tests |
| R02 | Make B return a nonzero exit code | A completes, B fails, C is Skipped and never launched | `nonzero_exit_stops_execution_and_marks_remaining_steps_skipped` |
| R03 | Fail workflow startup or make the controlled runner panic | Queue finishes as failed; remaining steps do not run | Backend startup-error and panic tests |
| R04 | Click Run queue twice; try Add/Edit/Update/Delete/reorder/Run during execution | No duplicate launch from the active page; conflicting controls remain disabled | GUI check; backend ordering tests |
| R05 | Edit the frontend copy after handing the queue to the backend | Running configurations retain the submitted snapshots | `backend_owns_a_snapshot_before_the_detached_task_starts` |
| R06 | Poll while a controlled step is waiting | Active-step status and incremental output appear before completion | `polling_reports_the_active_step_and_output_before_completion` |
| R07 | Save an empty queue, then restart | Queue restores empty | Storage round-trip tests |
| R08 | Corrupt a saved queue or deny storage access/write | Useful error; no crash or silently accepted invalid steps | Storage corruption/I/O tests; browser permission check |
| R09 | Clear after completion and between jobs; then run again | No old log text returns; subsequent jobs append new output correctly | `log` polling, Unicode, and subsequent-job tests |
| R10 | Cancel a desktop Save log dialog; save/download an empty log | Cancellation is harmless; empty export behavior matches the enabled controls | GUI check |
| R11 | Use the original single Run with one valid configuration | Existing Docker command, progress, completion, and errors remain available | Controlled single-run GUI regression |
| R12 | Save, restart, edit, save again on Windows/macOS/Linux | Existing queue file is replaced correctly and edited settings restore | Native platform manual check; storage file tests |
| R13 | Save in a browser, reload, inspect after hydration | No hydration error; saved configuration/order restore | Browser GUI check |
| R14 | Start a slow queue, leave or refresh the browser | Backend continues sequentially; no live-monitor reconnection is assumed | Controlled backend test and documented limitation |
| R15 | Corrupt or remove the saved snapshot while a queue and an unsubmitted edit are present; click Load queue | Useful error; current queue, editing selection, and form values are preserved | Browser `R15` tests both malformed and missing storage |
| R16 | Load an explicitly saved empty queue while editing a nonempty queue | Queue becomes empty, selection clears, and Run queue is disabled | Browser `R16`; native missing-versus-empty storage regression test |
| R17 | Use original single Run, then Stop while its container is active | Single workflow actually terminates; queue configurations remain unchanged; controls unlock after termination | Browser `R17` |
| R18 | Make the Docker CLI fail while its independently running container remains alive | Backend removes the container before unlocking; failed step is Failed, later steps are Skipped and never launched | Browser `R18` with detached simulated worker |

## Validation commands and evidence

Run from the repository root with Rust and required Linux desktop libraries installed:

```bash
rustfmt --edition 2021 --config skip_children=true --check \
  src/components/cli_form.rs src/main.rs src/queue.rs src/types.rs \
  src/server_fns.rs src/storage.rs src/log.rs src/runner.rs
cargo test --locked
cargo test --locked --no-default-features --features server
# Requires a running Docker daemon and a locally cached ubuntu:latest image:
cargo test --locked real_docker_cancellation_stops_and_removes_the_container -- --ignored
cargo check --locked --target wasm32-unknown-unknown --no-default-features --features web
dx build --desktop --locked
dx build --web --force-sequential true --locked
```

The following checks passed on Linux for the Stop/Load revision. The browser suite exercised
all fifteen cases against the rebuilt web client and server with the guarded Docker shim.
The formatting command checks the changed Rust files. Repository-wide `cargo fmt --all -- --check`
also reports formatting differences in preexisting, untouched files.

| Validation | Result |
| --- | --- |
| Changed Rust files formatting | Passed with the `rustfmt` command above; repository-wide formatting has preexisting differences |
| Desktop Rust tests | Passed: `cargo test --locked` — 39 passed, 0 failed, 1 opt-in Docker test ignored |
| Server Rust tests | Passed: `cargo test --locked --no-default-features --features server` — 39 passed, 0 failed, 1 opt-in Docker test ignored |
| Actual Docker cancellation | Passed separately: the opt-in cancellation test started a real container, stopped it, and verified removal — 1 passed |
| Wasm client compilation | Passed as part of `dx build --web`; the separate `cargo check` command was not run |
| Web Dioxus build | Passed: `dx build --web --force-sequential true --locked` built wasm client and fullstack server |
| Desktop Dioxus build | Passed: `dx build --desktop --locked` produced the Linux desktop application |
| Native Linux startup/layout | Passed: rebuilt desktop application rendered Stop and Load queue controls under Xvfb with no application log errors |
| Controlled browser queue success/failure and single Run | Passed: all 15 browser cases, no browser page errors; original execution, failure/skip behavior, and single Run remain covered |
| Browser log export/clear and queue restore | Passed in the same browser suite, including exact downloaded log bytes, live Clear log, saved order/settings restoration, and corrupt storage |
| Explicit Load queue | Passed: exact saved IDs, order, and every setting restore after unsaved updates/reordering/deletion; missing/corrupt saves preserve queue and editor; saved empty queue loads; completed progress clears |
| Browser Stop and detached-client cleanup | Passed: queue Stop, single Run Stop, and failed attached CLI all terminate the independent simulated container worker; controls remain locked until confirmation; later queued steps never start |
| Windows/macOS native dialogs and persistence | CI/manual checks required |
| Actual Radiant/Fulcrum scientific outputs | Outside this change's validation scope |

The browser run records its cases, screenshots, event timestamps, and downloaded log in
`test-results/browser/` (ignored generated output). The final `results.json` reports fifteen passed
cases and an empty `pageErrors` list. Its 24 recorded events contain nine workflow starts, six
normal completions, and three ordered `remove-request` / `container-terminated` /
`container-removed` sequences for queue Stop, single Run Stop, and attached-client failure.
Each cancellation case proved that the attached Docker CLI was already gone while the worker
remained alive behind a controlled removal gate, and that the later queue step never launched.

On Windows, Intel/ARM macOS, and Linux, repeat Q01–Q10 and R04/R10–R13/R15–R18 using native file selection
and save dialogs. Check paths containing spaces and Unicode. CI builds supplement these interaction
checks; compilation alone does not validate native dialogs or Docker installation behavior.
