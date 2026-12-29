import { StatusPill, type StatusPillProps } from '@midgard/design-system';
import type { FleetInstallation, FleetRollout, FleetView } from '@midgard/sdk';

type Tone = NonNullable<StatusPillProps['status']>;

/** What the console calls each state the server reports. [FR-B-3] */
const INSTALLATION: Record<FleetInstallation['status'], [Tone, string]> = {
  live: ['healthy', 'LIVE'],
  unhealthy: ['danger', 'UNHEALTHY'],
  stale: ['warn', 'SILENT'],
  absent: ['offline', 'NEVER SEEN'],
};

const ROLLOUT: Record<FleetRollout['state'], [Tone, string]> = {
  active: ['live', 'ROLLING OUT'],
  completed: ['healthy', 'COMPLETED'],
  'rolled-back': ['danger', 'ROLLED BACK'],
};

/** A state as its server names it, or in the server's own word when it is a new one. */
function State({ of, known }: { of: string; known: Record<string, [Tone, string]> }) {
  const [tone, label] = known[of] ?? ['offline', of.toUpperCase()];
  return <StatusPill status={tone} pulse={false} label={label} />;
}

export const InstallationState = ({ of }: { of: FleetInstallation['status'] }) => <State of={of} known={INSTALLATION} />;
export const RolloutState = ({ of }: { of: FleetRollout['state'] }) => <State of={of} known={ROLLOUT} />;

/** The version `install`'s channel says it should run, if its channel is known. */
export const desired = (fleet: FleetView, install: FleetInstallation): string | undefined =>
  fleet.channels.find((c) => c.name === install.channel)?.desired;
