# Third-party notices

The MIT licence in `LICENSE` covers the code written for Tokamak in this
repository. It does not cover the libraries Tokamak depends on. Each of those
keeps its own licence, and anyone who builds, copies or redistributes Tokamak
must follow those licences as well.

## SurrealDB

The Tokamak server links these SurrealDB crates:

- `surrealdb-types`
- `surrealdb-datastore`
- `surrealdb-idx`
- `surrealdb-kvs`
- `surrealdb-kvs-any`

SurrealDB publishes its database crates under the Business Source License 1.1,
not under an open-source licence. In short, that licence allows use, copying
and modification, but does not allow offering the software to third parties as
a hosted database service without a commercial licence from SurrealDB. Each
version changes to the Apache License 2.0 on its Change Date.

A built Tokamak server contains this code, so the binary as a whole is not
MIT-only. Read the licence file shipped with each crate, or
<https://github.com/surrealdb/surrealdb/blob/main/LICENSE>, for the exact
terms. This summary is not legal advice and does not replace them.

## Everything else

All other dependencies are listed in `Cargo.lock` and `bun.lock`. Their
licences are in their own packages. `cargo metadata` and the package
registries show the licence of each one.
