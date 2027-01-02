/* Heimdall's picture as a console draws it: the read model's layers and tracks, and,
 * in the Windows client, the user's own layers beside them (Your Data: an imported
 * observations file, a feed URL's last answer, or imported objects that carry a
 * position). Kept apart from `./heimdall`, whose read models generate the core's Rust
 * types (clients/demo/tools/gen-read-models.mjs) that the Apple apps share: the user's
 * layers are the Windows host's, and never part of that contract. [FR-H-1] [FR-C-5] */

import type {
  HeimdallEntity,
  HeimdallFeed,
  HeimdallLayer,
  HeimdallLayerId,
  HeimdallPicture,
  HeimdallTrack,
} from './heimdall';

/** A picture layer: one of the read model's, or a user's own (`user:<id>`), each
 *  switched on its own and never fused into the signed tracks. */
export type HeimdallPictureLayerId = HeimdallLayerId | `user:${string}`;

/** A picture layer, as the console's switches list it. */
export interface HeimdallPictureLayer extends Omit<HeimdallLayer, 'id'> {
  id: HeimdallPictureLayerId;
}

/** An entity as a console lists it. What its server did not say is absent, and shown as
 *  unknown, never filled in. [AC-M-4] */
export interface HeimdallCatalogueEntity extends Omit<HeimdallEntity, 'conf'> {
  /** Classification confidence, 0–100, when the feed gave one. */
  conf?: number;
  /** The picture layer it is on. */
  layer?: HeimdallLayerId;
  lastSeen?: string;
  /** The feeds behind it, by name. */
  sources?: string[];
  /** What classified it, and why. */
  classifiedBy?: { source: string; rationale: string };
}

/** A feed as a console lists it: its rate, latency and weight only when known. */
export interface HeimdallListedFeed extends Omit<HeimdallFeed, 'rate' | 'latency' | 'weight' | 'scheme'> {
  rate?: string;
  latency?: string;
  weight?: HeimdallFeed['weight'];
  /** `none` is a user's own feed in the Windows client: never signed. */
  scheme?: HeimdallFeed['scheme'] | 'none';
  /** How many entities the user may see have this feed behind them. */
  entities?: number;
}

/** A positioned point on the picture: a signed track, or a point of the user's own. */
export interface HeimdallPictureTrack extends Omit<HeimdallTrack, 'layer' | 'conf' | 'hdg' | 'spd'> {
  layer: HeimdallPictureLayerId;
  /** Confidence (0–1), heading and speed: absent when the feed did not give them. */
  conf?: number;
  hdg?: number;
  spd?: number;
  /** Set only on a point of the user's own layers: where it came from. `file` and
   *  `feed` points are UNVERIFIED FEED; `objects` points are IMPORTED. */
  origin?: 'file' | 'feed' | 'objects';
  /** When a user's observation was made, Unix seconds (`file` and `feed` only). */
  observedAt?: number;
  /** Notes people have put on it, newest first. [RF-H-4] */
  notes?: { text: string; by: string | null }[];
}

/** The picture a gateway gives: the read model's, with room for the user's layers. A
 *  `HeimdallPicture` is one. */
export interface HeimdallPictureView extends Omit<HeimdallPicture, 'layers' | 'tracks' | 'entities'> {
  layers: HeimdallPictureLayer[];
  tracks: HeimdallPictureTrack[];
  entities: HeimdallCatalogueEntity[];
  /** How many entities the user may see, when that is more than were read. */
  total?: number;
}
