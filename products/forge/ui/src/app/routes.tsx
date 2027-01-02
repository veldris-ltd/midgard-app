import { createHashRouter, Navigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { PipelineBuilderScreen } from '../screens/PipelineBuilderScreen';
import { ConnectorsScreen } from '../screens/ConnectorsScreen';
import { DatasetsScreen } from '../screens/DatasetsScreen';
import { DataHealthScreen } from '../screens/DataHealthScreen';
import { SchedulesScreen } from '../screens/SchedulesScreen';
import { TransformIdeScreen } from '../screens/TransformIdeScreen';
import { ObjectProjectionScreen } from '../screens/ObjectProjectionScreen';
import { CONNECTED } from './connected';
import { PipelinesLive } from '../live/PipelinesLive';
import { ConnectorsLive } from '../live/ConnectorsLive';
import { DatasetsLive } from '../live/DatasetsLive';
import { SchedulesLive } from '../live/SchedulesLive';
import { ProjectionLive } from '../live/ProjectionLive';

/* Hash routing so the console serves from any static path (air-gap-first,
 * `base: './'`) with no server rewrites. Paths mirror NAV[forge] item hrefs. */
export const router = createHashRouter([
  // Connected to an enclosure, the screens it can fill; otherwise the demonstration's.
  // [AC-M-4]
  ...(CONNECTED ? [
    { path: '/', element: <PipelinesLive /> },
    { path: '/connectors', element: <ConnectorsLive /> },
    { path: '/datasets', element: <DatasetsLive /> },
    { path: '/schedules', element: <SchedulesLive /> },
    { path: '/projection', element: <ProjectionLive /> },
    { path: '*', element: <Navigate to="/" replace /> },
  ] : [
    { path: '/', element: <PipelineBuilderScreen /> },
    { path: '/connectors', element: <ConnectorsScreen /> },
    { path: '/datasets', element: <DatasetsScreen /> },
    { path: '/health', element: <DataHealthScreen /> },
    { path: '/schedules', element: <SchedulesScreen /> },
    { path: '/ide', element: <TransformIdeScreen /> },
    { path: '/projection', element: <ObjectProjectionScreen /> },
  ]),
]);
