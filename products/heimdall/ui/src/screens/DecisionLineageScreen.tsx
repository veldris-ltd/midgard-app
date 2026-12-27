/** How each decision came about, as the server recorded it. [AC-M-4] */
import * as React from 'react';
import {
  Badge,
  Icon,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  Table,
} from '@midgard/design-system';
import { ReadState, useAsync, useAuditStream, useRefresh } from '@midgard/ui-shared';
import type { AuditRecord, HeimdallDecision, HeimdallGateway } from '@midgard/sdk';
import { CONNECTED } from '../app/connected';
import { ConsolePage } from '../app/ConsolePage';

const REFRESH_MS = 15_000;

export function DecisionLineageScreen() {
  const state = useAsync<HeimdallDecision[], HeimdallGateway>((c) => c.listDecisions(), []);
  useRefresh(state.reload, CONNECTED ? REFRESH_MS : null);
  const audit = useAsync<AuditRecord[], HeimdallGateway>((c) => c.getAudit(8), []);
  const live = useAuditStream(audit.data ?? [], 40);

  const rows: HeimdallDecision[] = state.data ?? [];
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((r) => r.id === sel));
  const d = rows[idx];

  const aside = d ? (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <Icon name="scroll-text" size={17} color="var(--accent)" />
        <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1 }}>#{d.id}</h2>
      </div>
      <div>
        {([
          ['Action', d.action],
          ['Decided by', d.authoriser],
          ['Evidence', d.basis],
          ['Outcome', d.outcome],
          ['When', d.when === '—' ? '' : d.when],
          ['Record', d.signature],
        ] as [string, string][]).filter(([, v]) => v).map(([k, v]) => (
          <div key={k} style={{ display: 'flex', gap: 10, padding: '7px 0', borderBottom: '1px solid var(--divider)', fontSize: 'var(--fs-xs)' }}>
            <span style={{ fontFamily: 'var(--font-mono)', color: 'var(--text-faint)', width: 100, flex: 'none' }}>{k.toUpperCase()}</span>
            <span style={{ color: 'var(--text-body)', lineHeight: 1.5, overflowWrap: 'anywhere' }}>{v}</span>
          </div>
        ))}
      </div>
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 'auto' }}>
        <ProvenanceTag id="FR-H-5" title="Full audit lineage on decision workflows" />
        <ProvenanceTag id="NFR-SEC-2" title="Full audit lineage enforced at the data and object layer" />
      </div>
    </>
  ) : null;

  return (
    <ConsolePage
      active="lineage"
      context="DECIDE / DECISION LINEAGE"
      asideWidth={360}
      aside={aside}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 24, flexWrap: 'wrap' }}>
        <div>
          <SectionLabel number={5}>LINEAGE</SectionLabel>
          <h1 style={{ fontSize: 'var(--fs-h3)', marginTop: 6 }}>Decision lineage</h1>
        </div>
        <div style={{ flex: 1 }} />
        <StatBlock value={state.data ? String(rows.length) : '—'} label="DECISIONS" size="sm" />
      </div>
      <div style={{ overflowX: 'auto' }}>
        <Table<HeimdallDecision>
          columns={[
            { header: 'Decision', cell: (r) => <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--accent-hover)' }}>#{r.id}</span>, width: 90 },
            { header: 'Action', key: 'action' },
            { header: 'Decided by', key: 'authoriser', mono: true, width: 110 },
            { header: 'Basis', key: 'basis', mono: true, width: 150 },
            { header: 'Outcome', key: 'outcome', width: 170 },
            { header: 'Signature', cell: (r) => <Badge tone="secure">{r.signature}</Badge>, width: 100 },
            ...(rows.some((r) => r.when !== '—') ? [{ header: 'When', key: 'when' as const, mono: true, width: 100 }] : []),
          ]}
          rows={rows}
          selectedIndex={idx}
          onRowClick={(i) => setSel(rows[i]?.id ?? null)}
          style={{ minWidth: 820 }}
        />
        <ReadState state={state} count={rows.length} what="the decisions" empty="No action has been decided yet." />
      </div>

      <div>
        <SectionLabel number={6} muted>AUDIT LEDGER · LIVE</SectionLabel>
        <div style={{ overflowX: 'auto', marginTop: 8 }}>
          <Table<AuditRecord>
            compact
            columns={[
              { header: 'Who', key: 'actor', mono: true },
              { header: 'Action', key: 'action' },
              { header: 'Resource', key: 'resource', mono: true },
              { header: 'Signature', cell: (r) => <Badge tone="secure">{r.pqSignature}</Badge>, width: 110 },
              { header: 'TS', key: 'ts', mono: true, width: 90 },
            ]}
            rows={live}
            style={{ minWidth: 660 }}
          />
          <ReadState state={audit} count={live.length} what="the audit ledger" empty="No entry you may read." />
        </div>
      </div>

    </ConsolePage>
  );
}
