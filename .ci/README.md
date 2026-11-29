# CI and unsigned release

All CI runs in GitHub Actions, on Depot's runners. `.github/workflows/ci.yml` runs
two fast jobs on every PR, `lint` and `typescript`. The `rust` job is started by hand only for now
(Actions → CI → Run workflow). `.ci/check.sh` holds their commands:

- `lint`: formatting and lint for TypeScript and both Rust builds (Clippy, warnings denied),
  plus a privacy scan of repository text files.
- `typescript`: type checks, compiler and fixture tests, window component tests, and the web build.
- `rust`: Builds the Runner in `target` and the cloud Server in `target/cloud`.
  They share only Cargo's intermediate cache. CI checks that each forbidden
  symbol pattern finds a match in the Runner build and none in the cloud
  build, then runs the [test matrix](../packages/server/tests/README.md).

Playwright runs locally. To run the full Rust workspace, headless end-to-end tests,
or the browser suite:
`cargo test --workspace`, `proto run bun -- e2e/run.ts`, and
`proto run bun -- run e2e:browser` (see `e2e/README.md`).

Pull requests and pushes to `main` or `dev` run only the cheap Linux jobs: lint
and TypeScript. Run the Rust stage locally with `moon run workspace:ci-rust` before changing Rust code. Draft pull requests are skipped; the jobs start when a pull
request is marked ready for review. `dev` is the integration branch: feature pull requests target
it, and `main` is updated from it. The `desktop-mac` and `desktop-windows` jobs build the
unsigned apps only when the workflow is started by hand (Actions → CI → Run
workflow), because desktop runners cost more (macOS 20×, Windows 2× Linux). They build
and upload the bundle (`desktop-mac-<arch>`,
`desktop-windows-x64`); they run no test suites. Download caches cover pinned
tools, Bun and Cargo; sccache covers Rust compilation on Linux and macOS.

Run `bash .ci/release-macos.sh` on macOS arm64 for a manual local release, or
manually dispatch the **Unsigned macOS release** workflow. The Tauri hook builds
the Runner and plugin host before bundling. The script then builds the
cloud Server and actions-only host for the standalone archive. Outputs are
`.ci-results/macos-arm64/Tokamaq.app`, `Tokamaq-macos-arm64.zip`, the standalone
`server-macos-arm64.tar.gz`, and `SHA256SUMS.txt`. The zip preserves macOS bundle
metadata. Actions artifacts wrap the directory for download; use the inner zip
to distribute the app. Nothing is signed, notarized or published.

`MACOS_SIGNING_IDENTITY` and `MACOS_NOTARIZATION_PROFILE` (also named workflow
inputs) reserve the future signing identity/keychain profile configuration.
Leave both empty; nonempty values currently fail instead of suggesting that the
artifact is signed. No secrets are required. Running the CI workflow by hand on `main` still
produces standalone server archives for x64 and arm64 as download artifacts.
The former nightly publishing helper remains available for existing server
release consumers, but these workflows do not invoke it.

## Windows desktop

The Windows job runs on pushes to `main` and when the workflow is started by hand. It is
skipped on pull requests.

`desktop-windows` builds an unsigned x64 NSIS installer on Depot's documented
`depot-windows-2025` runner. It is temporarily
`continue-on-error: true`; remove that once builds and installed-app smoke checks
are reliable. It builds and bundles the app, runs the server's `--build-id` smoke
check, and uploads the installer. The job reads the runner's logical CPU count
and uses it for `CARGO_BUILD_JOBS` and `RAYON_NUM_THREADS`; Depot documents this
runner as 2 CPUs and 8 GB of memory.

Tool and dependency downloads use Actions caches. A separate Windows-only
Actions cache stores `target/release`, excluding installer bundles and incremental
files. This reuses compiled dependencies, build scripts, proc macros and linking
outputs; Cargo still checks whether inputs changed. The key includes the x64
MSVC target, architecture, pinned toolchain files, Cargo lockfile/manifests and
Cargo configuration, with a commit suffix. A matching prefix restores the latest
compatible build after a source change; successful builds save a new entry after
the smoke check. Exact hits do not upload again. Depot backs these Actions caches
and controls their retention and storage limits at the organization level.

The cache also records hashes and timestamps for tracked inputs. Before building,
`.ci/windows-cache-inputs.mjs` restores a timestamp only if the file's SHA-256
matches the saved input, so Cargo can reuse unchanged workspace crates after a
fresh checkout. Changed or new files get fresh timestamps to invalidate stale
outputs. Generated plugin/frontend resources are rebuilt normally.

Windows does not use sccache. The earlier validation explicitly enabled its GHA
backend (`SCCACHE_GHA_ENABLED=true`), which reported `ReadOnly`, zero cache writes
and 263 write errors. This was not the WebDAV backend described in Depot's
sccache documentation. A diagnostic reproduced its startup failure:
`ghac returns invalid signed url that sas is missing`. sccache's GHA client
expects an Azure SAS upload URL, which Depot's cache proxy did not return;
sccache therefore disabled writes. The pinned Actions cache client successfully
saves/restores archives through that proxy. Caching Cargo's release directory also covers the Rust
binaries and proc macros that sccache reported as non-cacheable. Linux/macOS
retain their existing sccache configuration.

Runner and cache documentation: [Windows runner sizes](https://depot.dev/docs/github-actions/runner-types#windows-runners),
[Depot Actions cache](https://depot.dev/docs/cache/integrations/github-actions),
[Depot sccache configuration](https://depot.dev/docs/cache/integrations/sccache).

Download **desktop-windows-x64** from the CI run's Artifacts section (or use
`gh run download <run-id> -n desktop-windows-x64`). Extract the artifact and run
`Tokamaq_0.1.0_x64-setup.exe` on Windows x64. The artifact expires after seven days.
The installer is unsigned; Windows may require accepting its unknown-publisher
prompt. No signing secrets are required.

Caller actions and server actions are unavailable on Windows until TKM-234.
Calls return `Plugin code is not supported on Windows yet.` Windows CI checks the
build and server identity only. It does not launch the installer or desktop UI.

On a Windows PC, install and open the bundle, then switch servers. No terminal
should appear. Check local server authentication, persistence and upgrade
behavior. The app contains its Runner in a Job Object. The host uses graceful
HTTP server shutdown; its Unix SIGTERM fallback is not available on Windows.
Token files rely on inherited Windows profile ACLs rather than Unix mode bits.

## npm development releases

In Actions, run **Publish npm development packages** with **dry_run** on.
Download the four tarballs from the run. All four share a version of the form
`0.1.0-dev.N`. Leave **version** empty to add one to the highest matching git
tag, starting at `0.1.0-dev.1`.

Run it again from the same commit with the same version and **dry_run** off.
The workflow publishes under the npm `dev` tag, then pushes `v<version>` and
creates a GitHub prerelease. To finish an interrupted release, run it at the
same commit with that version. It skips tarballs that already match npm.

The owner must publish each package once by hand. Enable two-factor sign-in on
your npm account and run `npm login`. From the dry-run download, run
`npm publish <tarball> --tag dev --access public` for sdk, ui, build, then runtime.
Rerun at the same version and commit with **dry_run** off to record the tag and
GitHub prerelease.

On npmjs.com, set up a trusted publisher on each package. Select GitHub Actions,
organisation `pixelscortex`, repository `tokamaq`, workflow file
`publish-dev.yml`, and allow `npm publish`. Publish the next development
version from Actions within two days, or the trusted publisher expires.

To build the tarballs or test a plugin locally:

```sh
proto run bun -- .ci/publish-dev.mjs pack 0.1.0-dev.1 .ci-results/npm-dev
proto run bun -- .ci/publish-dev-smoke.mjs
```
