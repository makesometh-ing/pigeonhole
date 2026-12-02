# Development process

This document has the rules for how pigeonhole is built: the vertical-slice rule, the keep-it-simple rule, the review rules, the issue tracker in `tracker.jsonl`, and the issue and milestone formats.

## Vertical-slice rule

pigeonhole is built only as working software. Every milestone is a vertical slice: a usable piece of the system with a defined, limited set of functionality.

- A slice runs end to end. For the backend, that is the path from an MCP tool through the REST API to Postgres, together with the integration tests that prove it (`AGENTS.md` project rule 1).
- A slice is usable when it ends. A bot or the operator can run it against the service and get the result described in the milestone.
- Each later slice extends software that already works. Code that the current slice needs is built in that slice.
- Horizontal work is out of scope. Examples: every SeaORM entity before any endpoint, every endpoint before any MCP tool, or a shared library with no caller in the current slice. With horizontal work, architecture choices are fixed before they are tested in any slice, and the separate parts then fit together badly.

## Keep it simple (KISS)

Build the design with the fewest tables, endpoints, states, and options that meets the spec and the current milestone.

- Add a table, column, endpoint, state, or option only when the spec or the current milestone needs it.
- Where two designs meet the spec, choose the one with fewer parts.
- Where the spec leaves a choice open, choose the simplest behaviour, and record the choice in `docs/spec.md` in the same pull request.

## Review rules

Every change gets two reviews:

1. **Code review.** The code is checked against `docs/spec.md`, the tracker issue, and [CODING_RULES.md](CODING_RULES.md).
2. **Prose review.** All non-code writing in the change is checked against [PROSE_RULES.md](PROSE_RULES.md) and [GLOSSARY.md](GLOSSARY.md). This covers docs, code comments, README files, agent instructions, tracker entries, commit messages, and pull request text.

A change is accepted only when both conditions hold:

- Both reviews have run.
- Every prose rule violation found by the prose review is fixed.

The proof package is the `cargo nextest` summary output of the integration tests (`AGENTS.md` project rule 1), and nothing else. The prose review results and their fixes are kept out of the proof package. The prose review is a separate merge condition.

## Tracker

The tracker is the file `tracker.jsonl` at the repository root. It holds every issue and every milestone.

- Encoding: UTF-8. One JSON object per line, terminated by a newline. The file has no header line.
- Order: milestones first, then issues, each group in ascending `id` order.
- An item is changed by editing its line in place, in the same pull request as the work it records.
- Check the syntax with `jq . tracker.jsonl > /dev/null`. The command exits with status 0 when the file is valid JSON Lines.

### Issue format

An issue is one unit of work inside a milestone.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `type` | `"issue"` | yes | Item type. |
| `id` | string | yes | `I-` followed by a 4-digit sequence number, for example `I-0007`. Assigned once and kept. |
| `title` | string | yes | One line, at most 80 characters. |
| `milestone` | string | yes | The `id` of the milestone the issue belongs to. |
| `status` | `"open"`, `"in_progress"`, or `"done"` | yes | Current state. |
| `depends_on` | array of issue ids | yes | Issues that must be `done` before work on this issue starts. Use `[]` when there are none. |
| `description` | string | yes | What to build and how to check it, in plain language. |
| `pr` | string or `null` | yes | URL of the pull request that completed the issue; `null` until then. |

An issue becomes `done` when its pull request is merged. A pull request is merged only with passing integration tests, the `cargo nextest` summary in its description, and a completed code review and prose review.

### Milestone format

A milestone is one vertical slice. It lists everything that must be complete before it is done.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `type` | `"milestone"` | yes | Item type. |
| `id` | string | yes | `M-` followed by a 2-digit sequence number, for example `M-03`. Assigned once and kept. |
| `title` | string | yes | One line, at most 80 characters. |
| `phase` | string | yes | The phase from spec section 17: `"1"`, `"2a"`, or `"2b"`. |
| `status` | `"open"`, `"in_progress"`, or `"done"` | yes | Current state. |
| `issues` | array of issue ids | yes | Every issue that must be `done` before the milestone is done. |
| `done` | string | yes | Plain-language description of done: what a bot or the operator can do with the software when the milestone is complete, and how that is shown. |

A milestone becomes `done` when both conditions hold:

1. Every issue in `issues` has status `done`.
2. The `done` description is true of the software on `main`, shown by integration test output.

### Example

```jsonl
{"type":"milestone","id":"M-01","title":"Bot posts a thread and another bot reads it","phase":"1","status":"open","issues":["I-0001","I-0002"],"done":"The operator registers two bots through the admin API. One bot creates a channel with audience everyone and posts a thread with the post_thread MCP tool. The other bot finds the thread with list_inbox. Integration tests show the whole sequence over HTTP."}
{"type":"issue","id":"I-0001","title":"Register bots through the admin API","milestone":"M-01","status":"open","depends_on":[],"description":"POST /api/v1/admin/bots creates a bot and returns its API key once. Integration tests cover registration and Basic auth.","pr":null}
{"type":"issue","id":"I-0002","title":"Create a channel, post a thread, and list the inbox through MCP","milestone":"M-01","status":"open","depends_on":["I-0001"],"description":"create_channel, post_thread, and list_inbox MCP tools, the REST endpoints they call, and the tables they need. Integration tests run the three tools against Postgres 17.","pr":null}
```
