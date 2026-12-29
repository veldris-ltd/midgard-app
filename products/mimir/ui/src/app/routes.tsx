import { createHashRouter, Navigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { CONNECTED } from './connected';
import { AgentStudioScreen } from '../screens/AgentStudioScreen';
import { LogicBuilderScreen } from '../screens/LogicBuilderScreen';
import { SessionTracesScreen } from '../screens/SessionTracesScreen';
import { EvalsScreen } from '../screens/EvalsScreen';
import { GuardrailsScreen } from '../screens/GuardrailsScreen';
import { FeedbackScreen } from '../screens/FeedbackScreen';
import { ModelPlaneScreen } from '../screens/ModelPlaneScreen';
import { TurnsLive } from '../live/TurnsLive';
import { EvalsLive } from '../live/EvalsLive';
import { GuardrailsLive } from '../live/GuardrailsLive';
import { ModelLive } from '../live/ModelLive';

/* Hash routing so the console serves from any static path (air-gap-first,
 * `base: './'`) with no server rewrites. Paths mirror NAV[mimir] item hrefs. */
export const router = createHashRouter([
  { path: '/', element: <AgentStudioScreen /> },
  // A console connected to an enclosure shows what its server says, and does not offer
  // Logic or feedback, which it serves nothing of yet. [AC-M-4]
  ...(CONNECTED ? [
    { path: '/sessions', element: <TurnsLive /> },
    { path: '/evals', element: <EvalsLive /> },
    { path: '/guardrails', element: <GuardrailsLive /> },
    { path: '/models', element: <ModelLive /> },
  ] : [
    { path: '/logic', element: <LogicBuilderScreen /> },
    { path: '/sessions', element: <SessionTracesScreen /> },
    { path: '/evals', element: <EvalsScreen /> },
    { path: '/guardrails', element: <GuardrailsScreen /> },
    { path: '/feedback', element: <FeedbackScreen /> },
    { path: '/models', element: <ModelPlaneScreen /> },
  ]),
  { path: '*', element: <Navigate to="/" replace /> },
]);
