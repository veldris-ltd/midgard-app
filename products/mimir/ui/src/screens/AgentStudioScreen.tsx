import * as React from 'react';
import {
  Badge,
  Button,
  Card,
  Icon,
  Input,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  StatusPill,
} from '@midgard/design-system';
import { ReadState, useAsync, useGateway, useMedia } from '@midgard/ui-shared';
import type { MimirAgent, MimirAgentProposal, MimirGateway, MimirGuardrail } from '@midgard/sdk';
import { CONNECTED } from '../app/connected';
import { ConsolePage } from '../app/ConsolePage';

/* Flagship — the OAG (ontology-grounded) agent studio. A question is one turn of the
 * governed agent loop: grounded in the object fabric with citations, and every state
 * change the agent proposes waits for a person. A human-gated proposal runs once its
 * approval is decided with a one-time code; any other once the user confirms it;
 * Reject withdraws it, recorded; an executed one that replaced an object can be
 * undone. `[FR-MI-2, NFR-AI-1, DD-5, RF-MI-4]` */

type ChatMsg = { who: 'user' | 'ai'; text: string; cites?: string[]; proposals?: string[] };

const STATE_NOTE: Record<MimirAgentProposal['state'], string> = {
  pending: 'STATE MUTATION · WAITING FOR A PERSON',
  executed: 'EXECUTED · AUDITED',
  denied: 'REFUSED · RECORDED',
  undone: 'UNDONE · AUDITED',
  failed: 'NOT RUN',
};

function ProposalCard({ p, busy, onAuthorise, onReject, onUndo }: { p: MimirAgentProposal; busy: boolean; onAuthorise: () => void; onReject: () => void; onUndo: () => void }) {
  const tone = p.state === 'pending' ? 'var(--warn)' : p.state === 'executed' ? 'var(--secure)' : 'var(--border-strong)';
  return (
    <div style={{ marginTop: 12, padding: '10px 12px', background: 'var(--surface-inset)', border: '1px solid ' + tone, borderRadius: 'var(--radius-sm)', display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
      <Icon name="zap" size={15} color={tone} />
      <div style={{ flex: 1, minWidth: 180 }}>
        <div style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--grey-100)' }}>{p.title} · {p.target}</div>
        <div style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.1em', color: tone, marginTop: 2 }}>
          {STATE_NOTE[p.state]}
          {p.state === 'pending' && (p.humanGated ? ' · APPROVAL ' + (p.approvalId ?? '') : ' · CONFIRM TO RUN')}
          {p.reason ? ' · ' + p.reason : ''}
        </div>
      </div>
      {p.state === 'pending' && (
        <>
          <Button variant="primary" size="sm" onClick={busy ? undefined : onAuthorise} disabled={busy}>Authorise</Button>
          <Button variant="ghost" size="sm" onClick={busy ? undefined : onReject} disabled={busy}>Reject</Button>
        </>
      )}
      {p.undoable && <Button variant="ghost" size="sm" onClick={busy ? undefined : onUndo} disabled={busy}>Undo</Button>}
    </div>
  );
}

function Msg({ who, children, cites }: { who: 'user' | 'ai'; children: React.ReactNode; cites?: string[] }) {
  const isUser = who === 'user';
  return (
    <div style={{ display: 'flex', flexDirection: 'column', alignItems: isUser ? 'flex-end' : 'flex-start', gap: 6 }}>
      <span style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.14em', color: 'var(--text-faint)' }}>{isUser ? 'OPERATOR' : 'MIMIR · GOVERNED AGENT'}</span>
      <div style={{
        maxWidth: 560, padding: '12px 15px', fontSize: 'var(--fs-sm)', lineHeight: 1.6,
        background: isUser ? 'var(--accent-tint)' : 'var(--surface-card)',
        border: '1px solid ' + (isUser ? 'var(--accent)' : 'var(--border)'),
        borderRadius: 'var(--radius-md)', color: 'var(--text-body)',
      }}>
        {children}
        {cites && cites.length > 0 && (
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 10 }}>
            {cites.map((c, i) => (
              <span key={i} style={{ display: 'inline-flex', alignItems: 'center', gap: 5, fontFamily: 'var(--font-mono)', fontSize: 10, color: 'var(--accent-hover)', background: 'var(--surface-inset)', border: '1px solid var(--border)', borderRadius: 4, padding: '2px 7px' }}>
                <Icon name="boxes" size={11} />{c}
              </span>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

export function AgentStudioScreen() {
  const { data: agents } = useAsync<MimirAgent[], MimirGateway>((c) => c.listAgents(), []);
  const rows: MimirAgent[] = agents ?? [];
  const { data: guardrails } = useAsync<MimirGuardrail[], MimirGateway>((c) => c.listGuardrails(), []);
  const earlier = useAsync<MimirAgentProposal[], MimirGateway>((c) => (CONNECTED ? c.listAgentActions() : Promise.resolve([])), []);

  const gateway = useGateway<MimirGateway>();
  const [agentId, setAgentId] = React.useState('dispatch');
  const [msgs, setMsgs] = React.useState<ChatMsg[]>([]);
  const [proposals, setProposals] = React.useState<Record<string, MimirAgentProposal>>({});
  const [input, setInput] = React.useState('');
  const [code, setCode] = React.useState('');
  const [thinking, setThinking] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const endRef = React.useRef<HTMLDivElement>(null);
  const isNarrow = useMedia('(max-width: 1100px)');

  const a = rows.find((x) => x.id === agentId) ?? rows[0] ?? null;
  const keep = (p: MimirAgentProposal) => setProposals((all) => ({ ...all, [p.id]: p }));
  // What was proposed before this page opened; what this page knows is newer.
  React.useEffect(() => {
    const listed = Object.fromEntries((earlier.data ?? []).map((p) => [p.id, p]));
    setProposals((all) => ({ ...listed, ...all }));
  }, [earlier.data]);
  const gatedWaiting = Object.values(proposals).some((p) => p.state === 'pending' && p.humanGated);

  const send = async () => {
    const message = input.trim();
    if (!message || thinking) return;
    setMsgs((m) => [...m, { who: 'user', text: message }]);
    setInput('');
    setThinking(true);
    setError(null);
    try {
      const turn = await gateway.agentTurn(message);
      turn.proposals.forEach(keep);
      const text = turn.answer
        ?? (turn.refusal ? `Refused (${turn.refusal.code}): ${turn.refusal.detail}` : null)
        ?? (turn.halted ? `Stopped before acting: ${turn.halted}` : null)
        ?? (turn.proposals.length ? 'Proposed, for a person to decide:' : 'No answer.');
      setMsgs((m) => [...m, { who: 'ai', text, cites: turn.citations, proposals: turn.proposals.map((p) => p.id) }]);
    } catch (e) {
      setMsgs((m) => [...m, { who: 'ai', text: `The agent could not answer: ${e instanceof Error ? e.message : String(e)}` }]);
    } finally {
      setThinking(false);
    }
  };

  /** Run a proposal: a human-gated one is first approved with the one-time code (by
   *  the user, where the gateway allows deciding one's own); the code is used once. */
  const act = async (f: () => Promise<MimirAgentProposal>) => {
    setBusy(true);
    setError(null);
    try {
      keep(await f());
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const authorise = (p: MimirAgentProposal) =>
    act(async () => {
      if (p.humanGated && p.approvalId) {
        const oneTimeCode = code.trim() || undefined;
        setCode('');
        await gateway.decideAgentApproval(p.approvalId, true, oneTimeCode);
      }
      return gateway.executeAgentAction(p.id);
    });
  const reject = (p: MimirAgentProposal) => act(() => gateway.withdrawAgentAction(p.id));
  const undo = (p: MimirAgentProposal) => act(() => gateway.undoAgentAction(p.id));

  React.useEffect(() => { if (endRef.current) endRef.current.scrollTop = endRef.current.scrollHeight; }, [msgs, thinking, proposals]);

  // The agent catalogue, its evals and its guardrails exist only where a gateway lists
  // them. An enclosure's does not: there the panel holds the user's own proposals, which
  // outlast a reload of this page. [AC-M-4] [RF-MI-4]
  const mine = Object.values(proposals);
  const aside = CONNECTED ? (
    <>
      <SectionLabel number={4} muted>YOUR PROPOSALS</SectionLabel>
      {mine.map((p) => (
        <ProposalCard key={p.id} p={p} busy={busy} onAuthorise={() => void authorise(p)} onReject={() => void reject(p)} onUndo={() => void undo(p)} />
      ))}
      <ReadState state={earlier} count={mine.length} what="your proposals" empty="Nothing proposed yet. What the agent proposes for you is kept here until you decide it." />
    </>
  ) : a ? (
    <>
      <SectionLabel number={4} muted>EVALS, {a.name.toUpperCase()}</SectionLabel>
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 14 }}>
        <StatBlock value={a.evals + '%'} label="EVAL PASS" size="sm" accent />
        <StatBlock value={a.firstToken} label="FIRST TOKEN" size="sm" />
        <StatBlock value={String(a.runsToday)} label="RUNS TODAY" size="sm" />
        <StatBlock value={String(a.humanGates)} label="HUMAN GATES" size="sm" />
      </div>
      {guardrails !== null && guardrails.length > 0 && (
        <div>
          <div className="mg-label" style={{ color: 'var(--text-faint)', marginBottom: 8 }}>GUARDRAILS</div>
          {guardrails.map((g) => (
            <div key={g.name} style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '7px 0', borderBottom: '1px solid var(--divider)', fontSize: 'var(--fs-xs)', color: 'var(--text-body)' }}>
              {g.name}
              <span style={{ marginLeft: 'auto' }}><StatusPill status={g.status} pulse={false} label={g.statusLabel} /></span>
            </div>
          ))}
        </div>
      )}
    </>
  ) : null;

  return (
    <ConsolePage
      active="agents"
      context="MIMIR / AGENT STUDIO"
      asideWidth={300}
      mainStyle={{ padding: 0, gap: 0, flexDirection: 'row', flexWrap: 'wrap' }}
      aside={aside}
    >
      {rows.length > 0 && <div style={{ width: isNarrow ? '100%' : 270, flex: 'none', borderRight: isNarrow ? 'none' : '1px solid var(--border)', borderBottom: isNarrow ? '1px solid var(--border)' : 'none', padding: 14, display: 'flex', flexDirection: isNarrow ? 'row' : 'column', gap: 8, overflowY: 'auto', overflowX: 'auto', alignItems: isNarrow ? 'stretch' : undefined }}>
        <div className="mg-label" style={{ color: 'var(--text-faint)', padding: '2px 4px 6px', display: isNarrow ? 'none' : 'block' }}>AGENTS</div>
        {rows.map((ag) => (
          <Card key={ag.id} size="sm" interactive onClick={() => setAgentId(ag.id)} accentRule={agentId === ag.id} style={{ borderColor: agentId === ag.id ? 'var(--accent)' : undefined, minWidth: isNarrow ? 200 : undefined }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <Icon name="bot" size={15} color="var(--accent)" />
              <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--grey-100)' }}>{ag.name}</span>
              <span style={{ marginLeft: 'auto' }}><StatusPill status={ag.status} pulse={false} label={ag.evals + '%'} /></span>
            </div>
            <div style={{ fontSize: 'var(--fs-xs)', color: 'var(--text-muted)', marginTop: 5 }}>{ag.desc}</div>
          </Card>
        ))}
      </div>}

      <div style={{ flex: '1 1 380px', minWidth: 0, display: 'flex', flexDirection: 'column', minHeight: 420 }}>
        <div style={{ padding: '12px 22px', borderBottom: '1px solid var(--border)', display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
          <SectionLabel number={3}>OAG SESSION</SectionLabel>
          {a && <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--text-muted)' }}>{a.name}</span>}
          <Badge tone="accent">ONTOLOGY-GROUNDED</Badge>
          <div style={{ flex: 1 }} />
          <ProvenanceTag id="FR-MI-2" title="Ground generation in the object fabric with citations" />
          <ProvenanceTag id="NFR-AI-1" title="Every agentic action traceable, evaluated, reversible or human-gated" />
        </div>
        <div ref={endRef} style={{ flex: 1, overflowY: 'auto', padding: '20px 22px', display: 'flex', flexDirection: 'column', gap: 18 }} className="mg-grid-bg">
          {msgs.length === 0 && (
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--text-faint)' }}>
              Ask across the object fabric. Answers cite live objects; anything the agent proposes waits for a person.
            </span>
          )}
          {msgs.map((m, i) => (
            <Msg key={i} who={m.who} cites={m.cites}>
              {m.text}
              {(m.proposals ?? []).map((id) => proposals[id] && (
                <ProposalCard key={id} p={proposals[id]!} busy={busy} onAuthorise={() => void authorise(proposals[id]!)} onReject={() => void reject(proposals[id]!)} onUndo={() => void undo(proposals[id]!)} />
              ))}
            </Msg>
          ))}
          {thinking && <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--text-faint)' }}>Waiting for the agent…</span>}
        </div>
        {(gatedWaiting || error) && (
          <div style={{ padding: '10px 22px 0', display: 'flex', flexDirection: 'column', gap: 6 }}>
            {gatedWaiting && (
              <Input
                label="Authenticator code"
                hint="Needed to approve a gated action: the 6-digit code your authenticator app shows now. Under the two-person rule, someone else approves it in Midgard's approvals."
                value={code}
                onChange={(e) => setCode(e.target.value.replace(/\D/g, '').slice(0, 8))}
                inputMode="numeric"
                autoComplete="one-time-code"
                mono
              />
            )}
            {error && <div role="alert" style={{ fontSize: 'var(--fs-xs)', color: 'var(--danger)' }}>{error}</div>}
          </div>
        )}
        <div style={{ padding: '14px 22px', borderTop: '1px solid var(--border)', display: 'flex', gap: 10 }}>
          <Input fullWidth placeholder="Ask across the object fabric… (grounded, cited, governed)" value={input} onChange={(e) => setInput(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && void send()} style={{ flex: 1 }} />
          <Button variant="primary" onClick={() => void send()} iconRight={<Icon name="arrow-right" size={15} />}>Send</Button>
        </div>
      </div>
    </ConsolePage>
  );
}
