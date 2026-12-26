/* Where Search-around starts. "Explore instances" on Object types opens it as
 * ?type=<apiName>: every object of that type, one hop out. Data search opens one object
 * as ?seed=<type>/<id>. Opened any other way it has no traversal to run, and runs none
 * until asked: it never guesses at an object this enclosure may not hold. [DD-1] */

/** One traversal as it was run, so typing a new seed changes nothing until Run. */
export interface Traversal {
  seedType: string;
  seedId: string;
  hops: number;
  /** Most objects to return; the gateway says when the walk had more. */
  limit: number;
}

/** Node limits on offer; the gateway allows up to 500. */
export const LIMITS = [60, 200, 500];

export function firstTraversal(params: URLSearchParams): Traversal | null {
  const [type, ...id] = params.get('seed')?.split('/') ?? [];
  if (type && id.length) return { seedType: type, seedId: id.join('/'), hops: 2, limit: LIMITS[0] };
  const explore = params.get('type');
  return explore ? { seedType: explore, seedId: '', hops: 1, limit: LIMITS[0] } : null;
}
