import * as React from 'react';
import { useNavigate } from 'react-router'; // v7, one router package [AC-P4.2]
import {
  Button,
  Card,
  Icon,
  MarkingChip,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  StatusPill,
  Table,
  Tag,
} from '@midgard/design-system';
import { ReadState, useAsync, useRefresh } from '@midgard/ui-shared';
import type { HeimdallCatalogueEntity, HeimdallGateway, HeimdallPictureView } from '@midgard/sdk';
import { CONNECTED } from '../app/connected';
import { ConsolePage } from '../app/ConsolePage';
import { ConsoleSearch } from '../app/ConsoleToolbar';
import { isLow, meanConfidence, percent } from '../app/facts';

const REFRESH_MS = 15_000;

function Conf({ v }: { v?: number }) {
  if (v === undefined) return <span style={{ color: 'var(--text-faint)' }}>—</span>;
  return (
    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
      <span style={{ width: 60, height: 5, background: 'var(--surface-inset)', borderRadius: 3, overflow: 'hidden', display: 'inline-block' }}>
        <span style={{ display: 'block', height: '100%', width: v + '%', background: v < 70 ? 'var(--warn)' : 'var(--secure)', borderRadius: 3 }} />
      </span>
      <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)' }}>{v}%</span>
    </span>
  );
}

const CLASS_FILTER: Record<string, string> = { air: 'AIRCRAFT', maritime: 'VESSEL', ground: 'GROUND UNIT' };
const FILTERS = ['all', 'air', 'maritime', 'ground', 'anomalous', 'low confidence'];

export function EntitiesScreen() {
  const state = useAsync<HeimdallPictureView, HeimdallGateway>((c) => c.getPicture(), []);
  useRefresh(state.reload, CONNECTED ? REFRESH_MS : null);
  const all: HeimdallCatalogueEntity[] = state.data?.entities ?? [];
  const total = state.data?.total ?? all.length;
  const flagged = all.filter((x) => x.track === 'anomalous').length;
  const navigate = useNavigate();

  const [filter, setFilter] = React.useState('all');
  const [query, setQuery] = React.useState('');
  // By id: the list is read again while it is open.
  const [sel, setSel] = React.useState<string | null>(null);

  const wanted = query.trim().toLowerCase();
  const rows = all.filter((e) => {
    if (wanted && ![e.id, e.cls, ...(e.sources ?? [])].some((v) => v.toLowerCase().includes(wanted))) return false;
    if (filter === 'all') return true;
    if (filter === 'anomalous') return e.track === 'anomalous';
    if (filter === 'low confidence') return isLow(e.conf);
    return e.layer ? e.layer === filter : e.cls === CLASS_FILTER[filter];
  });
  const idx = Math.max(0, rows.findIndex((r) => r.id === sel));
  const e = rows[idx];

  const aside = e ? (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <Icon name="crosshair" size={17} color={e.track === 'anomalous' ? 'var(--warn)' : 'var(--accent)'} />
        <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1 }}>{e.id}</h2>
        <MarkingChip level={e.marking} compartment={e.compartment ?? undefined} />
      </div>
      <Card size="sm">
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 12 }}>
          <StatBlock value={percent(e.conf)} label="CLASSIFICATION CONF." size="sm" accent={isLow(e.conf)} />
          <StatBlock value={String(e.feeds)} label="CORROBORATING FEEDS" size="sm" />
        </div>
      </Card>
      <div>
        {([
          ['First seen', e.firstSeen],
          ['Last seen', e.lastSeen],
          ['Feeds', e.sources?.join(', ')],
          ['Classified by', e.classifiedBy?.source],
          ['Because', e.classifiedBy?.rationale],
        ] as [string, string | undefined][]).filter(([, v]) => v).map(([k, v]) => (
          <div key={k} style={{ display: 'flex', gap: 10, padding: '7px 0', borderBottom: '1px solid var(--divider)', fontSize: 'var(--fs-xs)' }}>
            <span style={{ fontFamily: 'var(--font-mono)', color: 'var(--text-faint)', width: 100, flex: 'none' }}>{k.toUpperCase()}</span>
            <span style={{ color: 'var(--text-body)', lineHeight: 1.5, overflowWrap: 'anywhere' }}>{v}</span>
          </div>
        ))}
      </div>
      {e.track === 'anomalous' && (
        <Card size="sm" style={{ borderColor: 'var(--warn)' }}>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.12em', color: 'var(--warn)', marginBottom: 6 }}>ANOMALOUS</div>
          <p style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-body)', lineHeight: 1.55 }}>This track is flagged. Ask for options on the operating picture.</p>
          <Button variant="primary" size="sm" style={{ marginTop: 10 }} iconRight={<Icon name="arrow-right" size={13} />} onClick={() => navigate('/')}>Open picture</Button>
        </Card>
      )}
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 'auto' }}>
        <ProvenanceTag id="FR-H-2" title="Track and classify entities over time against the object fabric" />
      </div>
    </>
  ) : null;

  return (
    <ConsolePage
      active="entities"
      context="PICTURE / ENTITY BROWSER"
      toolbar={<ConsoleSearch placeholder="Search entities…" value={query} onChange={setQuery} />}
      aside={aside}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 24, flexWrap: 'wrap' }}>
        <div>
          <SectionLabel number={2}>ENTITIES</SectionLabel>
          <h1 style={{ fontSize: 'var(--fs-h3)', marginTop: 6 }}>Entity browser</h1>
        </div>
        <div style={{ flex: 1 }} />
        <StatBlock value={state.data ? String(total) : '—'} label="TRACKED" size="sm" />
        <StatBlock value={meanConfidence(all.map((x) => x.conf))} label="MEAN CONFIDENCE" size="sm" />
        <StatBlock value={state.data ? String(flagged) : '—'} label="ANOMALOUS" size="sm" accent={flagged > 0} />
      </div>
      <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
        {FILTERS.map((t) => (
          <Tag key={t} active={filter === t} onClick={() => { setFilter(t); setSel(null); }}>{t}</Tag>
        ))}
      </div>
      <div style={{ overflowX: 'auto' }}>
        <Table<HeimdallCatalogueEntity>
          columns={[
            { header: 'Entity', cell: (r) => <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: r.track === 'anomalous' ? 'var(--warn)' : 'var(--accent-hover)' }}>{r.id}{r.track === 'anomalous' ? ' ⚠' : ''}</span>, width: 100 },
            { header: 'Class', key: 'cls', mono: true, width: 120 },
            { header: 'Confidence', cell: (r) => <Conf v={r.conf} />, width: 140 },
            { header: 'Feeds', key: 'feeds', mono: true, align: 'right', width: 60 },
            { header: 'First seen', key: 'firstSeen', mono: true, width: 90 },
            { header: 'Marking', cell: (r) => <MarkingChip level={r.marking} compartment={r.compartment ?? undefined} />, width: 150 },
            { header: 'State', cell: (r) => <StatusPill status={r.status} pulse={false} label={r.statusLabel} />, width: 120 },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.id ?? null)}
          style={{ minWidth: 780 }}
        />
        <ReadState
          state={state}
          count={rows.length}
          what="the entities"
          empty={all.length ? 'No entity matches.' : 'No entity is in the picture that you may see.'}
        />
        {total > all.length && <div role="status" style={{ padding: '12px 4px', fontSize: 'var(--fs-sm)', color: 'var(--warn)' }}>Only the first {all.length} of {total} are listed.</div>}
      </div>
    </ConsolePage>
  );
}
