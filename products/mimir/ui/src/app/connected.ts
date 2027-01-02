/** Whether this console is built to read a live enclosure (`VITE_GATEWAY=http`), whose
 *  gateway hosts the agent and none of Mimir's other screens yet. [AC-M-4] [RF-MI-4] */
export const CONNECTED = import.meta.env.VITE_GATEWAY === 'http';
