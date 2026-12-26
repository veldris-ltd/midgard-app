import { createHashRouter, Navigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { BreakGlassLive } from './BreakGlassLive';

/* The console signed in to an enclosure. Break-glass is the one admin screen the
 * gateway fills, so it is the only one here: the demonstration's screens and fixtures
 * are not in this build. [RF-CA-11] [AC-25.2] */
export const router = createHashRouter([
  { path: '/breakglass', element: <BreakGlassLive /> },
  { path: '*', element: <Navigate to="/breakglass" replace /> },
]);
