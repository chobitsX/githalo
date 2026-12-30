## Summary

<!-- Describe what this PR changes and why. -->

## Verification

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo check --locked --all-targets` passes
- [ ] `cargo clippy --locked --all-targets -- -D warnings` passes
- [ ] `cargo test --locked` passes
- [ ] `cargo test --locked --no-default-features` passes
- [ ] For user-facing changes, checked English and Simplified Chinese, including errors and tooltips
- [ ] For navigation, loading, refresh, or cache changes, ran the [interaction checks](https://github.com/chobitsX/githalo/blob/main/docs/interaction-performance.md). Verified that rapid switching preserves the latest selection and that stale previews cannot trigger writes.
- [ ] For automatic reads, verified that repeated repaints after a failure do not keep starting work. Recorded retry counts and checked recovery.

## Screenshots (if UI changed)

<!-- Attach before/after screenshots or recordings if applicable. -->
<!-- For async UI changes, show the selection before, during, and after a read.
     Include a first visit, a return visit, and a slow or failed read. Note any untested cases. -->
