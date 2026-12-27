/** Whether this console is built to read a live enclosure (`VITE_GATEWAY=http`). The
 *  demonstration's scenery (a site with range rings, a radar footprint, the SYNTHETIC
 *  PICTURE label) is drawn only when it is not. [AC-M-4] */
export const CONNECTED = import.meta.env.VITE_GATEWAY === 'http';
