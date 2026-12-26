# Midgard Admin console (`@midgard/console-admin`)

The unified, self-governing **Admin Control Panel** for the Midgard suite — one
console composing every subsystem's admin surface (IAM, KMS, governance, fabric,
Mimir registry, Bifrost release, observability). It renders under the Midgard red
scope (`body.theme-midgard`) but with `ConsoleShell product="admin"`: a grey
**ADMIN** ProductMark and a management-zone classification banner. Vite + React +
TypeScript, built on the same ported design system as the reference console.

## Run

```bash
pnpm install                                # from the repo root (once)
pnpm --filter @midgard/console-admin dev    # http://localhost:5178
pnpm --filter @midgard/console-admin build  # typecheck + production bundle
pnpm --filter @midgard/console-admin preview # serve the built bundle
```

Air-gap note: the app builds with `base: './'` and hash routing, so `dist/`
serves from any static path with no server rewrites and no outbound calls.

## Screens (8)

`/` Overview · `/approvals` Dual-control approvals · `/iam` Identity & roles ·
`/config` Config & policy · `/registry` Registry & governance · `/ledger` Audit
ledger · `/breakglass` Break-glass · `/copilot` Advisory copilot. Nav,
collapse-to-rail, and `<900px` drawers come from the shared `ConsoleShell`
(`NAV.admin`).

### Governance invariants on show

- **Dual-control with separation of duties** — `ApprovalsScreen` routes a second
  approver and DENIES self-approval live (requester == approver → `AC-AD-4`).
  Denials are ledgered too (`AC-AD-6`).
- **No super-admin** — `IamScreen` shows column-split, expiring, role-separated
  RBAC; the "SUPER-ADMIN ROLES" stat is a hard `0` (`AC-AD-2`).
- **GitOps config** — `ConfigScreen` walks diff → simulate → commit → rollback,
  every step signed (`FR-AD-6/7`).
- **Break-glass lifecycle** — `BreakGlassScreen` uses the `BreakGlass` DS
  component for request → time-boxed active → forced post-hoc review (`FR-AD-8`).
- **Advisory-only copilot** — `CopilotScreen` drafts, explains and simulates but
  never executes, and refuses with a visible named code (`FR-AD-10`).

## Data flows — the swap-later seam

Every screen reads data through the `AdminGateway` interface (`@midgard/sdk`) via
the `DataProvider` hooks — never a concrete client:

```ts
const g = useGateway<AdminGateway>();
const { data } = useAsync<AdminOverview, AdminGateway>((c) => c.getOverview());
```

Signed in to an enclosure (`VITE_GATEWAY=http`, below) it reads the gateway instead.
Otherwise the app is wired to `AdminMock` in [`src/main.tsx`](src/main.tsx):

```ts
const gateway: AdminGateway = new AdminMock();
```

The mock models real self-governing behaviour: a dual-control `approve()` that
enforces separation of duties and PQ-signs both granted and denied paths, a
GitOps config lifecycle (`simulateConfig` → `commitConfig` → `rollbackConfig`), a
break-glass request that time-boxes an active session, a live signed audit ledger
(`auditStream`), and an advisory-only copilot thread. 
## Against an enclosure

```bash
VITE_GATEWAY=http VITE_GATEWAY_URL=http://127.0.0.1:7710/api/v1 pnpm --filter @midgard/console-admin build
```

Start the gateway with `--allow-origin` for wherever you serve it (for `vite dev`,
`--allow-origin http://localhost:5178`).

This build signs in at the gateway and shows `/breakglass` from
`GET /api/v1/admin/alerts`: requests waiting for an officer, windows, and alerts, for a
user whose policy grants `ReadAlerts` on `breakglass-alerts` (the `security-officer` and
`auditor` roles). It is read-only; changes need a passkey, so they are made with
`mg-admin break-glass`. The gateway serves no other admin screen yet, so this
build has only that one, and none of the demonstration's screens or fixtures. `mg-install` installs
only the Midgard console, not this one.

## Structure

- `src/main.tsx` — bootstrap: tokens CSS, mode init, DataProvider, router.
- `src/live/` — the router and break-glass screen of the `VITE_GATEWAY=http` build.
- `src/app/` — `routes.tsx` (hash router), `ConsolePage` (router-aware shell
  wrapper, `product="admin"`), `ConsoleToolbar`.
- `src/screens/` — one component per screen (named exports). `ApprovalsScreen` is
  the flagship dual-control flow; source data comes from SDK hooks, never inline
  consts.
