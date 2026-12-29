import { createHashRouter } from 'react-router'; // v7, one router package [AC-P4.2]
import { CONNECTED } from './connected';
import { IdentityLive } from '../live/IdentityLive';
import { KeysLive } from '../live/KeysLive';
import { ComputeLive } from '../live/ComputeLive';
import { SdkLive } from '../live/SdkLive';
import { ObservabilityLive } from '../live/ObservabilityLive';
import { ResilienceLive } from '../live/ResilienceLive';
import { ObjectFabricScreen } from '../screens/ObjectFabricScreen';
import { SearchAroundScreen } from '../screens/SearchAroundScreen';
import { DataSearchScreen } from '../screens/DataSearchScreen';
import { PoliciesScreen } from '../screens/PoliciesScreen';
import { AuditScreen } from '../screens/AuditScreen';
import { IdentityScreen } from '../screens/IdentityScreen';
import { KeysScreen } from '../screens/KeysScreen';
import { ComputeScreen } from '../screens/ComputeScreen';
import { SdkScreen } from '../screens/SdkScreen';
import { ObservabilityScreen } from '../screens/ObservabilityScreen';
import { ResilienceScreen } from '../screens/ResilienceScreen';

/* Hash routing so the console serves from any static path (air-gap-first,
 * `base: './'`) with no server rewrites. Paths mirror NAV[midgard] item hrefs;
 * The platform pages have a live form for a console signed in to a server; the other is the
 * demonstration's and the desktop clients'. [AC-M-4]
 * `/data` is Data search, the query builder over the object fabric. [DD-1] */
export const router = createHashRouter([
  { path: '/', element: <ObjectFabricScreen /> },
  { path: '/search', element: <SearchAroundScreen /> },
  { path: '/data', element: <DataSearchScreen /> },
  { path: '/policies', element: <PoliciesScreen /> },
  { path: '/audit', element: <AuditScreen /> },
  { path: '/identity', element: CONNECTED ? <IdentityLive /> : <IdentityScreen /> },
  { path: '/kms', element: CONNECTED ? <KeysLive /> : <KeysScreen /> },
  { path: '/compute', element: CONNECTED ? <ComputeLive /> : <ComputeScreen /> },
  { path: '/sdk', element: CONNECTED ? <SdkLive /> : <SdkScreen /> },
  { path: '/observability', element: CONNECTED ? <ObservabilityLive /> : <ObservabilityScreen /> },
  { path: '/resilience', element: CONNECTED ? <ResilienceLive /> : <ResilienceScreen /> },
]);
