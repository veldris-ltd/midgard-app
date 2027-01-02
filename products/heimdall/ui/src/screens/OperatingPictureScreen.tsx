import type { HeimdallActionType, HeimdallControls } from '@midgard/sdk';
import { ActionParams, paramsReady } from './ActionParams';
import * as React from 'react';
import {
  Badge,
  Button,
  Card,
  Icon,
  MarkingChip,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  Switch,
} from '@midgard/design-system';
import { ReadState, useAsync, useGateway, useRefresh } from '@midgard/ui-shared';
import type {
  HeimdallGateway,
  HeimdallOptionsAnswer,
  HeimdallPictureLayerId,
  HeimdallPictureView,
  HeimdallPictureTrack,
} from '@midgard/sdk';
import { CONNECTED } from '../app/connected';
import { ConsolePage } from '../app/ConsolePage';
import { isLow, motion, percent } from '../app/facts';
import { fitPlane, graticule, place } from '../app/plane';
import { TrackTooltip, headingLabel, rangeNm } from '../app/TrackTooltip';
import { ViewSwitch, usePictureView } from '../app/ViewSwitch';
import '../app/picture.css';

/* The 3D globe, with three.js and the bundled outlines, is its own chunk, fetched
 * from the console's own files only when 3D is opened. [FR-H-1] */
/** How often the picture is read again: from the enclosure as it changes, and in the
 *  Windows client for the user's own layers. The demonstration does not change. */
const REFRESH_MS = CONNECTED ? 15_000 : import.meta.env.VITE_GATEWAY === 'core' ? 10_000 : null;

/** A point of the user's own layers: what it is and where, never a track's confidence or
 *  options. File and feed points are UNVERIFIED FEED; imported objects are IMPORTED. */
function UserPointPanel({ track: t }: { track: HeimdallPictureTrack }) {
  const unverified = t.origin !== 'objects';
  return (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
        <Icon name="crosshair" size={17} color="var(--text-muted)" />
        <h2 style={{ fontSize: 'var(--fs-h4)', minWidth: 0 }}>{t.id}</h2>
        <Badge tone={unverified ? 'warn' : 'neutral'}>{unverified ? 'UNVERIFIED FEED' : 'IMPORTED'}</Badge>
      </div>
      <Card size="sm">
        <div style={{ display: 'grid', gap: 6, fontSize: 'var(--fs-sm)' }}>
          <span>{t.cls}</span>
          <span style={{ fontFamily: 'var(--font-mono)' }}>
            {t.lat?.toFixed(4)}, {t.lon?.toFixed(4)}
          </span>
          {t.observedAt !== undefined && <span>Observed {new Date(t.observedAt * 1000).toISOString().replace('T', ' ').slice(0, 19)} UTC</span>}
          <span style={{ color: 'var(--text-muted)' }}>
            {unverified
              ? 'Not signed by a certified mesh identity: shown apart, never fused into signed tracks.'
              : 'From your imported files: not live, and not a signed track.'}
          </span>
        </div>
      </Card>
    </>
  );
}

const GlobeView = React.lazy(() => import('../globe/GlobeView'));
/* The 2D geographic map, likewise its own chunk, and only in a build with map tiles
 * (`VITE_HEIMDALL_TILE_SOURCE` mirror or public). [FR-H-1] [NFR-PRV-1] */
const MapView = __HEIMDALL_TILES__ ? React.lazy(() => import('../map/MapView')) : null;

/** If the globe's chunk cannot load, say so; the 2D view is unaffected. */
class GlobeBoundary extends React.Component<{ children: React.ReactNode; what?: string }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <div role="status" style={{ position: 'absolute', inset: 0, display: 'flex', alignItems: 'center', justifyContent: 'center', fontFamily: 'var(--font-mono)', fontSize: 12, letterSpacing: '0.14em', color: 'var(--warn)' }}>
        {this.props.what ?? '3D VIEW'} UNAVAILABLE · RELOAD TO RETRY · THE 2D VIEW STILL WORKS
      </div>
    );
  }
}

type LayerState = Record<HeimdallPictureLayerId, boolean>;
/** What proposing an option did: the workflow it opened, or why it could not. */
type Proposal = { rank: number; id?: string; error?: string } | null;

/** The action types the demonstration offers. An enclosure says which it allows. */
const ACTION_TYPES: readonly HeimdallActionType[] = (CONNECTED ? [] : ['cue-sensor', 'dispatch-asset', 'annotate-track']).map((id) => ({
  id,
  mode: null,
  receiver: null,
  params: {},
}));

/** What each options status means to the operator. */
const ANSWER_NOTE: Record<HeimdallOptionsAnswer['status'], string> = {
  options: '',
  'insufficient-evidence': 'NO OPTION · THE PICTURE DOES NOT SUPPORT ONE',
  rejected: 'REFUSED · AN OPTION WAS NOT GROUNDED IN THE PICTURE',
  unavailable: 'DECISION SUPPORT UNAVAILABLE · THE PICTURE IS UNAFFECTED',
};

export function OperatingPictureScreen() {
  const gateway = useGateway<HeimdallGateway>();
  const state = useAsync<HeimdallPictureView, HeimdallGateway>((c) => c.getPicture(), []);
  const { data: picture } = state;
  useRefresh(state.reload, REFRESH_MS);

  const layerDefs = picture?.layers ?? [];
  const tracks: HeimdallPictureTrack[] = React.useMemo(() => picture?.tracks ?? [], [picture]);

  const [layers, setLayers] = React.useState<LayerState | null>(null);
  const [sel, setSel] = React.useState('');
  const [chosen, setChosen] = React.useState(1);
  const [hover, setHover] = React.useState<string | null>(null);
  const [answer, setAnswer] = React.useState<{ track: string; answer: HeimdallOptionsAnswer } | null>(null);
  const { data: controls } = useAsync<HeimdallControls, HeimdallGateway>((c) => c.getControls(), []);
  const actionTypes = controls?.actionTypes.length ? controls.actionTypes : ACTION_TYPES;
  const [actionId, setActionId] = React.useState('');
  const action = actionTypes.find((t) => t.id === actionId) ?? actionTypes[0];
  // Each option and type is proposed with values of its own: changing either clears them.
  const [params, setParams] = React.useState<Record<string, string>>({});
  const [proposal, setProposal] = React.useState<Proposal>(null);
  const [busy, setBusy] = React.useState(false);
  const [view, setView] = usePictureView();

  // Seed the toggle state once the picture's layers resolve.
  React.useEffect(() => {
    if (layerDefs.length && !layers) {
      setLayers(layerDefs.reduce((acc, l) => ({ ...acc, [l.id]: l.active }), {} as LayerState));
    }
  }, [layerDefs, layers]);

  // Stable while the switches are unchanged, so the globe re-places tracks only when one moves.
  const layerOn = React.useCallback((id: HeimdallPictureLayerId) => layers?.[id] !== false, [layers]);
  const select = React.useCallback((id: string) => { setSel(id); setProposal(null); setParams({}); }, []);
  const setLayer = (id: HeimdallPictureLayerId, v: boolean) => setLayers((l) => ({ ...(l ?? ({} as LayerState)), [id]: v }));

  // One is in focus from the start: the first flagged as anomalous, or the first. It is
  // chosen once, so a later read of the picture does not move the focus.
  const first = (tracks.find((t) => t.track === 'anomalous') ?? tracks[0])?.id;
  React.useEffect(() => { if (sel === '' && first !== undefined) setSel(first); }, [sel, first]);

  const e = tracks.find((t) => t.id === sel);
  // The 2D reference layout draws what falls on it; a user's point off it is on MAP and 3D.
  // Connected, there is no such layout: a map area fitted to the tracks stands in for it.
  const plane = React.useMemo(() => fitPlane(tracks), [tracks]);
  const grid = React.useMemo(() => graticule(plane), [plane]);
  const visible = tracks.flatMap((t) => {
    const at = CONNECTED ? place(plane, t) : { x: t.x, y: t.y };
    return layerOn(t.layer) && at && Number.isFinite(at.x) && Number.isFinite(at.y) ? [{ ...t, ...at }] : [];
  });
  const flagged = tracks.filter((t) => t.track === 'anomalous').length;
  const unplaced = CONNECTED ? tracks.filter((t) => place(plane, t) === null).length : 0;
  const total = picture?.total ?? tracks.length;
  // The options asked for on this track; before any is asked, the ones it carries.
  const asked = answer && e && answer.track === e.id ? answer.answer : null;
  const options = asked ? asked.options : (e?.options ?? []);
  const entity = picture?.entities.find((x) => x.id === e?.id);

  /** Ask decision support for options on the focused track. They are advisory, and
   *  built only from what the user may read. [RF-CA-10] */
  const ask = async () => {
    if (!e) return;
    setBusy(true);
    setProposal(null);
    try {
      const res = await gateway.requestOptions(`How should we handle ${e.id} (${e.cls})?`);
      setAnswer({ track: e.id, answer: res });
      setChosen(res.options[0]?.rank ?? 1);
    } catch (err) {
      setAnswer({ track: e.id, answer: { status: 'unavailable', id: '', options: [], reason: err instanceof Error ? err.message : String(err) } });
    } finally {
      setBusy(false);
    }
  };

  /** Propose the chosen option as an action; someone else decides it on Workflows.
   *  [RF-H-4] [NFR-AI-1] */
  const propose = async () => {
    if (!action) return;
    setBusy(true);
    try {
      const res = await gateway.proposeFromOption(asked?.id ?? 'opt-demo', chosen, action.id, params);
      setProposal({ rank: chosen, id: res.id });
    } catch (err) {
      setProposal({ rank: chosen, error: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const confidence = e?.conf === undefined ? undefined : e.conf * 100;
  const aside = e?.origin ? (
    <UserPointPanel track={e} />
  ) : e ? (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
        <Icon name="crosshair" size={17} color={e.track === 'anomalous' ? 'var(--warn)' : 'var(--accent)'} />
        <h2 style={{ fontSize: 'var(--fs-h4)', minWidth: 0 }}>{e.id}</h2>
        <Badge tone={e.track === 'anomalous' ? 'warn' : 'neutral'}>{e.cls}</Badge>
        {entity && (
          <span style={{ marginLeft: 'auto' }}>
            <MarkingChip level={entity.marking} compartment={entity.compartment ?? undefined} />
          </span>
        )}
      </div>
      <Card size="sm">
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 12 }}>
          <StatBlock value={percent(confidence)} label="CLASSIFICATION CONF." size="sm" accent={isLow(confidence)} />
          <StatBlock value={e.track === 'anomalous' ? 'ANOM' : CONNECTED ? entity?.statusLabel ?? '—' : 'STABLE'} label="TRACK STATE" size="sm" />
        </div>
      </Card>

      {e.notes && e.notes.length > 0 && (
        <section aria-label="Notes">
          <div className="mg-label" style={{ color: 'var(--text-faint)', marginBottom: 8 }}>NOTES</div>
          {e.notes.map((n, i) => (
            <p key={i} style={{ margin: '0 0 8px', fontSize: 'var(--fs-xs)', color: 'var(--text-body)', lineHeight: 1.5, overflowWrap: 'anywhere' }}>
              {n.text}{n.by && <span style={{ color: 'var(--text-faint)' }}> · {n.by}</span>}
            </p>
          ))}
        </section>
      )}

      <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
        <Button size="sm" variant="secondary" onClick={busy ? undefined : ask} disabled={busy}>
          {asked ? 'Ask again' : 'Ask for options'}
        </Button>
        {asked && asked.status !== 'options' && (
          <span role="status" style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.1em', color: 'var(--warn)' }}>
            {ANSWER_NOTE[asked.status]}
            {asked.reason ? ` · ${asked.reason}` : ''}
          </span>
        )}
      </div>

      {options.length > 0 && (
        <div>
          <SectionLabel number={5}>RANKED OPTIONS · ADVISORY</SectionLabel>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, marginTop: 10 }}>
            {options.map((o) => (
              <Card
                key={o.rank}
                size="sm"
                interactive
                onClick={() => { setChosen(o.rank); setProposal(null); setParams({}); }}
                style={{ borderColor: chosen === o.rank ? 'var(--accent)' : undefined }}
              >
                <div style={{ display: 'flex', gap: 9, alignItems: 'baseline' }}>
                  <span style={{ fontFamily: 'var(--font-display)', fontWeight: 800, fontSize: 15, color: chosen === o.rank ? 'var(--accent-hover)' : 'var(--text-faint)' }}>
                    {String(o.rank).padStart(2, '0')}
                  </span>
                  <div style={{ flex: 1 }}>
                    <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--grey-100)', fontWeight: 500 }}>{o.title}</div>
                    <div style={{ fontSize: 'var(--fs-xs)', color: 'var(--text-muted)', marginTop: 3, lineHeight: 1.5 }}>{o.why}</div>
                    <div style={{ display: 'flex', gap: 5, marginTop: 6, flexWrap: 'wrap' }}>
                      {o.cites.map((c, i) => (
                        <span key={i} style={{ fontFamily: 'var(--font-mono)', fontSize: 9, color: 'var(--accent-hover)', background: 'var(--surface-inset)', border: '1px solid var(--border)', borderRadius: 4, padding: '1px 6px' }}>{c}</span>
                      ))}
                    </div>
                  </div>
                </div>
              </Card>
            ))}
          </div>
        </div>
      )}

      {options.length > 0 && !action && (
        <p role="status" style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-muted)' }}>
          {controls ? 'No action type is set up on this server, so nothing can be proposed.' : 'The action types this server allows are not known yet.'}
        </p>
      )}

      {options.length > 0 && action && (
        <div style={{ padding: '12px 14px', background: 'var(--surface-inset)', border: '1px solid var(--warn)', borderRadius: 'var(--radius-md)', display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.1em', color: 'var(--warn)' }}>
            AI IS ADVISORY · A PROPOSAL IS DECIDED BY SOMEONE ELSE, ON WORKFLOWS
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <label style={{ fontSize: 'var(--fs-xs)', color: 'var(--text-muted)' }}>
              Action{' '}
              <select value={action.id} onChange={(ev) => { setActionId(ev.target.value); setParams({}); setProposal(null); }}>
                {actionTypes.map((t) => (
                  <option key={t.id} value={t.id}>{t.id}</option>
                ))}
              </select>
            </label>
          </div>
          <ActionParams specs={action.params} values={params} onChange={setParams} />
          <div>
            <Button size="sm" onClick={busy ? undefined : propose} disabled={busy || proposal?.id !== undefined || !paramsReady(action.params, params)}>
              {`Propose option ${String(chosen).padStart(2, '0')}`}
            </Button>
          </div>
          {proposal?.id && (
            <span role="status" style={{ fontFamily: 'var(--font-mono)', fontSize: 10, letterSpacing: '0.08em', color: 'var(--secure)' }}>
              PROPOSED · {proposal.id} · AWAITING ANOTHER PERSON&apos;S DECISION
            </span>
          )}
          {proposal?.error && (
            <span role="alert" style={{ fontSize: 'var(--fs-xs)', color: 'var(--danger)' }}>{proposal.error}</span>
          )}
        </div>
      )}

      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 'auto' }}>
        <ProvenanceTag id="FR-H-4" title="AI-assisted, explainable, cited ranked options, advisory" />
        <ProvenanceTag id="FR-H-5" title="Human-gated action workflows with full audit lineage" />
        <ProvenanceTag id="NFR-AI-1" title="Every agentic action traceable, reversible or human-gated" />
      </div>
    </>
  ) : null;

  const focus = e;
  const focusLines: string[] = !focus
    ? []
    : focus.origin
      ? [focus.cls, focus.origin === 'objects' ? 'IMPORTED · NOT LIVE' : 'UNVERIFIED FEED']
      : CONNECTED
        ? [motion(focus), `${focus.feeds} FEED${focus.feeds === 1 ? '' : 'S'}${focus.track === 'anomalous' ? ' · ANOMALOUS' : ''}`].filter(Boolean)
        : [motion(focus, ' KT'), `${rangeNm(focus)} NM · ${focus.feeds} FEEDS · ${focus.track.toUpperCase()}`];

  return (
    <ConsolePage
      active="cop"
      context={CONNECTED ? 'COMMON OPERATING PICTURE' : 'COMMON OPERATING PICTURE / SECTOR NORTH'}
      asideWidth={360}
      mainStyle={{ padding: 0, gap: 0, position: 'relative' }}
      toolbar={
        <ViewSwitch view={view} onChange={setView} />
      }
      navFooter={
        <div style={{ padding: '10px 10px 4px', display: 'flex', flexDirection: 'column', gap: 9 }}>
          <div className="mg-label" style={{ color: 'var(--text-faint)' }}>LAYERS</div>
          {layerDefs.map((l) => (
            <Switch key={l.id} checked={layerOn(l.id)} onChange={(v) => setLayer(l.id, v)} label={l.label} />
          ))}
        </div>
      }
      aside={aside}
    >
      {view === 'map' && MapView ? (
        <GlobeBoundary what="MAP VIEW">
          <React.Suspense
            fallback={<div role="status" style={{ position: 'absolute', inset: 0, display: 'flex', alignItems: 'center', justifyContent: 'center', fontFamily: 'var(--font-mono)', fontSize: 10, letterSpacing: '0.14em', color: 'var(--text-faint)' }}>LOADING MAP VIEW…</div>}
          >
            <MapView tracks={tracks} layerOn={layerOn} selectedId={sel} onSelect={select} />
          </React.Suspense>
        </GlobeBoundary>
      ) : view === '3d' ? (
        <GlobeBoundary>
          <React.Suspense
            fallback={<div role="status" style={{ position: 'absolute', inset: 0, display: 'flex', alignItems: 'center', justifyContent: 'center', fontFamily: 'var(--font-mono)', fontSize: 10, letterSpacing: '0.14em', color: 'var(--text-faint)' }}>LOADING 3D VIEW…</div>}
          >
            <GlobeView tracks={tracks} layerOn={layerOn} selectedId={sel} onSelect={select} />
          </React.Suspense>
        </GlobeBoundary>
      ) : (
      <>
      {!CONNECTED && <div className="mg-grid-bg" style={{ position: 'absolute', inset: 0, pointerEvents: 'none' }} />}
      <div style={{ position: 'absolute', inset: 0, background: 'radial-gradient(ellipse at 55% 45%, var(--accent-tint), transparent 60%)' }} />

      {CONNECTED && (
        <div aria-hidden="true" style={{ position: 'absolute', inset: 0, overflow: 'hidden', pointerEvents: 'none', fontFamily: 'var(--font-mono)', fontSize: 9, color: 'var(--text-faint)' }}>
          {grid.lat.map((l) => (
            <div key={l.label} style={{ position: 'absolute', left: 0, right: 0, top: `${l.at}%`, borderTop: '1px solid var(--divider)', paddingLeft: 14 }}>{l.label}</div>
          ))}
          {grid.lon.map((l) => (
            <div key={l.label} style={{ position: 'absolute', top: 0, bottom: 0, left: `${l.at}%`, borderLeft: '1px solid var(--divider)', paddingLeft: 5, paddingTop: 14 }}>{l.label}</div>
          ))}
        </div>
      )}

      {/* the demonstration site's range rings, scale and north arrow */}
      {!CONNECTED && <div style={{ position: 'absolute', inset: 0, overflow: 'hidden', pointerEvents: 'none' }}>
        {([[160, '20 NM'], [320, '40 NM'], [480, '60 NM']] as [number, string][]).map(([rr, lb], i) => (
          <React.Fragment key={i}>
            <div style={{ position: 'absolute', left: '50%', top: '50%', width: rr * 2, height: rr * 2, marginLeft: -rr, marginTop: -rr, border: '1px solid var(--divider)', borderRadius: '50%' }} />
            <span style={{ position: 'absolute', left: '50%', top: `calc(50% - ${rr}px)`, transform: 'translate(-50%, -50%)', fontFamily: 'var(--font-mono)', fontSize: 8, letterSpacing: '0.12em', color: 'var(--text-faint)', background: 'var(--bg-sunken)', padding: '0 5px' }}>{lb}</span>
          </React.Fragment>
        ))}
        <div style={{ position: 'absolute', top: 12, left: 14, display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, letterSpacing: '0.14em', color: 'var(--text-muted)' }}>N ↑</span>
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <span style={{ width: 80, height: 0, borderTop: '2px solid var(--text-faint)', position: 'relative' }}>
              <span style={{ position: 'absolute', left: 0, top: -4, width: 2, height: 6, background: 'var(--text-faint)' }} />
              <span style={{ position: 'absolute', right: 0, top: -4, width: 2, height: 6, background: 'var(--text-faint)' }} />
            </span>
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 8, letterSpacing: '0.12em', color: 'var(--text-faint)' }}>10 NM</span>
          </span>
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 8, letterSpacing: '0.12em', color: 'var(--text-faint)' }}>VECTOR · 1 MIN PROJECTION</span>
        </div>
      </div>}

      {!CONNECTED && layerOn('feeds') && (
        <>
          <div style={{ position: 'absolute', left: '12%', top: '8%', width: '55%', height: '62%', border: '1px dashed var(--accent-glow)', borderRadius: '50%', pointerEvents: 'none' }} />
          <span style={{ position: 'absolute', left: '39%', top: '8%', transform: 'translate(-50%, -50%)', fontFamily: 'var(--font-mono)', fontSize: 8, letterSpacing: '0.12em', color: 'var(--accent-hover)', background: 'var(--bg-sunken)', padding: '1px 6px', pointerEvents: 'none' }}>NORTH-2 · RADAR · 4 HZ · R 60 NM</span>
        </>
      )}

      {visible.map((en) => {
        const anomalous = en.track === 'anomalous';
        const selected = en.id === sel;
        // The user's own points in a neutral tone: never mistaken for signed tracks.
        const color = en.origin ? 'var(--text-muted)' : anomalous ? 'var(--warn)' : 'var(--accent)';
        const hdg = en.hdg !== undefined && Number.isFinite(en.hdg) ? en.hdg : null;
        const rad = ((hdg ?? 0) * Math.PI) / 180;
        const vlen = Math.min(46, 12 + (en.spd ?? 0) / 14);
        return (
          <button
            key={en.id}
            onClick={() => select(en.id)}
            onMouseEnter={() => setHover(en.id)}
            onMouseLeave={() => setHover(null)}
            onFocus={() => setHover(en.id)}
            onBlur={() => setHover(null)}
            // The visible label first, as it reads on screen, then the class. [FR-H-1]
            aria-label={`${en.id}${anomalous ? ' ⚠' : ''}${headingLabel(en)} · ${en.cls}${anomalous ? ' · anomalous' : ''}`}
            style={{ all: 'unset', position: 'absolute', left: en.x + '%', top: en.y + '%', transform: 'translate(-50%,-50%)', display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 5, cursor: 'pointer' }}
          >
            <span style={{ position: 'relative', width: 14, height: 14 }}>
              {!CONNECTED && [1, 2, 3].map((k) => (
                <span
                  key={k}
                  style={{
                    position: 'absolute', left: '50%', top: '50%', width: 4 - k * 0.7, height: 4 - k * 0.7, borderRadius: '50%',
                    background: color, opacity: 0.45 - k * 0.11,
                    transform: `translate(-50%,-50%) translate(${-Math.sin(rad) * k * 10}px, ${Math.cos(rad) * k * 10}px)`,
                  }}
                />
              ))}
              <span
                style={{
                  position: 'absolute', left: '50%', bottom: '50%', width: 2, height: vlen,
                  background: `linear-gradient(to top, ${color}, transparent)`,
                  transformOrigin: 'bottom center', transform: `translateX(-50%) rotate(${hdg ?? 0}deg)`,
                  opacity: hdg === null ? 0 : 0.9, pointerEvents: 'none',
                }}
              />
              <span
                style={{
                  position: 'absolute', inset: 0, borderRadius: en.layer === 'maritime' ? 2 : '50%',
                  background: color,
                  boxShadow: selected ? `0 0 0 5px ${anomalous ? 'var(--warn-tint)' : 'var(--accent-tint)'}, 0 0 18px -2px ${anomalous ? 'var(--warn)' : 'var(--accent-glow)'}` : 'none',
                  outline: selected ? `1px solid ${color}` : 'none', outlineOffset: 3,
                }}
              />
            </span>
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.08em', color: selected ? 'var(--grey-100)' : 'var(--text-faint)', whiteSpace: 'nowrap' }}>
              {en.id}{anomalous ? ' ⚠' : ''}{headingLabel(en)}
            </span>
          </button>
        );
      })}

      {(() => {
        const t = visible.find((x) => x.id === hover);
        if (!t) return null;
        const flipY = t.y < 36;
        return (
          <TrackTooltip
            track={t}
            selected={t.id === sel}
            style={{ left: `clamp(110px, ${t.x}%, calc(100% - 110px))`, top: t.y + '%', transform: `translate(-50%, ${flipY ? '30px' : 'calc(-100% - 26px)'})` }}
          />
        );
      })()}

      {focus && (
        <div style={{ position: 'absolute', top: 12, right: 14, pointerEvents: 'none', textAlign: 'right', fontFamily: 'var(--font-mono)', display: 'flex', flexDirection: 'column', gap: 3 }}>
          <span style={{ fontSize: 8, letterSpacing: '0.14em', color: 'var(--accent-hover)' }}>FOCUS · {focus.id}</span>
          {focusLines.map((l) => <span key={l} style={{ fontSize: 9, color: 'var(--text-muted)' }}>{l}</span>)}
        </div>
      )}
      </>
      )}

      <div style={{ position: 'absolute', left: 12, right: 12, bottom: 10, display: 'flex', alignItems: 'flex-end', gap: '8px 18px', flexWrap: 'wrap', zIndex: 4, background: 'color-mix(in srgb, var(--bg-sunken) 80%, transparent)', backdropFilter: 'var(--blur-panel)', WebkitBackdropFilter: 'var(--blur-panel)', border: '1px solid var(--divider)', borderRadius: 'var(--radius-sm)', padding: '8px 12px', width: 'fit-content', maxWidth: 'calc(100% - 24px)' }}>
        <StatBlock value={picture ? String(total) : '—'} label="TRACKED ENTITIES" size="sm" />
        <StatBlock value={picture ? String(flagged) : '—'} label="ANOMALIES" size="sm" accent={flagged > 0} />
        {unplaced > 0 && <StatBlock value={String(unplaced)} label="WITH NO POSITION" size="sm" />}
        {total > tracks.length && (
          <span role="status" style={{ fontSize: 'var(--fs-xs)', color: 'var(--warn)' }}>Only the first {tracks.length} are drawn.</span>
        )}
        <ReadState
          state={state}
          count={tracks.length}
          what="the picture"
          empty="Nothing is in the picture that you may see. It fills as registered feeds send signed observations."
        />
        {!CONNECTED && <span style={{ marginLeft: 'auto', fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.14em', color: 'var(--text-faint)', whiteSpace: 'nowrap' }}>{view !== '2d' ? 'SYNTHETIC PICTURE · REFERENCE LAYOUT · NOT REAL POSITIONS' : 'SYNTHETIC PICTURE · REFERENCE LAYOUT ONLY'}</span>}
      </div>
    </ConsolePage>
  );
}
