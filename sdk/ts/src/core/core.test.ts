/* The consoles' gateways over the client core, against a fake host that serves the
 * release's sample rows (clients/demo/sample/<release>/sample.json, what the core
 * compiles in) and answers actions as the core does. Run with
 * `pnpm --filter @midgard/sdk test`. [FR-C-1] [RF-CL-5] [AC-C-13] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { GatewayError, HumanGateRequiredError } from '../errors';
import { ForgeHumanGateRequiredError } from '../products/forge';
import {
  AdminCore,
  BifrostCore,
  CoreSession,
  ForgeCore,
  HeimdallCore,
  MidgardCore,
  MimirCore,
  READS,
  clearanceOf,
  referencePoint,
  userLayersToPicture,
  type CoreInvoke,
  type CorePersona,
  type CoreRow,
} from './index';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../../../..');
const RELEASE = readFileSync(join(ROOT, 'clients/demo/RELEASE'), 'utf8').trim();
const SAMPLE = JSON.parse(readFileSync(join(ROOT, `clients/demo/sample/${RELEASE}/sample.json`), 'utf8')) as {
  collections: Record<string, { rows: { id: string; item: unknown }[] }>;
};

/** Collections the core makes at run time, not from the sample: approvals the
 * Midgard dual-control flow creates, and the Admin and Mimir audit trails. */
const RUNTIME = new Set(['midgard.approvals', 'admin.audit', 'mimir.audit']);

const PERSONA: CorePersona = {
  id: 'j.benjamin',
  display: 'J. Benjamin',
  role: 'operator',
  clearanceLabel: 'CONFIDENTIAL // OPS-N',
  roles: ['operator', 'analyst', 'data-engineer'],
};

interface Call {
  command: string;
  args?: Record<string, unknown>;
}

/** A host that serves the sample's rows (one more, withheld, at the end of each) and
 * answers every action with `answer`. */
function host(answer: { state: string; reason?: string; result?: unknown; auditId?: string } = { state: 'applied', result: {}, auditId: 'AUD-1' }) {
  const calls: Call[] = [];
  const invoke: CoreInvoke = async <T,>(command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    switch (command) {
      case 'rows': {
        const name = args?.collection as string;
        const c = SAMPLE.collections[name];
        const rows: CoreRow[] = (c?.rows ?? []).map((r, position) => ({
          position,
          id: r.id,
          markingLevel: 'internal',
          markingLabel: 'INTERNAL',
          withheld: false,
          signature: name.endsWith('.audit') ? 'unsigned' : null,
          item: r.item,
        }));
        rows.push({ position: rows.length, id: null, markingLevel: 'confidential', markingLabel: 'CONFIDENTIAL', withheld: true, signature: null, item: null });
        return rows as T;
      }
      case 'request_action':
        return { actionId: 'act-1', chips: {} } as T;
      case 'sync_now':
        return { pushed: 1, merged: 1, chips: {} } as T;
      case 'action_status':
        return {
          actionId: 'act-1',
          state: answer.state,
          reason: answer.reason ?? null,
          auditId: answer.auditId ?? null,
          result: answer.result === undefined ? null : JSON.stringify(answer.result),
        } as T;
      default:
        throw new Error(`unexpected command ${command}`);
    }
  };
  return { session: new CoreSession(invoke, PERSONA), calls };
}

const items = (name: string) => SAMPLE.collections[name]!.rows.map((r) => r.item);

test('every collection the gateways read is one the core serves', () => {
  for (const name of READS) {
    assert.ok(name in SAMPLE.collections || RUNTIME.has(name), `${name} is neither a sample nor a runtime collection`);
  }
});

test('each list read is its collection, in order, without withheld rows', async () => {
  const { session } = host();
  const reads: [string, () => Promise<unknown>][] = [
    ['midgard.objectTypes', () => new MidgardCore(session).listObjectTypes()],
    ['midgard.policies', () => new MidgardCore(session).listPolicies()],
    ['midgard.identities', () => new MidgardCore(session).listIdentities()],
    ['midgard.keys', () => new MidgardCore(session).listKeys()],
    ['midgard.computeJobs', () => new MidgardCore(session).listComputeJobs()],
    ['midgard.observability', () => new MidgardCore(session).getObservability()],
    ['midgard.resilience', () => new MidgardCore(session).getResilience()],
    ['midgard.contractSurface', () => new MidgardCore(session).getContractSurface()],
    ['admin.approvals', () => new AdminCore(session).listApprovals()],
    ['admin.roles', () => new AdminCore(session).listRoles()],
    ['admin.bindings', () => new AdminCore(session).listBindings()],
    ['admin.configCommits', () => new AdminCore(session).listConfigCommits()],
    ['admin.registry', () => new AdminCore(session).listRegistry()],
    ['admin.copilot', () => new AdminCore(session).getCopilotThread()],
    ['heimdall.feeds', () => new HeimdallCore(session).listFeeds()],
    ['heimdall.entities', () => new HeimdallCore(session).listEntities()],
    ['heimdall.syncSites', () => new HeimdallCore(session).listSyncSites()],
    ['heimdall.workflows', () => new HeimdallCore(session).listWorkflows()],
    ['heimdall.decisions', () => new HeimdallCore(session).listDecisions()],
    ['forge.pipelines', () => new ForgeCore(session).listPipelines()],
    ['forge.connectors', () => new ForgeCore(session).listConnectors()],
    ['forge.datasets', () => new ForgeCore(session).listDatasets()],
    ['forge.healthChecks', () => new ForgeCore(session).listHealthChecks()],
    ['forge.schedules', () => new ForgeCore(session).listSchedules()],
    ['forge.projections', () => new ForgeCore(session).listProjections()],
    ['mimir.agents', () => new MimirCore(session).listAgents()],
    ['mimir.sessions', () => new MimirCore(session).listSessions()],
    ['mimir.evals', () => new MimirCore(session).listEvals()],
    ['mimir.guardrails', () => new MimirCore(session).listGuardrails()],
    ['mimir.feedback', () => new MimirCore(session).listFeedback()],
    ['mimir.models', () => new MimirCore(session).listModels()],
    ['bifrost.releases', () => new BifrostCore(session).listReleases()],
    ['bifrost.rings', () => new BifrostCore(session).listRings()],
    ['bifrost.artefacts', () => new BifrostCore(session).listArtefacts()],
    ['bifrost.channels', () => new BifrostCore(session).listChannels()],
    ['bifrost.bundles', () => new BifrostCore(session).listBundles()],
    ['bifrost.fleet', () => new BifrostCore(session).listFleet()],
    ['bifrost.rollbacks', () => new BifrostCore(session).listRollbacks()],
  ];
  for (const [name, read] of reads) {
    assert.deepEqual(await read(), items(name), name);
  }
});

test('one-row reads, the reassembled picture, and reads by id', async () => {
  const { session } = host();
  assert.deepEqual(await new AdminCore(session).getOverview(), items('admin.overview')[0]);
  assert.deepEqual(await new AdminCore(session).getBreakGlass(), items('admin.breakGlass')[0]);
  assert.deepEqual(await new ForgeCore(session).getTransform(), items('forge.transform')[0]);
  const picture = await new HeimdallCore(session).getPicture();
  assert.deepEqual(picture.tracks, items('heimdall.tracks'));
  assert.deepEqual(picture.entities, items('heimdall.entities'));
  assert.deepEqual(picture.layers, (items('heimdall.picture')[0] as { layers: unknown }).layers);
  const logic = SAMPLE.collections['mimir.logic']!.rows[0]!;
  assert.deepEqual(await new MimirCore(session).getLogic(logic.id), logic.item);
  await assert.rejects(new MimirCore(session).getLogic('no-such-agent'), GatewayError);
  const s = items('mimir.sessions')[0] as { id: string };
  assert.deepEqual(await new MimirCore(session).getSessionTrace(s.id), s);
});

test('audit rows show a signature only where the core verified one', async () => {
  const { session } = host();
  const audit = await new BifrostCore(session).getAudit(2);
  assert.equal(audit.length, 2);
  for (const r of audit) assert.equal(r.pqSignature, 'unsigned');
});

test('an action reads its collection first, then queues, sends and reads back', async () => {
  const { session, calls } = host({ state: 'applied', result: { healthGate: 'pass', progress: 100, ring: 'canary' }, auditId: 'AUD-B-1048' });
  const promotion = await new BifrostCore(session).promoteRelease('REL-2050', 'canary');
  assert.deepEqual(promotion, { healthGate: 'pass', progress: 100, ring: 'canary', auditId: 'AUD-B-1048' });
  assert.deepEqual(calls.map((c) => c.command), ['rows', 'request_action', 'sync_now', 'action_status']);
  assert.deepEqual(calls[0]!.args, { collection: 'bifrost.releases' });
  assert.deepEqual(calls[1]!.args, {
    action: { verb: 'bifrost.promoteRelease', target: 'bifrost.releases/REL-2050', params: [['ring', 'canary']] },
  });
});

test('a query and a search-around carry their parameters as the core reads them', async () => {
  const { session, calls } = host({ state: 'applied', result: { results: [], offset: 0, limit: 2 }, auditId: 'AUD-1043' });
  const g = new MidgardCore(session);
  const q = await g.query({
    policy: g.policy(),
    objectType: 'aircraft',
    filter: { status: 'active' },
    where: [{ property: '*', op: 'contains', value: 'eg' }],
    maxResults: 2,
  });
  assert.equal(q.auditId, 'AUD-1043');
  const action = calls.find((c) => c.command === 'request_action')!.args!.action as { target: string; params: [string, string][] };
  assert.equal(action.target, 'midgard.objectTypes/aircraft');
  const params = Object.fromEntries(action.params);
  assert.deepEqual(JSON.parse(params.where!), [
    { property: '*', op: 'contains', value: 'eg' },
    { property: 'status', op: 'eq', value: 'active' },
  ]);
  assert.equal(params.maxResults, '2');

  calls.length = 0;
  await g.searchAround('aircraft/1000', 2, 30);
  const around = calls.find((c) => c.command === 'request_action')!.args!.action as { target: string; params: [string, string][] };
  assert.equal(around.target, 'midgard.objectTypes/aircraft');
  assert.deepEqual(Object.fromEntries(around.params), { seedId: '1000', hops: '2', limit: '30' });
});

test('refusals are thrown as the consoles expect them', async () => {
  const gate = host({ state: 'refused', reason: 'Human gate required for action "Re-task sensor feed NORTH-2 → E-0871"' });
  const err = await new HeimdallCore(gate.session).authoriseWorkflow('W-0912').catch((e) => e);
  assert.ok(err instanceof HumanGateRequiredError);
  assert.match(err.message, /Re-task sensor feed/);

  const forge = host({ state: 'refused', reason: 'Human gate required to commit "fuse_positions"' });
  const ferr = await new ForgeCore(forge.session).applyTransform('SELECT 1').catch((e) => e);
  assert.ok(ferr instanceof ForgeHumanGateRequiredError);
  assert.equal(ferr.message, 'Human gate required to commit "fuse_positions"');

  const role = host({ state: 'refused', reason: 'Role release-manager required to promote REL-2050' });
  const rerr = await new BifrostCore(role.session).promoteRelease('REL-2050', 'canary').catch((e) => e);
  assert.ok(rerr instanceof GatewayError);
  assert.equal(rerr.status, 403);
  assert.match(rerr.message, /Role release-manager required/);

  const offline = host({ state: 'queued' });
  const oerr = await new MimirCore(offline.session).runEval('dispatch-core').catch((e) => e);
  assert.ok(oerr instanceof GatewayError);
  assert.equal(oerr.status, 503);
});

test('the policy context is the signed-in persona, with each console its purpose', () => {
  const { session } = host();
  assert.deepEqual(new BifrostCore(session).policy(), {
    subject: 'j.benjamin',
    purpose: 'release-management',
    clearance: 'confidential',
    roles: ['operator', 'analyst', 'data-engineer'],
  });
  assert.equal(clearanceOf('RESTRICTED'), 'restricted');
  assert.equal(clearanceOf('INTERNAL // X'), 'internal');
  assert.equal(clearanceOf('nonsense'), 'open');
});

test('user layers become their own picture layers, apart from the signed tracks [FR-H-1]', () => {
  // The Mac app's own cases: in the Highlands on the 2D layout, Sydney off it.
  assert.ok(referencePoint(57.35, -4.2));
  assert.equal(referencePoint(-33.9, 151.2), null);
  const { layers, tracks } = userLayersToPicture([
    {
      id: 'file:grid.jsonl:grid',
      name: 'grid · UNVERIFIED FEED',
      origin: 'file',
      total: 2,
      points: [
        { id: 'a', label: 'Mast', kind: 'sensor', lat: 57.35, lon: -4.2, observedAt: 1_800_000_000 },
        { id: 'b', label: 'Mast', kind: 'sensor', lat: -33.9, lon: 151.2, observedAt: null },
      ],
    },
    { id: 'objects:site', name: 'site · IMPORTED', origin: 'objects', total: 1, points: [{ id: 's1', label: 'Depot', kind: 'site', lat: 51.5, lon: -0.1, observedAt: null }] },
  ]);
  assert.deepEqual(layers, [
    { id: 'user:file:grid.jsonl:grid', label: 'grid · UNVERIFIED FEED', active: true },
    { id: 'user:objects:site', label: 'site · IMPORTED', active: true },
  ]);
  assert.deepEqual(tracks.map((t) => [t.id, t.cls, t.origin, t.layer]), [
    ['Mast', 'sensor · UNVERIFIED FEED', 'file', 'user:file:grid.jsonl:grid'],
    ['Mast (2)', 'sensor · UNVERIFIED FEED', 'file', 'user:file:grid.jsonl:grid'],
    ['Depot', 'site · IMPORTED', 'objects', 'user:objects:site'],
  ]);
  assert.ok(Number.isFinite(tracks[0].x) && tracks[0].observedAt === 1_800_000_000);
  assert.ok(Number.isNaN(tracks[1].x), 'off the 2D layout: MAP and 3D only');
  assert.equal(tracks[1].observedAt, undefined);
});
