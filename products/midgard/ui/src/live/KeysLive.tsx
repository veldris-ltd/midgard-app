import { Card, Icon } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, span } from '@midgard/ui-shared';
import { LivePage, Note, Pill, useServerRead } from './LivePage';
import { certificateState } from './facts';

const SIGNS: Record<string, string> = { sessions: 'Sessions', 'audit ledger': 'Audit ledger' };

/* Keys & crypto: the public halves of the keys the gateway signs with, and how long its
 * certificate lasts. Where the private halves are kept, and other services' keys, the
 * gateway does not say. [NFR-PQ-3] [AC-M-4] */
export function KeysLive() {
  const state = useServerRead('server');
  const view = state.data;
  const cert = view?.certificate;

  return (
    <LivePage active="kms" context="ENCLOSURE / KEYS & CRYPTO">
      <LiveHead title="Keys & crypto" state={state} />
      <Note>What the gateway signs is checked under these public keys. Compare a fingerprint with the one you were given for this server: a different one means a different key.</Note>
      {view?.keys.map((k) => (
        <Card key={k.signs}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, marginBottom: 8 }}>
            <Icon name="key" size={16} color="var(--accent)" />
            <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0 }}>{SIGNS[k.signs] ?? k.signs}</h2>
          </div>
          <Facts rows={[['Algorithm', k.alg], ['Fingerprint', <span key="f" style={{ userSelect: 'all' }}>{k.fingerprint}</span>]]} />
        </Card>
      ))}
      <ReadState state={state} count={view?.keys.length ?? 0} what="the keys" empty="The server named no key." />
      {view && (
        <Card>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap', marginBottom: 8 }}>
            <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0, flex: 1 }}>Mesh certificate</h2>
            {cert && <Pill said={certificateState(cert, view.now)} />}
          </div>
          {cert ? (
            <>
              <Facts
                rows={[
                  ['Issued to', cert.service],
                  ['Serial', String(cert.serial)],
                  ['Valid from', new Date(cert.from * 1000).toLocaleString()],
                  ['Ends', new Date(cert.until * 1000).toLocaleString()],
                  ['Time left', view.now < cert.until ? span(cert.until - view.now) : 'none'],
                ]}
              />
              <div style={{ marginTop: 10 }}>
                <Note>This is the gateway&rsquo;s own certificate, the one it had when it started. The other services each have one, and all must be renewed before they end. Renewing is an operator&rsquo;s task, with <code>mg-admin mesh renew</code>.</Note>
              </div>
            </>
          ) : (
            <Note>This gateway has no certificate: it is not connected to other services.</Note>
          )}
        </Card>
      )}
    </LivePage>
  );
}
