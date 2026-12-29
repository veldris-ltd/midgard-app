import { createHashRouter, Navigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { ReleaseConsoleScreen } from '../screens/ReleaseConsoleScreen';
import { ArtefactsScreen } from '../screens/ArtefactsScreen';
import { ChannelsScreen } from '../screens/ChannelsScreen';
import { BundlesScreen } from '../screens/BundlesScreen';
import { FleetScreen } from '../screens/FleetScreen';
import { RollbackScreen } from '../screens/RollbackScreen';
import { CONNECTED } from './connected';
import { ReleasesLive } from '../live/ReleasesLive';
import { ChannelsLive } from '../live/ChannelsLive';
import { FleetLive } from '../live/FleetLive';

/* Hash routing so the console serves from any static path (air-gap-first,
 * `base: './'`) with no server rewrites. Paths mirror NAV[bifrost] item hrefs. */
export const router = createHashRouter([
  // Connected to an enclosure, the screens it can fill; otherwise the demonstration's.
  // [AC-M-4]
  ...(CONNECTED ? [
    { path: '/', element: <ReleasesLive /> },
    { path: '/channels', element: <ChannelsLive /> },
    { path: '/fleet', element: <FleetLive /> },
    { path: '*', element: <Navigate to="/" replace /> },
  ] : [
    { path: '/', element: <ReleaseConsoleScreen /> },
    { path: '/artefacts', element: <ArtefactsScreen /> },
    { path: '/channels', element: <ChannelsScreen /> },
    { path: '/bundles', element: <BundlesScreen /> },
    { path: '/fleet', element: <FleetScreen /> },
    { path: '/rollback', element: <RollbackScreen /> },
  ]),
]);
