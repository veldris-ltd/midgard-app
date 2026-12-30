/** Whether this console is built to read a live enclosure (`VITE_GATEWAY=http`), whose
 *  gateway hosts the agent and says what it did (`src/live`). [AC-M-4] [RF-MI-4] */
export const CONNECTED = import.meta.env.VITE_GATEWAY === 'http';
