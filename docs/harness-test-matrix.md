# Harness node test matrix

Run the deterministic suite on Windows and Ubuntu using the same commit.
Use temporary workspaces and local fixtures for files, repositories, network
services, and credentials. Live providers deserve a separate integration run.

```sh
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib engine:: -- --test-threads=1
cargo test --locked --manifest-path src-tauri/Cargo.toml --test cli_e2e
npm run build
```

For each applicable case, assert the selected port and terminal status, the
values passed downstream, and the actual side effects. Run scenarios with an
error edge connected and without one. For long-running nodes, exercise timeout
and cancellation and check that child processes or pending work are released.

| Nodes | Cases to cover |
|---|---|
| `trigger`, `task_input`, `workspace` | Each trigger type and payload, prompt overrides, missing workspace, Unicode paths, and workspace passed to downstream nodes. |
| `local_model`, `skill`, `mcp_server` | Reference-port compatibility, absent or invalid configuration, multiple references where supported, and resolution through a consuming node. |
| `agent` | Successful edit and verification, tool denial, step and token limits, unfinished work, cancellation, local and cloud models. |
| `shell`, `condition`, `loop_guard` | Exit zero and nonzero, stdout and stderr, timeout, both condition ports, retry feedback, finite exhaustion and cancellation of an unbounded loop. |
| `git_checkpoint`, `memory_file`, `context_compactor`, `knowledge_rag` | Temporary repo checkpoint and dirty files, memory modes and path confinement, preserving constraints when compacting, retrieval hits, no hits and missing indexes. |
| `human_gate`, `notify`, `email` | Approval, rejection and timeout, delivery success and failure with local fixtures, email read/draft/send, and prevention of duplicate delivery. |
| `llm_judge`, `llm_dispatcher` | Every decision port, fallback, malformed output, unavailable model and preservation of configured thresholds and route IDs. |
| `http_request`, `database` | Successful responses, status errors, timeout, blocked targets, typed parameters and bound values, with temporary local services or SQLite. |
| `subgraph`, `parallel_fanout`, `swarm` | Input/output propagation, nested failure, branch merge, partial success, cancellation, worker boundaries and conflicting outputs. |
| `custom`, `for_each` | Invalid configuration, output and failure propagation, array and line input, empty list, item cap, iteration restart and correct item bindings. |
| `create_excel`, `create_csv`, `create_word`, `create_pdf`, `read_document`, `compare_documents` | Open produced artifacts and assert content, invalid or missing input, Unicode, output sent to reader, overwrite policy and workspace boundaries. |
| `data_transform`, `json_validator`, `output` | Array and object input, missing pointers and keys, malformed JSON, valid and invalid routing, and rendered final output. |

## Desktop pass

In the Windows Tauri app and Ubuntu under WSLg, create a harness, add nodes
from the palette, connect compatible ports, reject incompatible ports, edit
parameters in the Inspector, save and reopen the harness, and run it. Check
node status indicators, logs, output and the error route. Include an approval
modal, a dispatcher with dynamic ports and a fan-out graph. Check both themes
and inspect the layout at the minimum supported window size.

## Local model pilot

The Windows pilot used Inkling-2-Mini-Uncensored Q8_0 with llama.cpp
Vulkan and a 4,096-token context. In each fresh workspace, Agent read
`status.txt`, changed `mode=old` to `mode=ready`, and read it again.
Shell then compared that file against the case's expected value. Judge
received the actual exit code and routed the workflow to the matching output.

| Case | Shell | Judge | Output | Independent file check |
|---|---|---|---|---|
| Expect `mode=ready` | 0 | PASS | `PILOT_PASS` | `mode=ready` |
| Expect `mode=unexpected` | 7 | FAIL | `PILOT_FAIL` | `mode=ready` |

Both runs used five model calls. The rejection run deliberately connected
Judge's `fail` port to an Output node, so workflow completion and the
negative verdict are separate assertions. The Ubuntu WSL run is pending.
That environment had no native llama-server and reported 5.8 GiB of RAM
for a GGUF of roughly 26 GiB.

A separate Windows Vulkan run chained three Dispatcher nodes with Inkling.
The workflow classified a bill as `invoice`, a production outage as
`incident`, and a recipe as `fallback`. Each incorrect port terminated at
a separate output. The expected final output was reached after three model
calls.

On Windows, a workflow ran two Custom Prompt nodes with Inkling and Vulkan,
first with default reasoning and then with `reasoningEffort: "off"`. JSON
Validator accepted both responses, and the final output contained
`{"status":"off_ready"}`. The run used two model calls. This checks execution
and output routing for both configurations.

This matrix describes the target coverage. The deterministic port regression
covers condition, loop guard, for-each and JSON validator cases. The
workspace-to-shell graph checks both exit-code branches and where the shell
writes its output. The memory-file graph checks the same path error with and
without a recovery edge. Other entries require existing tests or additional
cases before they count as verified.

The Human Gate workflow regression verifies approval, rejection with feedback
and re-injection of the original request, cancellation while waiting, and
expiry after one simulated minute. Each case checks that the waiting and
resolved events refer to the same request and that the pending approval slot
is released. Cancellation and expiry must leave both downstream routes idle.

The Windows desktop pass confirmed the Human Gate message and preview,
approval, rejection with feedback, and automatic dismissal after a real
one-minute expiry. The modal blocked the toolbar Stop control, so it now
includes its own Stop harness button. Clicking it closed the modal and
reported the run as stopped in the console.
