/* Sign in with Microsoft, as the front door sees it. The browser leaves for Microsoft
 * and comes back to this page with `?microsoft` in its address: nothing secret is ever
 * there, only that there is an answer to collect, or why there is none. [RF-IAM-4] */

export interface MicrosoftOrganisation {
  id: string;
  name: string;
}

export type MicrosoftAnswer =
  | { state: 'signed-in' }
  | { state: 'code'; wrong: boolean }
  | { state: 'set-code'; wrong: boolean; subject: string; totpUri: string }
  | { state: 'asking' }
  | { state: 'refused'; reason: string };

export interface MicrosoftSignIn {
  /** The organisations to offer: none where the gateway offers none to this page. */
  organisations: () => Promise<MicrosoftOrganisation[]>;
  /** Leave for Microsoft. */
  leave: (organisation: string) => void;
  /** Collect the answer, with Midgard's own code when it asks for one. */
  finish: (code?: string) => Promise<MicrosoftAnswer>;
}

/** Back from Microsoft: `null` when not; else why it failed, or '' to collect it. */
export function returned(search: string): string | null {
  return new URLSearchParams(search).get('microsoft');
}

const WHY: Record<string, string> = {
  expired: 'That took too long, or was started in another window. Sign in with Microsoft again.',
  off: 'Signing in with Microsoft is not available here. Ask an administrator.',
  cancelled: 'You did not finish signing in at Microsoft. Try again when you are ready.',
  failed: 'Midgard could not confirm the sign-in with Microsoft. Try again, and tell an administrator if it keeps happening.',
  mfa: 'Your organisation has to ask you for a second step, such as a prompt on your phone, and Microsoft did not say it had. Ask your administrator.',
  unknown: 'Your Microsoft account is not set up for Midgard. Ask an administrator for access.',
  'no-code': 'Your account here needs a one-time code and has none yet. Ask an administrator.',
  busy: 'Many people are signing in. Wait a minute, then try again.',
  codes: 'Too many wrong codes. Sign in with Microsoft again.',
};

/** What to say of a refusal the gateway gave `reason` for. */
export const why = (reason: string): string => WHY[reason] ?? WHY.failed;
