## What changes, and why

<!-- What is now true that was not before. Name the requirement tag(s): [FR-…] [NFR-…] [AC-…] [RC-…], and any finding id it closes (VLD-ANB-…, AMN-…). -->

## How it is proven

<!-- The tests that show it, and how a reviewer runs them. Say what could not be tested offline and where the boundary is. -->

## Checklist

- [ ] Every commit is signed with a key in `deploy/trust/commit_signers`.
- [ ] Changed sources under `services/`, `mimir/`, `products/` and `clients/` cite a requirement tag.
- [ ] `cargo fmt` and clippy at deny-warnings are clean for the crates touched.
- [ ] The tests of every crate touched pass, under both crypto backends where it applies.
- [ ] No new dependency, or `/vendor` and `Cargo.lock` are updated together and the scan is clean.
- [ ] No secret, key or personal data is committed.
- [ ] Fails closed: a mutating or authorising path has an explicit error path and is audited.
- [ ] The risk register, claims ledger (`bash tools/ci/claims.sh --render`) and docs say what is now true, and no stronger.
- [ ] `CHANGELOG.md` has a line under Unreleased.
