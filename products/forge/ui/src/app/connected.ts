/** Whether this console is built to read a live enclosure (`VITE_GATEWAY=http`): the
 *  screens in `src/live`, and none of the demonstration's. [AC-M-4] */
export const CONNECTED = import.meta.env.VITE_GATEWAY === 'http';
