# Changelog

All notable changes to this project will be documented in this file.

## [v0.32.1] - 2026-12-27

### 🐛 Bug Fixes
- keep only short names in the caches

### 🧹 Chores
- bump version

## [v0.32.0] - 2026-12-24

### 🚀 Features
- move to rdfx 0.27, ld-core 0.10 and endonym 0.2 ⚠️ **BREAKING**
- move to ld-core 0.9 and xsd-rs 0.12 ⚠️ **BREAKING**

### 🧹 Chores
- bump version
- `deps` — update dependencies

## [v0.31.0] - 2026-12-18

### 🧹 Chores
- bump version
- switch to endonym

## [v0.30.1] - 2026-12-17

### ⚡ Performance
- `compaction` — move the options as one machine word

### 🧹 Chores
- bump version

## [v0.30.0] - 2026-12-17

### 🚀 Features
- `compaction` — keep identifiers out of compact IRIs on request ⚠️ **BREAKING**

### 🧹 Chores
- bump version
- `deps` — update dependencies

## [v0.29.2] - 2026-12-15

### 🐛 Bug Fixes
- `core` — stop a changed context sharing empty caches with its clones

### 🚀 Features
- `expansion` — expand a slice under the document's own context

### 🧹 Chores
- bump version

## [v0.29.1] - 2026-12-05

### 🐛 Bug Fixes
- `expansion` — keep `@none` as a value's language
- `expansion` — keep null-expanding index map keys

### 🧹 Chores
- bump version

## [v0.29.0] - 2026-12-04

### 🐛 Bug Fixes
- `error` — report spec error codes and chain causes through source() ⚠️ **BREAKING**
- `compaction` — keep an IRI on another authority absolute
- `core` — build without warnings under the ahash feature
- ignore @base in remote expandContext and Link contexts ⚠️ **BREAKING**
- resolve remote contexts against their final URL ⚠️ **BREAKING**
- `compaction` — keep JSON literal arrays whole

### 🔧 Refactor
- make the remote context stack crate-private ⚠️ **BREAKING**
- report all diagnostics through tracing ⚠️ **BREAKING**

### 🚀 Features
- `error` — add the accessors and chain display consumers need ⚠️ **BREAKING**

### 🧪 Tests
- run the W3C remote document suite

### 🧹 Chores
- bump version
- silence the workspace manifest warnings

## [v0.28.0] - 2026-11-19

### 🐛 Bug Fixes
- reject keyword terms and skip keyword-like terms in contexts

### 🚀 Features
- locate context errors in the term, key or url they fail on ⚠️ **BREAKING**

### 🧹 Chores
- bump version

## [v0.27.1] - 2026-11-09

### 📚 Documentation
- link the andromeda jsonld page and correct the readme

### 🧹 Chores
- update dependencies
- update dependencies

## [v0.27.0] - 2026-11-06

### 🚀 Features
- compare iris as strings on iri-rs 4 ⚠️ **BREAKING**
- drop the bytewise-iri feature and require iri-rs 3.5.0 ⚠️ **BREAKING**

### 🧹 Chores
- bump version
- bump version
- update dependencies

## [v0.26.0] - 2026-10-26

### ⚡ Performance
- cap the processed-context memo at 4096 entries

### 🧹 Chores
- update dependencies

## [v0.25.0] - 2026-10-20

### ⚡ Performance
- replace the process-wide key interner with shared keys

### 🏗️ Build
- let disabling default features turn off bytewise-iri

### 🚀 Features
- make loader futures send
- route compaction warnings through a handler

### 🧹 Chores
- update changelog
- bump version
- update dependencies

## [v0.24.0] - 2026-10-06

### 🚀 Features
- stack-safe objects, byte expansion and single-term iri expansion

### 🧹 Chores
- update changelog

## [v0.23.6] - 2026-10-05

### 🐛 Bug Fixes
- dereference every document on sufficient native stack

### 🧹 Chores
- update changelog
- bump version

## [v0.23.5] - 2026-10-03

### 🐛 Bug Fixes
- anchor attribute diagnostics on the jsonld path
- keep expansion and compaction off the caller's stack

### 🧹 Chores
- update changelog
- bump version

## [v0.23.4] - 2026-10-02

### 🚀 Features
- expose per-iri and per-value compaction

### 🧹 Chores
- update changelog
- bump version

## [v0.23.3] - 2026-09-30

### 🐛 Bug Fixes
- keep context processing off the caller's stack

### 🧹 Chores
- update changelog

## [v0.23.2] - 2026-09-30

### 🐛 Bug Fixes
- reprocess repeated top-level contexts

### 🧹 Chores
- update changelog
- bump version

## [v0.23.1] - 2026-09-28

### ⚡ Performance
- process each @context once per document during expansion

### 🧹 Chores
- update changelog
- bump version

## [v0.23.0] - 2026-09-26

### ⚡ Performance
- shard context memos to scale under contention

### 🧹 Chores
- update changelog
- update dependencies
- bump version

## [v0.22.1] - 2026-09-12

### 🐛 Bug Fixes
- make sonic-rs work again

### 🔧 Refactor
- switch to derive_where

### 🧹 Chores
- update changelog
- bump version
- update dependencies

## [v0.22.0] - 2026-08-04

### ⚡ Performance
- index expanded documents by discriminant instead of full hash
- stop cloning every expanded key in node expansion
- stop allocating on the compact-IRI selection path
- memoize compact-IRI selection across a property's values
- replace `Mown<Context>` with a boxed `ContextRef`
- box cold awaits in expansion
- parallel expansion
- performance tweaks
- more siphash cleanup and getting rid of clone in hot path
- string interning optimization
- improve compaction and expansion performance (hashing tweaks)
- further performance optimization
- sync fast-path for context processing without remote loads
- intern term keys
- don't invalidate inverse on every set normal
- cheaper inverse context
- avoid with(vocabulary).as_str() inside sort comparators
- emoize compact iri results per compaction call
- avoid per-iter alloc + cache prefix list
- memoize processed contexts
- avoid cloning context
- faster hashmaps
- lto

### 🎨 Style
- reformat code
- reformat code

### 🏗️ Build
- Set MSRV to 1.83.

### 🐛 Bug Fixes
- clippy warning cleanup
- correct expanded output shape, language maps, package contents and doc links
- overhaul macro crates
- caching correctness
- output correctness
- bug fixes
- some publish mechanics fixes
- pass full w3c suite, including json-ld 1.0
- clippy warnings
- handle vocabulary correctly with parallel feature on
- rust warnings and clippy lints
- fix test failures caused by the large refactor
- missing dependecy for doctest

### 👷 CI
- remove workflows

### 📚 Documentation
- add readme files
- update rustdoc
- update readme
- update documentation

### 🔧 Refactor
- rename badly named feature
- make derive macros work in a way where they figure out crate path automatically
- legacy cleanup
- improve public api quality
- drop locspan dependency
- drop unneeded deps
- replace async-std dependecy with tokio
- drop the faulty parallel feature
- use mediatype
- error handling
- polish
- switch to jstrict
- eliminating unnecessary allocations
- bring back tests
- new clap version
- a batch of dependency updates
- repository shape

### 🚀 Features
- expose sonic-rs interop
- `expandable` — implement flatten, add flatten_map and passthrough ⚠️ **BREAKING**
- add json-ld vocabulary
- add expandable trait
- better serde json integration
- switch to different library versions
- rust 2024 edition

### 🧪 Tests
- add compaction/expansion benchmarks

### 🧹 Chores
- update changelog
- require iri-rs 3.4.1 and forward its renamed bytewise feature
- update changelog
- update dependencies
- more cleanup
- more cleanup
- hardening
- implement functional gaps
- update json-ld test submodule to latest
- move to rdfx 0.24.0, jstrict 0.14.0, n-quads 0.21.0, msrv 1.96.0
- markdown licenses
- update and cleanup deps
- bump iri-rs
- update iri-rs pin
- polish
- structural tweaks
- update rustfmt configuration
- silence warning
- remove changelog
- fix clippy warnings.

<!-- generated by git-cliff -->
