# Release keys

Which keys sign Midgard, what each one may sign, and how a key is rotated or revoked.
[RF-SC-8] [AC-RF-SC-8b] [AC-RF-SC-8c]

The private halves are sealed keystores held outside the repository, made at the key
ceremony (`docs/ops/KEY_CEREMONY.md`; the record is
`docs/ops/ceremonies/2026-11-06-release-keys.md`). The public halves are committed under
`deploy/trust/`.

## The keys

| Key | Algorithm | Key id | Signs | Public half | SHA-256 of that file |
|---|---|---|---|---|---|
| Release signing | ML-DSA-87 | `midgard-release-2026` | every release binary, JS artefact, the installer kit, `images.lock` and the chart files; the trust bundle | `deploy/trust/release-trust.pub` | `0b4d013bbbc265cab2f57b4532ef8da11f037fb781d6d3e8ea3e0b9d40b54919` |
| Bifrost admission | ML-DSA-65 | `midgard-bifrost-2026` | admission to the Bifrost artefact registry, and the air-gap `.mgbundle` | `deploy/trust/bifrost-trust.pub` | `07e6e4bbdb37b17c1cf99f821b8480fa28f273c8859311f86ff0935e3cd2fd6d` |
| Model signing | ML-DSA-65 | `midgard-model-2026` | model manifests that `mimir-server` loads | `deploy/trust/model-signing.pub` | `58941dee250ebfac9dc9463ae8d4949152cb600469108e3c58329b2c00bc398f` |
| Release tags | SSH (FIDO2) | `jb.benjamin@veldris.io` | `v*` release tags | `deploy/trust/allowed_signers` | `80dbf0aa276f91f2644719a0eaa726281bb2453723fdc91fa4dccd041f2e269f` |

Check a public half against this table with `sha256sum deploy/trust/<file>`.

The release key is due for rotation annually (`docs/ops/PKI.md`, "Rotation cadence").
The model key's revocation is its own list (`mimir-server --revocation-file`). The
admission key is rotated by re-opening the registry under a new anchor.

## The release-key trust bundle

`deploy/trust/release-trust.bundle`, with its signature `release-trust.bundle.sig`, lists
every release key with:
- the window in which it may sign;
- whether it is revoked.

The format is in `crypto/attest/src/trust_bundle.rs`:

```text
midgard-trust-bundle 1
version 1
issued 1797292800
key midgard-release-2026 ML-DSA-87 sha256:<SHA-256 of the key> not-before 1793923200 not-after 1825459200 active
```

Times are Unix seconds, and each window runs from not-before up to, but not including,
not-after. A key line binds the id to the key itself (the SHA-256 of its verifying-key
bytes), so an id cannot be quietly moved to another key.

**Who signs it (owner decision, 14 December 2026).** A release key listed in the bundle
signs it. Today that is `midgard-release-2026` signing its own. There is no separate
offline root. Because of that, these rules hold:

- **A revocation is never taken back.** Each new bundle has a higher version, still lists
  every key the last one listed, bound to the same key, and keeps every revocation.
  Whoever holds a key can extend its window, but cannot un-revoke it.
- **A revoked key signs no later bundle.** A key may sign the bundle that revokes it, so a
  compromise can be declared with the compromised key itself.
- **The newest bundle known is the one applied.** The Bifrost registry keeps the newest
  bundle it has adopted and refuses an older one. A server installed with `get.sh`, and a
  host running `bifrost-agent`, keep the newest they have applied. A release image applies
  the newest of the one it was built with and one the operator mounts. An older bundle, or
  none, never brings a revoked key back, and two that contradict each other are refused.

**Where each rule is enforced.** Attestations carry no timestamp, so nothing can tell when
an artefact was signed. A key's window therefore binds the moments that can be dated.
Revocation binds everything (owner decision, 14 December 2026).

| Where | What it checks |
|---|---|
| `mg-sign sign --trust-bundle` (`just sign`, every release) | the key is listed, not revoked, and inside its window now |
| `mg-register register` (admission to the registry) | the same |
| `mg-register trust` | the bundle verifies against the release anchor and replaces the one the registry holds. Everything signed by a key it revokes is quarantined: kept, listed as `quarantined`, and refused at deploy |
| `mg-verify --trust-bundle` (`just verify`) | the key is listed and not revoked |
| `get.sh`, `mg-install --release` (`mg-verify --trust-state`) | the same, under the newest of the release's bundle and the one the server keeps in `/var/lib/midgard-release/release-trust.held` |
| `bifrost-agent --apply` | the same, under the newest of `--trust-bundle` and the one the host keeps in its `--root` |
| Every release image's entrypoint (`mg-verify --run-service`) | the same, under the newest of the bundle the image was built with and one mounted at `/etc/midgard/trust-update` |

An expired key keeps verifying what it signed inside its window, so a running enclosure
does not stop when a key expires. A revoked key verifies nothing.

## The first bundle (an owner action)

No bundle is committed yet. Until one is, releases are verified as before, against the
anchor alone. To make the first one, use the machine that holds the release keystore.
The window below runs from the ceremony (6 November 2026) for one year, matching the
annual rotation:

```bash
mg-sign trust-bundle draft --trust-anchor deploy/trust/release-trust.pub \
    --not-before 1793923200 --not-after 1825459200 > deploy/trust/release-trust.bundle
mg-sign trust-bundle sign deploy/trust/release-trust.bundle \
    --keystore <release keystore> --keystore-passphrase-file <its passphrase file>
mg-sign trust-bundle check deploy/trust/release-trust.bundle \
    --trust-anchor deploy/trust/release-trust.pub
```

Commit both files with a signed commit. From then on:
- every release checks the bundle, and signs and admits only under it;
- the release publishes the bundle;
- every image carries it.

The signing runner holds the same keystore, so the bundle can also be signed there.
A release dry run makes and signs a throwaway bundle on every release-affecting change,
which proves this path in CI.

## Rotating the release key

1. Generate the new key at a ceremony. Append its line to `release-trust.pub` and keep
   the old line.
2. Write the next bundle version. List both keys:
   - give the old key a not-after at the changeover;
   - give the new key its year.
3. Sign it with the old key, still inside its window, against the bundle it replaces:

   ```bash
   mg-sign trust-bundle sign deploy/trust/release-trust.bundle --keystore <old keystore> \
       --previous <the bundle it replaces> --trust-anchor deploy/trust/release-trust.pub
   ```

4. Release with the new key.

Leave the old key listed and active. Its window has ended, so it signs nothing new, and
what it signed keeps verifying. Remove its anchor line only when nothing it signed is
still in use.

## Revoking a key

On a suspected compromise, write the next bundle version with that key's line ending
`revoked <seconds now> key-compromise`. Sign it with another listed key that is not
revoked. If there is none, sign it with the compromised key itself; that is allowed for
this one bundle. Use `--previous`, as for a rotation, then commit it. After that:

- **The Bifrost registry:** `mg-register trust --registry <dir> --trust-bundle <bundle>
  --release-anchor deploy/trust/release-trust.pub --admission-anchor
  deploy/trust/bifrost-trust.pub` quarantines at once everything resting on the key.
- **New installs and upgrades:** `get.sh` and the next release's images carry the new
  bundle.
- **A cluster still running images built before the revocation:** give it the new bundle,
  then restart. Each pod applies the newest bundle it finds **when it starts**, so a pod
  that is not restarted is not checked again:

  ```bash
  kubectl -n midgard create configmap midgard-trust-update \
      --from-file=release-trust.bundle --from-file=release-trust.bundle.sig
  helm upgrade midgard deploy/helm/midgard --reuse-values \
      --set trustUpdateConfigMap=midgard-trust-update
  kubectl -n midgard rollout restart statefulset
  ```

  Pods whose binary the revoked key signed will not start again. That is the point, so
  have the re-signed release ready. For `mg-kms-plugin`, put both files in
  `/etc/midgard-kms/trust-update` on every control-plane node.
- **A server installed with `get.sh`, or any host, with no new release:**

  ```bash
  mg-verify --adopt-trust-bundle release-trust.bundle --trust-anchor release-trust.pub \
      --trust-state /var/lib/midgard-release/release-trust.held
  ```

  It prints the version now held and the keys it revokes. Nothing is downloaded, so this
  is also how an air-gapped site takes a revocation. For a `bifrost-agent` host, name
  `release-trust.held` in its `--root` instead.

Use the incident procedure for the rest (`docs/ops/INCIDENT_RESPONSE.md`).

A revoked key cannot sign a release. Re-sign anything still needed with a key that is
not revoked, in a new release.

## What this does not cover yet

- **There is no offline root.** The release key vouches for itself. A stolen key can
  extend its own window, but cannot undo a revocation already in a bundle the verifier
  holds. RF-SC-8 proposes an offline SLH-DSA root, and the owner decided against it for
  now.
- **A machine can be made to forget.** The bundle a host keeps is a file only root
  writes; whoever is root there can delete it. `mg-verify` run by hand with no
  `--trust-state` keeps nothing.
- **A pod is checked when it starts.** A running one is not stopped by a revocation until
  it is restarted.
- **A `get.sh` from before this release** keeps no bundle, so running an old one can still
  install what its own bundle allowed.
- **Only the release key is covered.** The admission and model keys are not in the
  bundle.
