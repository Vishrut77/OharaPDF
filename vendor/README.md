# Vendored Patches

## `hayro-interpret` (0.9.0)

- **Patch file**: `hayro-interpret.patch`
- **Files modified**:
  - `vendor/hayro-interpret/src/interpret/mod.rs`
  - `vendor/hayro-interpret/src/context.rs`
  - `vendor/hayro-interpret/src/function/type4.rs`
- **What was changed**:
  - Added `pub skip_annotations: Vec<ObjectIdentifier>` to `InterpreterSettings` (empty by default).
  - Inside `interpret_page`'s `RenderContent::ANNOTATIONS` loop, skipped any annotation dictionary whose `obj_id()` is listed in `context.settings.skip_annotations`.
  - Added `pub cancel: Option<Arc<AtomicBool>>` to `InterpreterSettings` and `Context::is_cancelled()`, polled at entry to `interpret` and every 256 operators in the content stream loop (covering pages, form XObjects, Type 3 glyphs, tiling patterns, and annotations).
  - Added a nesting depth limit (64) to `type4::parse_procedure_inner` and a step budget (1,000,000) to `type4::eval_inner`.
- **Why**:
  - Allows `pdf_spike` to load existing PDF markup annotations (`Highlight`, `Underline`, `StrikeOut`, `Squiggly`), edit/recolor/delete them in our overlay without drawing them twice, while keeping `hayro`'s native rendering for all other annotations (links, text notes, stamps, widgets, etc.).
- **Upgrading**: Copy the new `hayro-interpret` version into `vendor/hayro-interpret` and re-apply `vendor/hayro-interpret.patch` (preserving `LICENSE-APACHE` and `LICENSE-MIT`).
