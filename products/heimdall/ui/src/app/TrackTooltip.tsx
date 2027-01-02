import * as React from 'react';
import type { HeimdallPictureTrack } from '@midgard/sdk';
import { CONNECTED } from './connected';
import { isLow, motion, percent } from './facts';

/* The track tooltip, shared by the 2D reference layout and the 3D globe so both show
 * the same rows. Each view places it; this only draws it. [FR-H-1] */

export const CAPABILITY: Record<string, string> = {
  AIRCRAFT: 'IFF · ADS-B · RADAR',
  VESSEL: 'AIS · RADAR',
  'GROUND UNIT': 'OBSERVER NET',
  UNKNOWN: 'RADAR ONLY · UNCORROBORATED',
};

/** Range from the demonstration's site, from the reference layout's x/y. */
export function rangeNm(t: Pick<HeimdallPictureTrack, 'x' | 'y'>): number {
  return Math.round(Math.hypot(t.x - 50, t.y - 50) * 1.3);
}

/** " · 221°" after a track's name; nothing for a point without a heading (the user's
 *  own layers' points). */
export function headingLabel(t: Pick<HeimdallPictureTrack, 'hdg'>): string {
  return Number.isFinite(t.hdg) ? ` · ${t.hdg}°` : '';
}

export function tooltipRows(t: HeimdallPictureTrack): [string, string][] {
  if (t.origin) {
    // A point of the user's own layers: what and where, and that it is not a signed track.
    return [
      ['KIND', t.cls],
      ['POS', `${t.lat?.toFixed(3)}, ${t.lon?.toFixed(3)}`],
      ...(t.observedAt !== undefined ? [['SEEN', new Date(t.observedAt * 1000).toISOString().slice(0, 16).replace('T', ' ') + ' UTC'] as [string, string]] : []),
      ['SOURCE', t.origin === 'objects' ? 'IMPORTED · NOT LIVE' : 'UNVERIFIED FEED'],
    ];
  }
  const quality: [string, string] = [
    'TRACK',
    [CONNECTED && t.track === 'stable' ? '' : t.track.toUpperCase(), `${t.feeds} FEED${t.feeds === 1 ? '' : 'S'}`].filter(Boolean).join(' · '),
  ];
  if (CONNECTED) {
    // Only what the feeds said: no site to range from, and no capability list. [AC-M-4]
    const moving = motion(t);
    return [
      ...(moving ? [['MOTION', moving] as [string, string]] : []),
      ...(t.lat !== undefined && t.lon !== undefined ? [['POS', `${t.lat.toFixed(3)}, ${t.lon.toFixed(3)}`] as [string, string]] : []),
      quality,
    ];
  }
  return [
    ['HDG / SPD', motion({ ...t, alt: '' }, ' KT')],
    ['ALT', t.alt],
    ['RNG', rangeNm(t) + ' NM FROM SITE'],
    ['CAP', CAPABILITY[t.cls] ?? '—'],
    quality,
  ];
}

export function TrackTooltip({ track: t, selected, style }: { track: HeimdallPictureTrack; selected: boolean; style?: React.CSSProperties }) {
  return (
    <div
      role="tooltip"
      style={{
        position: 'absolute', zIndex: 5, pointerEvents: 'none', minWidth: 200,
        background: 'var(--surface-card)', border: '1px solid ' + (t.track === 'anomalous' ? 'var(--warn)' : 'var(--border-strong)'),
        borderRadius: 'var(--radius-sm)', padding: '9px 11px', boxShadow: 'var(--shadow-md)',
        ...style,
      }}
    >
      <div style={{ display: 'flex', gap: 8, alignItems: 'baseline', marginBottom: 6 }}>
        <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, fontWeight: 600, color: 'var(--text-heading)' }}>{t.id}</span>
        <span style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.1em', color: 'var(--text-faint)' }}>{t.cls}</span>
        <span style={{ marginLeft: 'auto', fontFamily: 'var(--font-mono)', fontSize: 10, color: t.conf === undefined ? 'var(--text-faint)' : isLow(t.conf * 100) ? 'var(--warn)' : 'var(--secure)' }}>{t.conf === undefined ? '' : percent(t.conf * 100)}</span>
      </div>
      {tooltipRows(t).map(([k, v]) => (
        <div key={k} style={{ display: 'flex', gap: 10, padding: '2px 0', fontFamily: 'var(--font-mono)', fontSize: 9 }}>
          <span style={{ color: 'var(--text-faint)', width: 62, flex: 'none', letterSpacing: '0.08em' }}>{k}</span>
          <span style={{ color: 'var(--text-body)' }}>{v}</span>
        </div>
      ))}
      {selected && <div style={{ marginTop: 5, fontFamily: 'var(--font-mono)', fontSize: 8, letterSpacing: '0.14em', color: 'var(--accent-hover)' }}>FOCUSED · DETAILS IN INSPECTOR →</div>}
    </div>
  );
}
