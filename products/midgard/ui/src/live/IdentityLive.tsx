import { Badge, Card, MarkingChip, Table } from '@midgard/design-system';
import { Facts, ReadState, useAsync, useSession } from '@midgard/ui-shared';
import type { MarkingLevel, PolicyRule } from '@midgard/sdk';
import { LivePage, Note } from './LivePage';

/* Identity & access: the signed-in user's own, as the server reads their session, and the
 * policy rules that name their roles. Who else may sign in is administration, and is not
 * shown in a browser. [NFR-SEC-2] [AC-M-4] */
export function IdentityLive() {
  const { session } = useSession();
  const policies = useAsync((c) => c.listPolicies(), []);
  const roles = new Set(session?.roles ?? []);
  const rules = (policies.data ?? []).filter((r) => r.roles.some((x) => roles.has(x)));

  return (
    <LivePage active="identity" context="ENCLOSURE / IDENTITY & ACCESS">
      <h1 style={{ fontSize: 'var(--fs-h3)', margin: 0 }}>Your access</h1>
      {session && (
        <Card>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap', marginBottom: 8 }}>
            <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0, overflowWrap: 'anywhere' }}>{session.subject}</h2>
            <MarkingChip level={session.clearance as MarkingLevel} />
          </div>
          <Facts
            rows={[
              ['Roles', session.roles.length ? <span key="r" style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>{session.roles.map((r) => <Badge key={r} tone="info">{r}</Badge>)}</span> : 'none'],
              ['Compartments', session.compartments.join(', ') || 'none'],
              ['Purpose', session.purpose],
              ['Session ends', new Date(session.expiresAt * 1000).toLocaleString()],
            ]}
          />
        </Card>
      )}
      <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0 }}>What your roles allow</h2>
      <Note>Anything no rule allows is refused. Your clearance and purpose are checked as well, so a rule here does not show you records marked above your clearance.</Note>
      <div style={{ overflowX: 'auto' }}>
        <Table<PolicyRule>
          columns={[
            { header: 'Rule', key: 'name' },
            { header: 'Purpose', cell: (r) => (r.purpose === '*' ? 'any' : r.purpose), mono: true, width: 150 },
            { header: 'Effect', cell: (r) => <Badge tone={r.effect === 'deny' ? 'danger' : 'secure'}>{r.effect === 'deny' ? 'REFUSES' : 'ALLOWS'}</Badge>, width: 110 },
          ]}
          rows={rules}
          style={{ minWidth: 560 }}
        />
        <ReadState state={policies} count={rules.length} what="the policy" empty="No rule names your roles, so you may do nothing here. An administrator can change that." />
      </div>
      <Note>Administrators enrol, remove and reset users with <code>mg-admin</code>. Who else may sign in is not shown in the browser.</Note>
    </LivePage>
  );
}
