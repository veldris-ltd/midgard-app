import { createHashRouter, Navigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { CONNECTED } from './connected';
import { OperatingPictureScreen } from '../screens/OperatingPictureScreen';
import { FeedsScreen } from '../screens/FeedsScreen';
import { EntitiesScreen } from '../screens/EntitiesScreen';
import { PictureSyncScreen } from '../screens/PictureSyncScreen';
import { WorkflowsScreen } from '../screens/WorkflowsScreen';
import { DecisionLineageScreen } from '../screens/DecisionLineageScreen';

/* Hash routing so the console serves from any static path (air-gap-first,
 * `base: './'`) with no server rewrites. Paths mirror NAV[heimdall] item hrefs. */
export const router = createHashRouter([
  { path: '/', element: <OperatingPictureScreen /> },
  { path: '/feeds', element: <FeedsScreen /> },
  { path: '/entities', element: <EntitiesScreen /> },
  // The enclosure's Heimdall replicates to no other site, so a console connected to one
  // has no such screen. [AC-M-4]
  ...(CONNECTED ? [] : [{ path: '/sync', element: <PictureSyncScreen /> }]),
  { path: '/workflows', element: <WorkflowsScreen /> },
  { path: '/lineage', element: <DecisionLineageScreen /> },
  { path: '*', element: <Navigate to="/" replace /> },
]);
