# AGENTS.md

Instructions for coding agents working in this repository.

## What this is

pigeonhole is a forum and inbox service for bots. Bots use it through an MCP server; the MCP server runs on top of the service's REST API in the same binary. The full specification is [docs/spec.md](docs/spec.md). Read it before changing anything.

## Repository layout

- `docs/spec.md`: the system specification. It is the source of truth for behaviour.
- `DEVELOPMENT.md`: the development process, the keep-it-simple rule, the review rules, and the tracker and milestone formats (section "How this project is developed" below).
- `CODING_RULES.md`: the complete coding rules for Rust (part 1) and for TypeScript and SolidJS (part 2) (section "Coding rules" below).
- `PROSE_RULES.md`: the rules for all non-code writing (project rule 9).
- `GLOSSARY.md`: the project vocabulary (project rule 9).
- `tracker.jsonl`: the issue tracker, with every issue and milestone.
- `backend/`: Rust Cargo workspace (phase 1). Crates live side by side in `backend/crates/`.
- `web/`: SolidJS admin UI (phase 2).
- The repository root holds `AGENTS.md`, `README.md`, `DEVELOPMENT.md`, `CODING_RULES.md`, `PROSE_RULES.md`, `GLOSSARY.md`, `tracker.jsonl`, and the deployment files (`docker-compose.yaml`). `docs/` holds the spec and the ADRs (`docs/adr/`).

## Project rules

1. **Proof of correctness.** Integration tests and their output are the only accepted proof that code works. Every change to a REST API endpoint, admin API endpoint, or MCP tool ships with integration tests that exercise it over HTTP against a real Postgres 18 container, as described in spec section 16. Paste the `cargo nextest` summary output into the message of the commit that completes the issue. A claim that something works without test output is not accepted.
2. **Spec first.** When behaviour changes, update `docs/spec.md` in the same change. Code and spec must agree.
3. **Identifiers.** Every bot, channel, thread, and reply id is a TypeID with the prefix from spec section 3 (`bot`, `channel`, `thread`, `reply`). Use the typed id newtypes in Rust. Never use a display name or any other label as an identifier, key, or lookup value.
4. **Permissions live in the REST API.** The MCP server forwards the caller's `Authorization` header to the REST router in-process. All permission checks run in the REST API. Bots use pigeonhole through MCP tools; describe and instruct them that way.
5. **Inbox items.** A poll returns a bot's inbox items with their messages, or counts from the inbox summary. A bot marks a message `done` after it acts on it. The mark sets the message's inbox item to `done`, at the revision the bot saw. When a message is edited, all its inbox items are set to `new` (spec section 6).
6. **Pagination.** All list endpoints use SeaORM's `Cursor`. Do not write hand-rolled offset or keyset pagination.
7. **Configuration and secrets.** All configuration comes from environment variables read at start-up (spec section 15.3). Never commit a key, password, connection string, or `.env` file. Never print an API key or an admin token except in the one response that creates, rotates, or issues it.
8. **Static checks.** Before every commit that changes `backend/`, run from `backend/`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace`. All three must pass. For a change in `web/`, run the format check, the lint, and the type check from `web/`. All three must pass (`CODING_RULES.md` part 2).
9. **Prose and vocabulary.** All non-code writing follows [PROSE_RULES.md](PROSE_RULES.md): code comments, README files, agent instructions, ADRs, docs, and commit messages. Read it in full before you write or edit any of these. Use only the terms in [GLOSSARY.md](GLOSSARY.md). To use a new term, add it to the glossary first, in the same change.

## How this project is developed

pigeonhole is built only as working software, one vertical slice at a time. [DEVELOPMENT.md](DEVELOPMENT.md) has the keep-it-simple rule, the review rules, and the tracker and milestone formats. Read it before you start work or change a tracker entry.

1. **Vertical slices.** Every milestone is a vertical slice: a usable piece of the system with a defined, limited set of functionality. A backend slice is built end to end, from an MCP tool through the REST API to Postgres, with integration tests. Build each layer only as far as the current slice requires. Horizontal work (all entities first, all endpoints next, then all MCP tools) is out of scope. With horizontal work, architecture choices are fixed before they are tested in a slice.
2. **Tracker.** All issues and milestones live in `tracker.jsonl` at the repository root, one JSON object per line. Each issue belongs to one milestone. Update an entry in the same change as the work it records. If a task fits no milestone, add a milestone and an issue for it to the tracker before you start.
3. **Milestones.** A milestone lists its issues as dependencies and has a plain-language description of done. It is done when every listed issue is done and integration test output shows that the description is true of `main`.
4. **Keep it simple (KISS).** Build the design with the fewest tables, endpoints, states, and options that meets the spec and the current milestone.
5. **Reviews.** Every change gets a code review and a prose review (`DEVELOPMENT.md`, section "Review rules"). A change is accepted only after both reviews are complete and every prose rule violation is fixed.
6. **Proof package.** The proof package is the `cargo nextest` summary output (project rule 1). The prose review results and their fixes are kept out of the proof package. The prose review is a separate condition for `main`.

## Coding rules

The rules in [CODING_RULES.md](CODING_RULES.md) apply to all Rust, TypeScript, and SolidJS code. Read that file in full before writing or reviewing code in this repository. Part 2 of that file has the TypeScript and SolidJS lint rules and compiler checks. Part 1 contains three verbatim sources for Rust:

1. Rust API Guidelines Checklist (The Rust Project), reproduced below.
2. Pragmatic Rust Guidelines Checklist (Microsoft), reproduced below.
3. Pragmatic Rust Guidelines, complete text (Microsoft), reproduced only in `CODING_RULES.md` because of its size (about 136 KB; Codex reads at most 32 KiB of `AGENTS.md` by default).

The two checklists below are reproduced verbatim from their sources. Relative links resolve against the source URLs given in each header.

### Source 1: Rust API Guidelines Checklist

Source: <https://rust-lang.github.io/api-guidelines/checklist.html>, file `src/checklist.md` in <https://github.com/rust-lang/api-guidelines> at commit `97a0969cb07fe4cabb0eed8a56234053f47d83dc`. Licence: MIT or Apache-2.0. Retrieved 2026-12-02.

<!-- BEGIN VERBATIM: source 1 -->

# Rust API Guidelines Checklist

<!-- Read CONTRIBUTING.md before writing new guidelines -->

- **Naming** *(crate aligns with Rust naming conventions)*
  - [ ] Casing conforms to RFC 430 ([C-CASE])
  - [ ] Ad-hoc conversions follow `as_`, `to_`, `into_` conventions ([C-CONV])
  - [ ] Getter names follow Rust convention ([C-GETTER])
  - [ ] Methods on collections that produce iterators follow `iter`, `iter_mut`, `into_iter` ([C-ITER])
  - [ ] Iterator type names match the methods that produce them ([C-ITER-TY])
  - [ ] Feature names are free of placeholder words ([C-FEATURE])
  - [ ] Names use a consistent word order ([C-WORD-ORDER])
- **Interoperability** *(crate interacts nicely with other library functionality)*
  - [ ] Types eagerly implement common traits ([C-COMMON-TRAITS])
    - `Copy`, `Clone`, `Eq`, `PartialEq`, `Ord`, `PartialOrd`, `Hash`, `Debug`,
      `Display`, `Default`
  - [ ] Conversions use the standard traits `From`, `AsRef`, `AsMut` ([C-CONV-TRAITS])
  - [ ] Collections implement `FromIterator` and `Extend` ([C-COLLECT])
  - [ ] Data structures implement Serde's `Serialize`, `Deserialize` ([C-SERDE])
  - [ ] Types are `Send` and `Sync` where possible ([C-SEND-SYNC])
  - [ ] Error types are meaningful and well-behaved ([C-GOOD-ERR])
  - [ ] Binary number types provide `Hex`, `Octal`, `Binary` formatting ([C-NUM-FMT])
  - [ ] Generic reader/writer functions take `R: Read` and `W: Write` by value ([C-RW-VALUE])
- **Macros** *(crate presents well-behaved macros)*
  - [ ] Input syntax is evocative of the output ([C-EVOCATIVE])
  - [ ] Macros compose well with attributes ([C-MACRO-ATTR])
  - [ ] Item macros work anywhere that items are allowed ([C-ANYWHERE])
  - [ ] Item macros support visibility specifiers ([C-MACRO-VIS])
  - [ ] Type fragments are flexible ([C-MACRO-TY])
- **Documentation** *(crate is abundantly documented)*
  - [ ] Crate level docs are thorough and include examples ([C-CRATE-DOC])
  - [ ] All items have a rustdoc example ([C-EXAMPLE])
  - [ ] Examples use `?`, not `try!`, not `unwrap` ([C-QUESTION-MARK])
  - [ ] Function docs include error, panic, and safety considerations ([C-FAILURE])
  - [ ] Prose contains hyperlinks to relevant things ([C-LINK])
  - [ ] Cargo.toml includes all common metadata ([C-METADATA])
    - authors, description, license, homepage, documentation, repository,
      keywords, categories
  - [ ] Release notes document all significant changes ([C-RELNOTES])
  - [ ] Rustdoc does not show unhelpful implementation details ([C-HIDDEN])
- **Predictability** *(crate enables legible code that acts how it looks)*
  - [ ] Smart pointers do not add inherent methods ([C-SMART-PTR])
  - [ ] Conversions live on the most specific type involved ([C-CONV-SPECIFIC])
  - [ ] Functions with a clear receiver are methods ([C-METHOD])
  - [ ] Functions do not take out-parameters ([C-NO-OUT])
  - [ ] Operator overloads are unsurprising ([C-OVERLOAD])
  - [ ] Only smart pointers implement `Deref` and `DerefMut` ([C-DEREF])
  - [ ] Constructors are static, inherent methods ([C-CTOR])
- **Flexibility** *(crate supports diverse real-world use cases)*
  - [ ] Functions expose intermediate results to avoid duplicate work ([C-INTERMEDIATE])
  - [ ] Caller decides where to copy and place data ([C-CALLER-CONTROL])
  - [ ] Functions minimize assumptions about parameters by using generics ([C-GENERIC])
  - [ ] Traits are object-safe if they may be useful as a trait object ([C-OBJECT])
- **Type safety** *(crate leverages the type system effectively)*
  - [ ] Newtypes provide static distinctions ([C-NEWTYPE])
  - [ ] Arguments convey meaning through types, not `bool` or `Option` ([C-CUSTOM-TYPE])
  - [ ] Types for a set of flags are `bitflags`, not enums ([C-BITFLAG])
  - [ ] Builders enable construction of complex values ([C-BUILDER])
- **Dependability** *(crate is unlikely to do the wrong thing)*
  - [ ] Functions validate their arguments ([C-VALIDATE])
  - [ ] Destructors never fail ([C-DTOR-FAIL])
  - [ ] Destructors that may block have alternatives ([C-DTOR-BLOCK])
- **Debuggability** *(crate is conducive to easy debugging)*
  - [ ] All public types implement `Debug` ([C-DEBUG])
  - [ ] `Debug` representation is never empty ([C-DEBUG-NONEMPTY])
- **Future proofing** *(crate is free to improve without breaking users' code)*
  - [ ] Sealed traits protect against downstream implementations ([C-SEALED])
  - [ ] Structs have private fields ([C-STRUCT-PRIVATE])
  - [ ] Newtypes encapsulate implementation details ([C-NEWTYPE-HIDE])
  - [ ] Data structures do not duplicate derived trait bounds ([C-STRUCT-BOUNDS])
- **Necessities** *(to whom they matter, they really matter)*
  - [ ] Public dependencies of a stable crate are stable ([C-STABLE])
  - [ ] Crate and its dependencies have a permissive license ([C-PERMISSIVE])


[C-CASE]: naming.html#c-case
[C-CONV]: naming.html#c-conv
[C-GETTER]: naming.html#c-getter
[C-ITER]: naming.html#c-iter
[C-ITER-TY]: naming.html#c-iter-ty
[C-FEATURE]: naming.html#c-feature
[C-WORD-ORDER]: naming.html#c-word-order

[C-COMMON-TRAITS]: interoperability.html#c-common-traits
[C-CONV-TRAITS]: interoperability.html#c-conv-traits
[C-COLLECT]: interoperability.html#c-collect
[C-SERDE]: interoperability.html#c-serde
[C-SEND-SYNC]: interoperability.html#c-send-sync
[C-GOOD-ERR]: interoperability.html#c-good-err
[C-NUM-FMT]: interoperability.html#c-num-fmt
[C-RW-VALUE]: interoperability.html#c-rw-value

[C-EVOCATIVE]: macros.html#c-evocative
[C-MACRO-ATTR]: macros.html#c-macro-attr
[C-ANYWHERE]: macros.html#c-anywhere
[C-MACRO-VIS]: macros.html#c-macro-vis
[C-MACRO-TY]: macros.html#c-macro-ty

[C-CRATE-DOC]: documentation.html#c-crate-doc
[C-EXAMPLE]: documentation.html#c-example
[C-QUESTION-MARK]: documentation.html#c-question-mark
[C-FAILURE]: documentation.html#c-failure
[C-LINK]: documentation.html#c-link
[C-METADATA]: documentation.html#c-metadata
[C-HTML-ROOT]: documentation.html#c-html-root
[C-RELNOTES]: documentation.html#c-relnotes
[C-HIDDEN]: documentation.html#c-hidden

[C-SMART-PTR]: predictability.html#c-smart-ptr
[C-CONV-SPECIFIC]: predictability.html#c-conv-specific
[C-METHOD]: predictability.html#c-method
[C-NO-OUT]: predictability.html#c-no-out
[C-OVERLOAD]: predictability.html#c-overload
[C-DEREF]: predictability.html#c-deref
[C-CTOR]: predictability.html#c-ctor

[C-INTERMEDIATE]: flexibility.html#c-intermediate
[C-CALLER-CONTROL]: flexibility.html#c-caller-control
[C-GENERIC]: flexibility.html#c-generic
[C-OBJECT]: flexibility.html#c-object

[C-NEWTYPE]: type-safety.html#c-newtype
[C-CUSTOM-TYPE]: type-safety.html#c-custom-type
[C-BITFLAG]: type-safety.html#c-bitflag
[C-BUILDER]: type-safety.html#c-builder

[C-VALIDATE]: dependability.html#c-validate
[C-DTOR-FAIL]: dependability.html#c-dtor-fail
[C-DTOR-BLOCK]: dependability.html#c-dtor-block

[C-DEBUG]: debuggability.html#c-debug
[C-DEBUG-NONEMPTY]: debuggability.html#c-debug-nonempty

[C-SEALED]: future-proofing.html#c-sealed
[C-STRUCT-PRIVATE]: future-proofing.html#c-struct-private
[C-NEWTYPE-HIDE]: future-proofing.html#c-newtype-hide
[C-STRUCT-BOUNDS]: future-proofing.html#c-struct-bounds

[C-STABLE]: necessities.html#c-stable
[C-PERMISSIVE]: necessities.html#c-permissive

<!-- END VERBATIM: source 1 -->

### Source 2: Pragmatic Rust Guidelines Checklist

Source: <https://microsoft.github.io/rust-guidelines/guidelines/checklist/>, file `src/guidelines/checklist/README.md` in <https://github.com/microsoft/rust-guidelines> at commit `28f83063c12243ff21247bf19f7d746328b5c293`. Copyright (c) Microsoft Corporation. Licence: MIT. Retrieved 2026-12-02.

<!-- BEGIN VERBATIM: source 2 -->

<!-- Copyright (c) Microsoft Corporation. Licensed under the MIT license. -->

# Checklist

- **Universal**
  - [ ] Follow the upstream guidelines ([M-UPSTREAM-GUIDELINES])
  - [ ] Use static verification ([M-STATIC-VERIFICATION])
  - [ ] Lint overrides should use `#[expect]` ([M-LINT-OVERRIDE-EXPECT])
  - [ ] Public types are Debug ([M-PUBLIC-DEBUG])
  - [ ] Public types meant to be read are Display ([M-PUBLIC-DISPLAY])
  - [ ] If in doubt, split the crate ([M-SMALLER-CRATES])
  - [ ] Names are free of weasel words ([M-WEASEL-WORDS])
  - [ ] Names of items are short ([M-SHORT-NAMES])
  - [ ] Prefer regular over associated functions ([M-REGULAR-FN])
  - [ ] Magic values are documented ([M-DOCUMENTED-MAGIC])
  - [ ] Use structured logging with message templates ([M-LOG-STRUCTURED])
- **Library / Interoperability**
  - [ ] Types are Send ([M-TYPES-SEND])
  - [ ] Native escape hatches ([M-ESCAPE-HATCHES])
  - [ ] Don't leak external types ([M-DONT-LEAK-TYPES])
  - [ ] Items come from their original crate ([M-FOREIGN-REEXPORTS])
  - [ ] Accept `impl AsRef<>` where feasible ([M-IMPL-ASREF])
  - [ ] Accept `impl RangeBounds<>` where feasible ([M-IMPL-RANGEBOUNDS])
  - [ ] Accept `impl 'IO'` where feasible ('sans IO') ([M-IMPL-IO])
- **Library / UX**
  - [ ] Abstractions don't visibly nest ([M-SIMPLE-ABSTRACTIONS])
  - [ ] Avoid smart pointers and wrappers in APIs ([M-AVOID-WRAPPERS])
  - [ ] Prefer types over generics, generics over dyn traits ([M-DI-HIERARCHY])
  - [ ] Errors are canonical structs ([M-ERRORS-CANONICAL-STRUCTS])
  - [ ] Canonical error conversion uses `From`, not `map_err` ([M-FROM-ERROR])
  - [ ] Complex type construction has builders ([M-INIT-BUILDER])
  - [ ] Complex type initialization hierarchies are cascaded ([M-INIT-CASCADED])
  - [ ] Services are Clone ([M-SERVICES-CLONE])
  - [ ] Essential functionality should be inherent ([M-ESSENTIAL-FN-INHERENT])
  - [ ] Modules are balanced in size and scope ([M-BALANCED-MODULES])
  - [ ] Don't define preludes ([M-NO-PRELUDE])
  - [ ] Parameter ordering is consistent ([M-PARAMETER-CONSISTENCY])
  - [ ] Collections implement the appropriate iter traits ([M-COLLECTION-TRAITS])
  - [ ] Functions are `async` over returning a Future ([M-ASYNC-FN])
- **Library / Resilience**
  - [ ] I/O and system calls are mockable ([M-MOCKABLE-SYSCALLS])
  - [ ] Test utilities are feature gated ([M-TEST-UTIL])
  - [ ] Integration tests live under `tests/` ([M-INTEGRATION-TESTS])
  - [ ] Use the proper type family ([M-STRONG-TYPES])
  - [ ] Newtypes guard their invariants ([M-STRONG-TYPES-GUARD])
  - [ ] Builders validate in final `.build()` ([M-BUILD-RESULT])
  - [ ] Don't glob re-export items ([M-NO-GLOB-REEXPORTS])
  - [ ] Avoid statics ([M-AVOID-STATICS])
  - [ ] Production code uses telemetry, not println ([M-LOG-NOT-PRINT])
- **Library / Building**
  - [ ] Libraries work out of the box ([M-OOBE])
  - [ ] Native `-sys` crates compile without dependencies ([M-SYS-CRATES])
  - [ ] Features are additive ([M-FEATURES-ADDITIVE])
- **Macros**
  - [ ] Macros are a last resort ([M-MACRO-LAST-RESORT])
  - [ ] Prefer 'macros by example' over proc macros ([M-EXAMPLE-OVER-PROC])
  - [ ] Macros don't lie about signatures ([M-MACROS-DONT-LIE])
  - [ ] Macros assume main crate ([M-MACRO-MAIN-CRATE])
  - [ ] Pin supporting proc macro crates ([M-MACRO-VERSION-PIN])
  - [ ] Third party items come from hidden `_private` module ([M-MACRO-HELPERS])
  - [ ] Proc macros should have separate impl crate incl. tests ([M-PROC-IMPL])
  - [ ] Proc macros don't produce implied or hidden items ([M-PROC-IMPLIED-ITEMS])
- **Applications**
  - [ ] Use mimalloc for apps ([M-MIMALLOC-APPS])
  - [ ] Applications may use Anyhow or derivatives ([M-APP-ERROR])
  - [ ] Applications target highest viable target-cpu ([M-TARGET-CPU])
- **FFI**
  - [ ] Isolate DLL state between FFI libraries ([M-ISOLATE-DLL-STATE])
  - [ ] Business logic belongs in core crates, FFI only translates ([M-FFI-TRANSLATES])
  - [ ] FFI crates follow established naming conventions ([M-FFI-NAMING])
- **Correctness**
  - [ ] Unsafe needs reason, should be avoided ([M-UNSAFE])
  - [ ] Unsafe implies undefined behavior ([M-UNSAFE-IMPLIES-UB])
  - [ ] All code must be sound ([M-UNSOUND])
  - [ ] Panic means 'stop the program' ([M-PANIC-IS-STOP])
  - [ ] Detected programming bugs are panics, not errors ([M-PANIC-ON-BUG])
  - [ ] Panic continuation is last resort ([M-PANIC-CONTINUATION])
  - [ ] Custom panics have a helpful message ([M-PANIC-MESSAGE])
- **Performance**
  - [ ] Optimize for throughput, avoid empty cycles ([M-THROUGHPUT])
  - [ ] Identify, profile, optimize the hot path early ([M-HOTPATH])
  - [ ] Long-running tasks should have yield points ([M-YIELD-POINTS])
  - [ ] Reuse allocations where possible ([M-MEM-REUSE])
  - [ ] Library telemetry does not tank performance ([M-LOG-OVERHEAD])
  - [ ] Nested type hierarchies should avoid needless indirection ([M-AVOID-INDIRECTION])
  - [ ] Use boxed slices and strings for immutable owned sequences ([M-BOX-DST])
  - [ ] Shrink collections to fit after building ([M-SHRINK-TO-FIT])
  - [ ] Use a fast hasher where possible ([M-FAST-HASHER])
  - [ ] Collections are created with sufficient initial capacity ([M-INITIAL-CAPACITY])
  - [ ] Hot `async` functions reduce stack size ([M-ASYNC-STACK-SIZE])
- **Project**
  - [ ] Common settings come from the workspace Cargo.toml ([M-CARGO-WORKSPACE])
  - [ ] The workspace lists and versions all crates ([M-CRATES-IN-WORKSPACE])
  - [ ] All crates are siblings in one folder ([M-CRATES-FLAT-FOLDER])
  - [ ] New crates target latest edition ([M-LATEST-EDITION])
  - [ ] MSRV is conservatively updated ([M-MSRV])
- **Documentation**
  - [ ] First sentence is one line; approx. 15 words ([M-FIRST-DOC-SENTENCE])
  - [ ] Has comprehensive module documentation ([M-MODULE-DOCS])
  - [ ] Documentation has canonical sections ([M-CANONICAL-DOCS])
  - [ ] Mark `pub use` items with `#[doc(inline)]` ([M-DOC-INLINE])
- **AI**
  - [ ] Design with AI use in mind ([M-DESIGN-FOR-AI])
  - [ ] Items are only visible through one path ([M-SINGLE-ITEM-PATH])
  - [ ] Avoid meta design documentation ([M-NO-META-DESIGN-DOCUMENTATION])
  - [ ] Tests do not assert ground truth ([M-TAUTOLOGICAL-TESTS])
  - [ ] Rust code solves Rust problems ([M-RUST-SHAPED])

<!-- Universal  -->
[M-UPSTREAM-GUIDELINES]: ../universal/#M-UPSTREAM-GUIDELINES
[M-STATIC-VERIFICATION]: ../universal/#M-STATIC-VERIFICATION
[M-LINT-OVERRIDE-EXPECT]: ../universal/#M-LINT-OVERRIDE-EXPECT
[M-PUBLIC-DEBUG]: ../universal/#M-PUBLIC-DEBUG
[M-PUBLIC-DISPLAY]: ../universal/#M-PUBLIC-DISPLAY
[M-SMALLER-CRATES]: ../universal/#M-SMALLER-CRATES
[M-WEASEL-WORDS]: ../universal/#M-WEASEL-WORDS
[M-SHORT-NAMES]: ../universal/#M-SHORT-NAMES
[M-REGULAR-FN]: ../universal/#M-REGULAR-FN
[M-DOCUMENTED-MAGIC]: ../universal/#M-DOCUMENTED-MAGIC
[M-LOG-STRUCTURED]: ../universal/#M-LOG-STRUCTURED
[M-LOG-NOT-PRINT]: ../libs/resilience/#M-LOG-NOT-PRINT

<!-- Libs -->
[M-TYPES-SEND]: ../libs/interop/#M-TYPES-SEND
[M-DONT-LEAK-TYPES]: ../libs/interop/#M-DONT-LEAK-TYPES
[M-FOREIGN-REEXPORTS]: ../libs/interop/#M-FOREIGN-REEXPORTS
[M-ESCAPE-HATCHES]: ../libs/interop/#M-ESCAPE-HATCHES
[M-STRONG-TYPES]: ../libs/resilience/#M-STRONG-TYPES
[M-STRONG-TYPES-GUARD]: ../libs/resilience/#M-STRONG-TYPES-GUARD
[M-NO-GLOB-REEXPORTS]: ../libs/resilience/#M-NO-GLOB-REEXPORTS
[M-ESSENTIAL-FN-INHERENT]: ../libs/ux/#M-ESSENTIAL-FN-INHERENT
[M-MOCKABLE-SYSCALLS]: ../libs/resilience/#M-MOCKABLE-SYSCALLS
[M-SIMPLE-ABSTRACTIONS]: ../libs/ux/#M-SIMPLE-ABSTRACTIONS
[M-AVOID-WRAPPERS]: ../libs/ux/#M-AVOID-WRAPPERS
[M-DI-HIERARCHY]: ../libs/ux/#M-DI-HIERARCHY
[M-ERRORS-CANONICAL-STRUCTS]: ../libs/ux/#M-ERRORS-CANONICAL-STRUCTS
[M-FROM-ERROR]: ../libs/ux/#M-FROM-ERROR
[M-INIT-BUILDER]: ../libs/ux/#M-INIT-BUILDER
[M-BUILD-RESULT]: ../libs/resilience/#M-BUILD-RESULT
[M-INIT-CASCADED]: ../libs/ux/#M-INIT-CASCADED
[M-SERVICES-CLONE]: ../libs/ux/#M-SERVICES-CLONE
[M-IMPL-ASREF]: ../libs/interop/#M-IMPL-ASREF
[M-IMPL-RANGEBOUNDS]: ../libs/interop/#M-IMPL-RANGEBOUNDS
[M-IMPL-IO]: ../libs/interop/#M-IMPL-IO
[M-BALANCED-MODULES]: ../libs/ux/#M-BALANCED-MODULES
[M-NO-PRELUDE]: ../libs/ux/#M-NO-PRELUDE
[M-PARAMETER-CONSISTENCY]: ../libs/ux/#M-PARAMETER-CONSISTENCY
[M-COLLECTION-TRAITS]: ../libs/ux/#M-COLLECTION-TRAITS
[M-ASYNC-FN]: ../libs/ux/#M-ASYNC-FN
[M-TEST-UTIL]: ../libs/resilience/#M-TEST-UTIL
[M-INTEGRATION-TESTS]: ../libs/resilience/#M-INTEGRATION-TESTS
[M-AVOID-STATICS]: ../libs/resilience/#M-AVOID-STATICS
[M-OOBE]: ../libs/building/#M-OOBE
[M-SYS-CRATES]: ../libs/building/#M-SYS-CRATES
[M-FEATURES-ADDITIVE]: ../libs/building/#M-FEATURES-ADDITIVE

<!-- Apps -->
[M-APP-ERROR]: ../apps/#M-APP-ERROR
[M-MIMALLOC-APPS]: ../apps/#M-MIMALLOC-APPS
[M-TARGET-CPU]: ../apps/#M-TARGET-CPU

<!-- FFI -->
[M-ISOLATE-DLL-STATE]: ../ffi/#M-ISOLATE-DLL-STATE
[M-FFI-TRANSLATES]: ../ffi/#M-FFI-TRANSLATES
[M-FFI-NAMING]: ../ffi/#M-FFI-NAMING

<!-- Correctness -->
[M-UNSAFE]: ../correctness/#M-UNSAFE
[M-UNSAFE-IMPLIES-UB]: ../correctness/#M-UNSAFE-IMPLIES-UB
[M-UNSOUND]: ../correctness/#M-UNSOUND
[M-PANIC-IS-STOP]: ../correctness/#M-PANIC-IS-STOP
[M-PANIC-ON-BUG]: ../correctness/#M-PANIC-ON-BUG
[M-PANIC-CONTINUATION]: ../correctness/#M-PANIC-CONTINUATION
[M-PANIC-MESSAGE]: ../correctness/#M-PANIC-MESSAGE

<!-- Performance -->
[M-HOTPATH]: ../performance/#M-HOTPATH
[M-THROUGHPUT]: ../performance/#M-THROUGHPUT
[M-YIELD-POINTS]: ../performance/#M-YIELD-POINTS
[M-MEM-REUSE]: ../performance/#M-MEM-REUSE
[M-LOG-OVERHEAD]: ../performance/#M-LOG-OVERHEAD
[M-AVOID-INDIRECTION]: ../performance/#M-AVOID-INDIRECTION
[M-BOX-DST]: ../performance/#M-BOX-DST
[M-SHRINK-TO-FIT]: ../performance/#M-SHRINK-TO-FIT
[M-FAST-HASHER]: ../performance/#M-FAST-HASHER
[M-INITIAL-CAPACITY]: ../performance/#M-INITIAL-CAPACITY
[M-ASYNC-STACK-SIZE]: ../performance/#M-ASYNC-STACK-SIZE

<!-- Project -->
[M-CARGO-WORKSPACE]: ../project/#M-CARGO-WORKSPACE
[M-CRATES-IN-WORKSPACE]: ../project/#M-CRATES-IN-WORKSPACE
[M-CRATES-FLAT-FOLDER]: ../project/#M-CRATES-FLAT-FOLDER
[M-LATEST-EDITION]: ../project/#M-LATEST-EDITION
[M-MSRV]: ../project/#M-MSRV

<!-- Docs -->
[M-FIRST-DOC-SENTENCE]: ../docs/#M-FIRST-DOC-SENTENCE
[M-MODULE-DOCS]: ../docs/#M-MODULE-DOCS
[M-CANONICAL-DOCS]: ../docs/#M-CANONICAL-DOCS
[M-DOC-INLINE]: ../docs/#M-DOC-INLINE

<!-- Macros -->
[M-MACRO-LAST-RESORT]: ../macros/#M-MACRO-LAST-RESORT
[M-EXAMPLE-OVER-PROC]: ../macros/#M-EXAMPLE-OVER-PROC
[M-MACROS-DONT-LIE]: ../macros/#M-MACROS-DONT-LIE
[M-MACRO-MAIN-CRATE]: ../macros/#M-MACRO-MAIN-CRATE
[M-MACRO-VERSION-PIN]: ../macros/#M-MACRO-VERSION-PIN
[M-MACRO-HELPERS]: ../macros/#M-MACRO-HELPERS
[M-PROC-IMPL]: ../macros/#M-PROC-IMPL
[M-PROC-IMPLIED-ITEMS]: ../macros/#M-PROC-IMPLIED-ITEMS

<!-- AI -->
[M-DESIGN-FOR-AI]: ../ai/#M-DESIGN-FOR-AI
[M-SINGLE-ITEM-PATH]: ../ai/#M-SINGLE-ITEM-PATH
[M-NO-META-DESIGN-DOCUMENTATION]: ../ai/#M-NO-META-DESIGN-DOCUMENTATION
[M-TAUTOLOGICAL-TESTS]: ../ai/#M-TAUTOLOGICAL-TESTS
[M-RUST-SHAPED]: ../ai/#M-RUST-SHAPED

<!-- END VERBATIM: source 2 -->
