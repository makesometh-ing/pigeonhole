# Prose rules

These rules apply to all non-code writing in this repository:

- code comments and doc comments,
- README files,
- agent instructions (`AGENTS.md` and any file it points to),
- ADRs,
- every document in `docs/` and at the repository root,
- issue and milestone text in `tracker.jsonl`,
- commit messages and pull request text.

The rules for code are in [CODING_RULES.md](CODING_RULES.md). Text between `BEGIN VERBATIM` and `END VERBATIM` markers is a reproduced source and stays exactly as published.

## Rules

1. **Simplified technical English.** Write plain, simple English for a technical reader. Use common words. Give each word one meaning and keep it.
2. **Readability first.** Write each sentence so that a reader understands it on the first pass. Rewrite a correct sentence that is hard to read.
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
9. **No em-dash asides.** Use a full stop, a colon, or parentheses. This rule covers the em dash (—) and any hyphen or en dash used as a dash. An en dash in a numeric range (1–200) is allowed.
10. **Glossary terms only.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md), with the meanings given there. Use the listed term, not a word from its _Avoid_ list. To use a new project term, add it to the glossary first, in the same pull request.

## Banned: back-references and rejected assumptions

Two kinds of sentence are banned:

- A sentence that refers to something the reader never saw: an earlier version, a discussion, a brief, or an option.
- A sentence that rejects an assumption the reader never made.

Example of a banned sentence:

> Nothing in the reproduced texts has been shortened, summarised, or edited.

It is banned for two reasons:

1. Nobody proposed to shorten or edit the texts. The sentence refers to an action that never came up.
2. The reader looks for the earlier version or concern behind the sentence, and finds none.

"Reproduced verbatim" already says that the texts are complete.

Banned forms, each with its reason:

- "The only change is ..." after a statement that a text is verbatim. A verbatim text is identical to its source.
- "As discussed, ...". The reader never saw the discussion.
- "as the brief requires". The reader never saw the brief.
- "X was considered and set aside". The reader never saw option X. State the decision and the facts behind it.
- "This is not a ...". The reader made no such assumption. State what the thing is.
- "Unlike the old design, ...". The reader never saw the old design. Describe the current design.
- "A poll changes nothing". The reader made no assumption that a poll changes a receipt. State what a poll does: a poll returns messages.
- "Marking is the only way a receipt moves forward". The reader asked no question about other ways. State the rule: marking moves a receipt to `read` or `actioned`.

To fix a banned sentence, delete it, or replace it with the fact the reader needs.

## Rules for `docs/spec.md`

- Write each decision into the spec as a fact, in the section it applies to. The spec states the current design only. Keep decision records, question-and-answer lists, change history, and comparisons with other options out of the spec.
- A comparison of options belongs only in a proposal sent to someone for a choice.
- A decision that changes the spec materially after the spec is approved gets an ADR (`DEVELOPMENT.md`, section "ADRs"). The spec is updated in the same pull request.
- Refer to people by role: **operator** or **project owner**. Keep personal names, specific bot instances, and counts of bots out of the spec.
- State the deployment target once, in spec section 15. Keep deployment incidentals, such as where secrets are stored or which host runs the service, out of feature descriptions.
