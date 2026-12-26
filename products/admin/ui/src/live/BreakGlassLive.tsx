import * as React from 'react';
import { Badge, Button, Card, SectionLabel, Table } from '@midgard/design-system';
import { AccountMenu, ModeToggle, useAsync, type NavConfig } from '@midgard/ui-shared';
import {
  GatewayError,
  type AdminLiveGateway,
  type BreakGlassAlert,
  type BreakGlassView,
  type BreakGlassWindow,
} from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';

/* Admin · Break-glass, read from the enclosure (`VITE_GATEWAY=http`): what waits for an
 * officer, the windows, and the alerts. Nothing here is a fixture, and nothing here
 * changes anything: each change needs an administrator's passkey, so the screen names
 * the mg-admin command instead of offering a button. [RF-AD-2] [RF-CA-11] [FR-AD-8] */

const REFRESH_MS = 15_000;

/** The one screen this console has, with the alerts nobody has acknowledged. */
const nav = (unseen: number): NavConfig => ({
  banner: { level: 'confidential', text: 'CONFIDENTIAL · ADMINISTRATION' },
  seals: [],
  sections: [{ title: 'EMERGENCY', items: [
    { id: 'breakglass', label: 'Break-glass', icon: 'alert-triangle', href: '/breakglass', badge: unseen > 0 ? String(unseen) : undefined },
  ] }],
});

const when = (unix: number) => new Date(unix * 1000).toLocaleString();

const STATE: Record<BreakGlassWindow['state'], { tone: 'danger' | 'warn' | 'neutral'; label: string }> = {
  open: { tone: 'danger', label: 'OPEN' },
  'review-due': { tone: 'warn', label: 'REVIEW DUE' },
  reviewed: { tone: 'neutral', label: 'REVIEWED' },
};

const KIND: Record<BreakGlassAlert['kind'], string> = {
  opened: 'Window opened',
  'ended-unreviewed': 'Window ended, review due',
  reviewed: 'Window reviewed',
};

function Command({ children }: { children: string }) {
  return <code style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', overflowWrap: 'anywhere' }}>{children}</code>;
}

function Note({ children }: { children: React.ReactNode }) {
  return <p style={{ margin: 0, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6, maxWidth: 720 }}>{children}</p>;
}

function Failure({ error }: { error: Error }) {
  const denied = error instanceof GatewayError && error.status === 403;
  return (
    <Card size="sm">
      <div role="alert">
        <Note>
          {denied
            ? 'You may not read break-glass alerts. The enclosure’s policy gives that to the security-officer and auditor roles (ReadAlerts on breakglass-alerts). This refusal was recorded.'
            : `Break-glass could not be read: ${error.message}`}
        </Note>
      </div>
    </Card>
  );
}

function WindowCard({ w }: { w: BreakGlassWindow }) {
  const facts: Array<readonly [string, string]> = [
    ['Holder', w.holder],
    ['Opened by', w.approvedBy],
    ['Unlocks', `${w.capability} over ${w.scope}`],
    ['Opened', when(w.openedAt)],
    [w.state === 'open' ? 'Ends' : 'Ended', when(w.endsAt)],
    ['Reason', w.justification],
  ];
  if (w.reviewedBy) facts.push(['Review', `${w.reviewedBy}: ${w.reviewNote ?? ''}`]);
  return (
    <Card size="sm">
      <div style={{ display: 'flex', gap: 10, alignItems: 'center', flexWrap: 'wrap' }}>
        <Badge tone={STATE[w.state].tone}>{STATE[w.state].label}</Badge>
        <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--text-heading)' }}>{w.id}</span>
      </div>
      <dl style={{ margin: '8px 0 0' }}>
        {facts.map(([k, v]) => (
          <div key={k} style={{ display: 'flex', gap: 10, padding: '5px 0', borderBottom: '1px solid var(--divider)', fontSize: 'var(--fs-sm)' }}>
            <dt style={{ color: 'var(--text-faint)', width: 90, flex: 'none' }}>{k}</dt>
            <dd style={{ margin: 0, color: 'var(--text-heading)', overflowWrap: 'anywhere', minWidth: 0 }}>{v}</dd>
          </div>
        ))}
      </dl>
      {w.state === 'review-due' && (
        <div style={{ marginTop: 8 }}>
          <Note>
            A security officer or auditor other than {w.holder} must review it before {w.holder} can open another:{' '}
            <Command>{`mg-admin break-glass review --id ${w.id} --note "…"`}</Command>
          </Note>
        </div>
      )}
    </Card>
  );
}

export function BreakGlassLive() {
  const { data, loading, error, reload } = useAsync<BreakGlassView, AdminLiveGateway>((g) => g.getBreakGlassView(), []);
  const [readAt, setReadAt] = React.useState<Date | null>(null);
  React.useEffect(() => {
    if (data) setReadAt(new Date());
  }, [data]);
  React.useEffect(() => {
    const t = setInterval(reload, REFRESH_MS);
    return () => clearInterval(t);
  }, [reload]);

  // Shown only while it is known to be true: a refusal takes the data away.
  const denied = error instanceof GatewayError && error.status === 403;
  const view = denied ? null : data;
  const windows = view?.windows ?? [];
  const current = [...windows.filter((w) => w.state === 'review-due'), ...windows.filter((w) => w.state === 'open')];
  const reviewed = windows.filter((w) => w.state === 'reviewed');
  const unseen = (view?.alerts ?? []).filter((a) => !a.acknowledgedBy).length;

  const aside = (
    <>
      <SectionLabel number={2} muted>HOW IT WORKS</SectionLabel>
      <Note>A window lets one administrator request new users, and the security officer who opened it approve them. It unlocks nothing else.</Note>
      <Note>It ends on time, even if the gateway restarts. Every action taken in it names it in the audit ledger.</Note>
      <Note>Asking for, opening, closing and reviewing a window, and acknowledging an alert, need an administrator’s passkey, so they are done with mg-admin, not here.</Note>
    </>
  );

  return (
    <ConsolePage
      nav={nav(unseen)}
      active="breakglass"
      context="ADMIN / BREAK-GLASS"
      asideWidth={320}
      toolbar={
        <>
          {view && <Badge tone={unseen > 0 ? 'warn' : 'secure'}>{unseen} NOT ACKNOWLEDGED</Badge>}
          <ModeToggle />
          <AccountMenu />
        </>
      }
      aside={aside}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: '12px 24px', flexWrap: 'wrap' }}>
        <div>
          <SectionLabel number={1}>EMERGENCY</SectionLabel>
          <h1 style={{ fontSize: 'var(--fs-h3)', marginTop: 6 }}>Break-glass</h1>
        </div>
        <div style={{ flex: 1 }} />
        {readAt && (
          <span style={{ fontSize: 'var(--fs-xs)', color: error ? 'var(--warn)' : 'var(--text-faint)' }}>
            {error ? 'Out of date. Last read' : 'Read'} {readAt.toLocaleTimeString()}
          </span>
        )}
        <Button variant="ghost" size="sm" onClick={reload} disabled={loading}>Refresh</Button>
      </div>

      {error && <Failure error={error} />}
      {!view && loading && <p role="status" style={{ color: 'var(--text-faint)' }}>Reading break-glass…</p>}

      {view && (
        <>
          {view.pending.map((p) => (
            <Card key={p.id} size="sm">
              <div style={{ display: 'flex', gap: 10, alignItems: 'center', flexWrap: 'wrap', marginBottom: 8 }}>
                <Badge tone="info">WAITING FOR AN OFFICER</Badge>
                <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)' }}>{p.id}</span>
              </div>
              <Note>
                {p.holder} asked for {p.minutes} minutes at {when(p.requestedAt)}: “{p.justification}”. It lapses 15 minutes after that.{' '}
                <Command>{`mg-admin break-glass approve --id ${p.id} --holder ${p.holder}`}</Command>
              </Note>
            </Card>
          ))}
          {current.map((w) => <WindowCard key={w.id} w={w} />)}
          {current.length === 0 && view.pending.length === 0 && (
            <Card size="sm"><Note>No window is open, waiting or due a review.</Note></Card>
          )}

          <h2 style={{ fontSize: 'var(--fs-md)', margin: '8px 0 0' }}>Alerts</h2>
          {view.alerts.length === 0 ? (
            <Card size="sm"><Note>No break-glass alert has been raised.</Note></Card>
          ) : (
            <Table<BreakGlassAlert>
              compact
              style={{ overflowX: 'auto', flex: 'none' }}
              columns={[
                { header: 'Alert', key: 'id', mono: true },
                { header: 'Time', cell: (a) => when(a.at) },
                { header: 'What', cell: (a) => KIND[a.kind] },
                { header: 'Requester', key: 'holder' },
                { header: 'Window', key: 'window', mono: true },
                {
                  header: 'Acknowledged',
                  cell: (a) => (a.acknowledgedBy ? `${a.acknowledgedBy}, ${when(a.acknowledgedAt ?? 0)}` : <Badge tone="warn">NOT YET</Badge>),
                },
              ]}
              rows={view.alerts}
            />
          )}
          {unseen > 0 && <Note>Acknowledge one with <Command>{'mg-admin break-glass acknowledge --id <alert>'}</Command>. It stays in the list.</Note>}

          {reviewed.length > 0 && <h2 style={{ fontSize: 'var(--fs-md)', margin: '8px 0 0' }}>Reviewed windows</h2>}
          {reviewed.map((w) => <WindowCard key={w.id} w={w} />)}
        </>
      )}
    </ConsolePage>
  );
}
