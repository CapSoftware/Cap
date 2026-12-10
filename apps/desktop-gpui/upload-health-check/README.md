# Upload Health Core Checks

This standalone workspace imports the production upload-health source files;
it does not copy or substitute their implementations. Run from the repository:

```sh
cargo test --manifest-path apps/desktop-gpui/upload-health-check/Cargo.toml
```

The suite covers lifecycle/cancellation barriers, real loopback HTTP uploads of
the embedded synthetic MP4, response validation, account/server cache isolation,
resolution policy and strict generation of all shipped locale catalogs. It uses
no real account, external endpoint, screen capture or stored credentials.

The separate workspace avoids pulling GPUI, capture devices and FFmpeg into a
core policy test. It intentionally does **not** compile or validate native GPUI
views, authenticated request construction, recording integration, deployed Web
middleware or the actual capture pipeline. A passing suite is not a substitute
for the full desktop build, app tests and visual verification.

Direct Tokio/reqwest versions match the desktop lockfile. This workspace resolves
its own transitive dependencies; it does not claim the entire desktop dependency
graph was tested. Do not mark a PR ready based only on these checks.
