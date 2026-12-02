# Prose rules

These rules apply to all non-code writing in this repository:

- code comments and doc comments,
- README files,
- agent instructions (`AGENTS.md` and any file it points to),
- ADRs,
- every document in `docs/` and at the repository root,
- issue and milestone text in `tracker.jsonl`,
- commit messages.

The rules for code are in [CODING_RULES.md](CODING_RULES.md). Text between `BEGIN VERBATIM` and `END VERBATIM` markers is a reproduced source and stays exactly as published.

## Rules

1. **Simplified technical English.** Write plain, simple English for a technical reader. Use common words. Give each word one meaning and keep it.
2. **Readability first.** Write each sentence so that a reader understands it on the first pass. Rewrite a correct sentence that is hard to read.
   - Introduce the thing before describing its state. Describe the steps in the order they happen. Explain filters and exceptions after the reader knows which step they apply to.
   - Write: "Bots poll for messages in their inbox. They mark each message `done` after they take whatever action they decide on."
   - Don't open with: "Bots poll for messages they have yet to mark `done`." That starts with the completion state before the reader knows about the inbox or what bots do with its messages.
   - In prose review, read each section in order. When a sentence introduces a state, filter, or exception, check that the reader already knows what it applies to.
3. **Short, direct sentences.** Put one idea in each sentence. Use the phrasing of normal technical writing, including the passive voice where it is normal. "Request bodies are capped at 64 KiB" and "The server returns `404`" are both correct. Aim for at most 20 words in an instruction and 25 words in a description.
4. **No agency for inanimate things.** Do not give agency or action verbs to inanimate things. For documents, rules, data, events, and concepts, use verbs of state, such as "has", "is", "contains", and "lists", or the passive voice. A program can be the subject of the operation it runs, as in "The server returns `404`".
   - Write: "A channel has an audience." Write: "The server returns `404`."
   - Not: "A channel carries its audience." Not: "The spec requires a connection."
5. **Specific facts.** State what the system does and how, with parameters, limits, and numbers. "Request bodies are capped at 64 KiB" is a fact. "Requests are kept small" is not.
6. **No hype or marketing language.** Words such as "seamless", "powerful", "robust", "blazing fast", "best-in-class", "simply", and "just" are filler. Replace them with the fact they stand for, or delete them.
7. **No unasked-for value judgements.** Words such as "clean", "elegant", "nice", "good", and "unfortunately" give an opinion the reader did not ask for. State the fact instead. Where a decision is recorded, state the decision and the facts behind it.
8. **Say what a thing does.** Describe a component by what it does, not by what it does not do. "X does no Y" phrasing and negation lists ("no X, no Y, no Z") are banned.
   - Write: "All permission checks run in the REST API."
   - Not: "The MCP server holds no permission logic."

   A hard prohibition in an instruction ("Never commit a key") is a rule, and is allowed. Pair it with the positive target where one exists.
9. **Plain negatives.** Use a direct negative when it states a fact the reader needs. Full forms such as "does not" and "cannot" are fine, as are "doesn't" and "can't". In the examples below, "didn't see", "didn't assume", and "didn't ask" are plainer than "never saw", "made no such assumption", and "asked no question".
10. **No em-dash asides.** Use a full stop, a colon, or parentheses. This rule covers the em dash (—) and any hyphen or en dash used as a dash. An en dash in a numeric range (1–200) is allowed.
11. **Glossary terms only.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md), with the meanings given there. Use the listed term, not a word from its _Avoid_ list. To use a new project term, add it to the glossary first, in the same change.

## Banned: back-references and rejected assumptions

Two kinds of sentence are banned:

- A sentence that refers to something the reader didn't see: an earlier version, a discussion, a brief, or an option.
- A sentence that rejects an assumption the reader didn't make.

Example of a banned sentence:

> Nothing in the reproduced texts has been shortened, summarised, or edited.

It is banned for two reasons:

1. Nobody proposed shortening or editing the texts. The sentence answers a question that nobody asked.
2. The reader looks for the earlier version or concern behind the sentence, and doesn't find one.

"Reproduced verbatim" already says that the texts are complete.

Banned forms, each with its reason:

- "The only change is ..." after a statement that a text is verbatim. A verbatim text is identical to its source.
- "As discussed, ...". The reader didn't see the discussion.
- "as the brief requires". The reader didn't see the brief.
- "X was considered and set aside". The reader didn't see the options. The reader doesn't know what was considered. State the decision and the facts behind it.
- "This is not a ...". The reader didn't assume it was. State what the thing is.
- "Unlike the old design, ...". The reader didn't see the old design. Describe the current design.
- "A poll changes nothing". The reader didn't assume that a poll changes an inbox item. Say that a poll returns inbox items with their messages.
- "Marking is the only way an inbox item moves forward". The reader didn't ask about other ways. Say that marking sets the inbox item to `done`.

To fix a banned sentence, delete it, or replace it with the fact the reader needs.

## Banned: negative cause chains

A sentence of the form "X never (or doesn't) do Y, so A doesn't do B" is banned. It makes the reader work out two negatives and the link between them. State what happens, in the order it happens, one fact per sentence.

- Not: "The three rate-limit variables are never read, so an invalid value doesn't stop start-up."
- Write: "The service starts with an invalid rate-limit value. The spec says it must refuse to start."
- Not: "`/api/health` is answered without a database query, so a health check never waits on the database."
- Write: "`/api/health` reports that the service process is running."
- Not: "An edit updates the message row first, so an edit and a mark can't deadlock."
- Write: "An edit updates the message row before it resets the inbox items. A mark locks the message row first too."

## Rules for code comments

Comments are for a person reading the code. They are read inline, next to the code.

- Write a comment only where the code can't be understood without it. Good names and types come first. A comment that repeats the code is deleted.
- A comment says what the reader needs to know here: why the code is written this way, what a value means, or what goes wrong if it changes.
- Each comment can be understood on its own. It doesn't send the reader to another file. It has no spec section numbers, tracker ids, review references, or links that the reader has to follow to understand it.
   - Write: `// Minimum length of ADMIN_PASSWORD, in Unicode code points.`
   - Not: `// See spec section 12.1.`
- A constant's comment gives its meaning and the reason for its value, when the name doesn't.
- Comments describe this service. They don't mention the products it is deployed with, such as the database provider or the hosting platform. The code doesn't depend on them.
- Doc comments (`///`, `//!`) follow the same rules. Their first sentence says what the item does, on one line.
- These rules also cover `#[expect(..., reason = "...")]` text and test comments.

## Rules for `docs/spec.md`

- Write each decision into the spec as a fact, in the section it applies to. The spec states the current design only. Keep decision records, question-and-answer lists, change history, and comparisons with other options out of the spec.
- A comparison of options belongs only in a proposal sent to someone for a choice.
- A decision that changes the spec materially after the spec is approved gets an ADR (`DEVELOPMENT.md`, section "ADRs"). The spec is updated in the same change.
- Refer to people by role: **operator** or **project owner**. Keep personal names, specific bot instances, and counts of bots out of the spec.
- State the deployment target once, in spec section 15. Keep deployment incidentals, such as where secrets are stored or which host runs the service, out of feature descriptions.
