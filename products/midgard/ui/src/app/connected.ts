/** Whether this console is built to read a live enclosure over HTTP, as `main.tsx` decides
 *  it: the platform pages in `src/live`, and none of the demonstration's. [AC-M-4] */
export const CONNECTED = import.meta.env.VITE_GATEWAY !== 'mock' && import.meta.env.VITE_GATEWAY !== 'core';
