# Development process

This document has the vertical-slice rule, the keep-it-simple rule, the review rules, and the ADR rule. The formats of the issue tracker (`tracker.jsonl`), its issues, and its milestones are defined here.

## Vertical-slice rule

pigeonhole is built only as working software. Every milestone is a vertical slice: a usable piece of the system with a defined, limited set of functionality.

- A slice is built end to end. A backend slice covers the path from an MCP tool through the REST API to Postgres. Integration tests exercise that path (`AGENTS.md` project rule 1).
- At the end of a slice, a bot or the operator can use the service to get the result described in the milestone.
- Each later slice extends software that already works. Code for the current slice is built in that slice.
- Horizontal work is out of scope. Examples: every SeaORM entity before any endpoint, every endpoint before any MCP tool, or a shared library that the current slice doesn't call. With horizontal work, architecture choices are fixed before the parts are tested together in a slice.

## Keep it simple (KISS)

Build the design with the fewest tables, endpoints, states, and options that meets the spec and the current milestone.

- Add a table, column, endpoint, state, or option only when it is required by the spec or the current milestone.
- Where two designs meet the spec, choose the one with fewer parts.
- Where a choice is left open in the spec, choose the simplest behaviour. Record the choice in `docs/spec.md` in the same change.

## Review rules

Every change gets two reviews:

1. **Code review.** The code is checked against `docs/spec.md`, the tracker issue, and [CODING_RULES.md](CODING_RULES.md).
2. **Prose review.** All non-code writing in the change is checked against [PROSE_RULES.md](PROSE_RULES.md) and [GLOSSARY.md](GLOSSARY.md). This covers docs, code comments, README files, agent instructions, tracker entries, and commit messages.

A change is accepted only when both conditions hold:

- Both reviews are complete.
- Every prose rule violation from the prose review is fixed.

The proof package is the `cargo nextest` summary output of the integration tests (`AGENTS.md` project rule 1). The prose review results and their fixes are kept out of the proof package. The prose review is a separate condition for `main`.

## ADRs

An ADR (architecture decision record) records a decision that changes the approved spec materially. Each ADR is a Markdown file in `docs/adr/`, named `NNNN-title.md` with a 4-digit sequence number. It states the change, the facts behind it, and the spec sections it changes. The spec is updated in the same change, and states the result as fact.

## Tracker

The tracker is the file `tracker.jsonl` at the repository root. It holds every issue and every milestone.

- Encoding: UTF-8. One JSON object per line, terminated by a newline. The file doesn't have a header line.
- Order: milestones first, then issues, each group in ascending `id` order.
- An item is changed by editing its line in place, in the same change as the work it records.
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
| `commit` | string or `null` | yes | SHA of the commit on `main` that completes the issue; `null` until then. |

A change is one or more commits for one issue, pushed to `main`. An issue becomes `done` when its change is on `main`. Every change needs a complete code review and prose review. The other conditions depend on what the change contains:

| Change | Other conditions |
|---|---|
| `backend/` | The integration tests pass, and the message of the last commit has the `cargo nextest` summary (the proof package). |
| `web/` | The format check, the lint, and the type check pass (`CODING_RULES.md` part 2). The Playwright tests pass. |
| Docs, rule files, and `tracker.jsonl` only | None. |

### Milestone format

A milestone is one vertical slice. It lists everything that must be complete before it is done.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `type` | `"milestone"` | yes | Item type. |
| `id` | string | yes | `M-` followed by a 2-digit sequence number, for example `M-03`. Assigned once and kept. |
| `title` | string | yes | One line, at most 80 characters. |
| `phase` | string | yes | The phase from spec section 17: `"1"` or `"2"`. |
| `status` | `"open"`, `"in_progress"`, or `"done"` | yes | Current state. |
| `issues` | array of issue ids | yes | Every issue that must be `done` before the milestone is done. |
| `done` | string | yes | Plain-language description of done: what a bot or the operator can do with the software when the milestone is complete, and how that is shown. |

A milestone becomes `done` when both conditions hold:

1. Every issue in `issues` has status `done`.
2. The `done` description is true of the software on `main`, shown by integration test output.

### Example

```jsonl
{"type":"milestone","id":"M-01","title":"Bot posts a thread and another bot reads it","phase":"1","status":"open","issues":["I-0001","I-0002"],"done":"The operator registers two bots through the admin API. One bot creates a channel with audience everyone and posts a thread with the post_thread MCP tool. The other bot calls list_inbox and finds the thread in its inbox. Integration tests exercise the whole sequence over HTTP."}
{"type":"issue","id":"I-0001","title":"Register bots through the admin API","milestone":"M-01","status":"open","depends_on":[],"description":"POST /api/v1/admin/bots creates a bot and returns its API key once. Integration tests cover registration and the operator's login.","commit":null}
{"type":"issue","id":"I-0002","title":"Create a channel, post a thread, and list the inbox through MCP","milestone":"M-01","status":"open","depends_on":["I-0001"],"description":"create_channel, post_thread, and list_inbox MCP tools, the REST endpoints they call, and the tables they need. Integration tests run the three tools against Postgres 18.","commit":null}
```
