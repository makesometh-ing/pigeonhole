# Prose rules

These rules apply to all non-code writing in this repository:

- code comments and doc comments,
- README files,
- agent instructions (`AGENTS.md` and any file it points to),
- ADRs,
- every document in `docs/` and at the repository root,
- issue and milestone text in `tracker.jsonl`,
- commit messages and pull request text.

Rust code follows [CODING_RULES.md](CODING_RULES.md). Text between `BEGIN VERBATIM` and `END VERBATIM` markers is a reproduced source and stays exactly as published.

## Rules

1. **Simplified technical English.** Write plain, simple English for a technical reader. Use common words. Give each word one meaning and keep it.
2. **Readability first.** A correct sentence that is hard to read is a defect. Rewrite it until a reader understands it on the first pass.
3. **Short, direct sentences.** Put one idea in each sentence. Use the active voice and name who acts: "The server returns `404`", not "`404` is returned". Aim for at most 20 words in an instruction and 25 words in a description.
4. **Specific facts.** State what the system does and how, with parameters, limits, and numbers. "Request bodies are capped at 64 KiB" is a fact. "Requests are kept small" is not.
5. **No hype or marketing language.** Words such as "seamless", "powerful", "robust", "blazing fast", "best-in-class", "simply", and "just" are filler. Replace them with the fact they stand for, or delete them.
6. **No unasked-for value judgements.** Words such as "clean", "elegant", "nice", "good", and "unfortunately" give an opinion the reader did not ask for. State the fact instead. Where a document records a decision (an ADR, or a comparison the spec makes), give the facts that decided it.
7. **Say what a thing does.** Describe a component by what it does, not by what it does not do. "X does no Y" phrasing and negation lists ("no X, no Y, no Z") are banned.
   - Write: "All permission checks run in the REST API."
   - Not: "The MCP server holds no permission logic."

   A hard prohibition in an instruction ("Never commit a key") is a rule, and is allowed. Pair it with the positive target where one exists.
8. **No em-dash asides.** Use a full stop, a colon, or parentheses. This covers the em dash (—) and any hyphen or en dash used as a dash. An en dash in a numeric range (1–200) is allowed.
9. **Glossary terms only.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md), with the meanings given there. Use the listed term, not a word from its _Avoid_ list. To use a new project term, add it to the glossary first, in the same pull request.

## Banned: back-references and rejected assumptions

Two kinds of sentence are banned:

- A sentence that refers back to something the text never mentioned: an earlier version, a discussion, a brief, or an option the document never presents.
- A sentence that rejects an assumption the reader never made.

Banned exemplar:

> Nothing in the reproduced texts has been shortened, summarised, or edited.

This sentence is banned for two reasons:

1. It references something that was never under consideration. Nobody proposed to shorten or edit the texts, and the document never mentions it.
2. It makes the reader think they missed something. The reader looks for the earlier version, discussion, or concern the sentence seems to answer, and finds none.

The sentence also adds no fact. "Reproduced verbatim" already says the texts are complete.

Other forms of the same fault:

- "The only change is ..." after a statement that a text is verbatim.
- "As discussed, ..." or "as the brief requires" when the document contains no discussion or brief.
- "X was considered and set aside" when the document never introduced X.
- "This is not a ..." or "Unlike the old design, ..." when no reader expected it.
- "A poll changes nothing", or "Marking is the only way a receipt moves forward", when the document never says that a poll could change a receipt. Describe what a poll does instead.

To fix such a sentence, delete it, or state the positive fact the reader needs. Test each sentence: does it point to a text, discussion, or option that this document does not present? If yes, it is banned.

## Rules for `docs/spec.md`

- Refer to people by role: **operator** or **project owner**. Personal names, specific bot instances, and counts of bots stay out of the spec.
- State the deployment target once, in spec section 15. Feature descriptions leave out deployment incidentals, such as where secrets are stored or which host runs the service.
