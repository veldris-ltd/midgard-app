import * as React from 'react';
import { useMedia } from '../responsive';
import { ModeToggle } from '../ModeToggle';
import { returned, why, type MicrosoftOrganisation, type MicrosoftSignIn } from './microsoft';
import { belongs, readLink, type OtpLink } from './otp';
import { MIN_PASSWORD, passwordLength, problem } from './problems';
import { qrMatrix, qrPath } from './qr';
import { Scene } from './scene';
import { FRONT_DOOR_CSS } from './styles';

/* FrontDoor — what a person sees before they are in: sign-in in two steps, and the
 * activation of a new account. It holds what is typed in memory, for as long as it is
 * on the page, and hands it to `signIn` and `activate`; it never sees the session.
 *
 * The code step always appears, so the page never shows which accounts have a second
 * factor, and one request carries everything, so neither does the gateway.
 *
 * Where the gateway offers it, people sign in with their organisation's Microsoft 365
 * account instead: the browser leaves for Microsoft and comes back here, and Midgard
 * asks for its own code only when their organisation is set to. [RF-IAM-4]
 *
 * [RC-37] [RC-29] [NFR-SEC-1] [AC-C-11] */

export interface Credentials {
  username: string;
  password: string;
  totp?: string;
}

export interface FrontDoorProps {
  /** Sign in; rejects with what the gateway said. */
  signIn: (creds: Credentials) => Promise<void>;
  /** Activate an approved account; without it the page offers no activation. */
  activate?: (details: {
    username: string;
    activationCode: string;
    password: string;
  }) => Promise<{ otpauth?: string }>;
  /** Sign in with Microsoft; without it the page never offers it. */
  microsoft?: MicrosoftSignIn;
  /** Whether the gateway answers; without it the page says nothing about it. */
  checkHealth?: () => Promise<boolean>;
  /** Why the person is here again: signed out, or the session ended. */
  notice: string | null;
  /** Signed in: the wall opens over the console, and `onOpened` follows. */
  open: boolean;
  onOpened: () => void;
}

type View = 'password' | 'code' | 'checking' | 'activate' | 'authenticator' | 'microsoft-code' | 'asking';

/** How long the wall takes to open, after which the page is taken away. */
const OPENING_MS = 950;
const HEALTH_EVERY_MS = 30_000;
const WRONG_CODE =
  'Midgard did not take that code. Wait for the next one and try again. If it keeps happening, check that the time on your phone is right.';

export function FrontDoor(props: FrontDoorProps): React.ReactElement {
  const { signIn, activate, microsoft, checkHealth, notice, open, onOpened } = props;
  const still = useMedia('(prefers-reduced-motion: reduce)');
  const canvas = React.useRef<HTMLCanvasElement>(null);
  const stand = React.useRef<HTMLElement>(null);
  const card = React.useRef<HTMLDivElement>(null);
  const scene = React.useRef<Scene | null>(null);

  const [view, setView] = React.useState<View>(() =>
    microsoft && returned(window.location.search) === '' ? 'checking' : 'password',
  );
  const [username, setUsername] = React.useState('');
  const [password, setPassword] = React.useState('');
  const [activationCode, setActivationCode] = React.useState('');
  const [code, setCode] = React.useState('');
  const [link, setLink] = React.useState<OtpLink | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  // The link on show belongs to someone Microsoft vouched for.
  const [viaMicrosoft, setViaMicrosoft] = React.useState(false);
  const [organisations, setOrganisations] = React.useState<MicrosoftOrganisation[]>([]);
  const up = useHealth(checkHealth);

  React.useEffect(() => {
    if (!microsoft) return undefined;
    let gone = false;
    void microsoft.organisations().then((found) => {
      if (!gone) setOrganisations(found);
    });
    return () => {
      gone = true;
    };
  }, [microsoft]);

  React.useEffect(() => {
    if (!canvas.current || !stand.current) return undefined;
    const s = new Scene(canvas.current, stand.current, still);
    scene.current = s;
    const resized = new ResizeObserver(() => s.measure());
    resized.observe(stand.current);
    return () => {
      resized.disconnect();
      s.destroy();
      scene.current = null;
    };
  }, [still]);

  React.useEffect(() => {
    scene.current?.setMood(open ? 'open' : view === 'checking' ? 'checking' : 'idle');
  }, [open, view, still]);

  React.useEffect(() => {
    if (!open) return undefined;
    // The page is leaving: nothing in it keeps the keyboard.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    const t = setTimeout(onOpened, still ? 0 : OPENING_MS);
    return () => clearTimeout(t);
  }, [open, still, onOpened]);

  // The session ended while the wall was still opening: back to the form, where the
  // notice says so.
  const wasOpen = React.useRef(false);
  React.useEffect(() => {
    if (wasOpen.current && !open) {
      setPassword('');
      setCode('');
      setLink(null);
      setViaMicrosoft(false);
      setError(null);
      setView('password');
    }
    wasOpen.current = open;
  }, [open]);

  // Each view starts at its first empty field; after a refusal, that is the password.
  React.useEffect(() => {
    const fields = [...(card.current?.querySelectorAll<HTMLInputElement>('input') ?? [])];
    (fields.find((f) => f.value === '') ?? fields[0])?.focus();
  }, [view]);

  // The gateway gives the authenticator link once: closing the page here loses it.
  React.useEffect(() => {
    if (view !== 'authenticator') return undefined;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [view]);

  const go = (next: View) => {
    setError(null);
    setCode('');
    setView(next);
  };
  const refuse = (message: string, next: View) => {
    scene.current?.refuse();
    setCode('');
    setError(message);
    setView(next);
  };
  const type = (set: (v: string) => void) => (e: React.ChangeEvent<HTMLInputElement>) => {
    scene.current?.touch();
    set(e.target.value);
  };

  const enter = async (totp?: string) => {
    setError(null);
    setView('checking');
    try {
      await signIn(totp ? { username, password, totp } : { username, password });
    } catch (e) {
      setPassword('');
      refuse(problem(e, 'sign-in'), 'password');
    }
  };

  // An answer is collected once: a second render must not spend it.
  const collected = React.useRef(false);
  const collect = async (totp?: string) => {
    if (!microsoft) return;
    setError(null);
    if (totp !== undefined) setView('checking');
    try {
      const answer = await microsoft.finish(totp);
      if (answer.state === 'code') {
        if (answer.wrong) refuse(WRONG_CODE, 'microsoft-code');
        else go('microsoft-code');
      } else if (answer.state === 'set-code') {
        setLink(readLink(answer.totpUri, answer.subject));
        setViaMicrosoft(true);
        if (answer.wrong) refuse(WRONG_CODE, 'authenticator');
        else go('authenticator');
      } else if (answer.state === 'asking') {
        go('asking');
      } else if (answer.state === 'refused') {
        refuse(why(answer.reason), 'password');
      }
    } catch (e) {
      refuse(problem(e, 'sign-in'), 'password');
    }
  };
  React.useEffect(() => {
    const back = microsoft ? returned(window.location.search) : null;
    if (back === null || collected.current) return;
    collected.current = true;
    // Taken off the address, so that a reload does not ask for it again.
    window.history.replaceState(window.history.state, '', window.location.pathname + window.location.hash);
    if (back === '') void collect();
    else setError(why(back));
    // Once, when the page opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const start = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activate) return;
    if (passwordLength(password) < MIN_PASSWORD) {
      refuse(`Choose a password of at least ${MIN_PASSWORD} characters.`, 'activate');
      return;
    }
    setError(null);
    setView('checking');
    let given: { otpauth?: string };
    try {
      given = await activate({ username, activationCode: activationCode.trim(), password });
    } catch (err) {
      refuse(problem(err, 'activation'), 'activate');
      return;
    }
    setActivationCode('');
    if (given.otpauth === undefined) {
      await enter();
      return;
    }
    setLink(readLink(given.otpauth, username));
    setView('authenticator');
  };

  // The code is checked against the link first: a code from the wrong entry is caught
  // here, while the link is still on the page, and costs no failed sign-in.
  const confirm = async (totp: string) => {
    if (!link) return;
    setError(null);
    if (!(await belongs(link.secret, totp, Date.now()))) {
      refuse(
        `That code is not from this account. In your app, use the entry "${link.entry}". If it is there and still does not match, your app may not support this kind of code: try another app.`,
        'authenticator',
      );
      return;
    }
    if (viaMicrosoft) {
      await collect(totp);
      return;
    }
    try {
      await signIn({ username, password, totp });
    } catch (e) {
      const status = (e as { status?: number } | null)?.status;
      refuse(
        status === 401
          ? WRONG_CODE
          : problem(e, 'sign-in'),
        'authenticator',
      );
    }
  };

  const alert = error !== null && (
    <p className="fd-msg" role="alert">
      {error}
    </p>
  );

  return (
    <div className={open ? 'fd fd-open' : 'fd'} aria-hidden={open || undefined} data-front-door={view}>
      <style>{FRONT_DOOR_CSS}</style>
      <canvas ref={canvas} aria-hidden="true" />
      <div className="fd-page">
        <header className="fd-head">
          <div className="fd-mark">
            <span className="fd-tile" aria-hidden="true">
              M
            </span>
            MIDGARD
          </div>
          <div className="fd-live" role="status">
            {up !== null && (
              <>
                <span className="fd-dot" data-down={up ? undefined : ''} />
                <span>{up ? 'Midgard is up' : 'Midgard is not answering'}</span>
              </>
            )}
          </div>
          <ModeToggle />
        </header>
        <main className="fd-main">
          <section className="fd-hero">
            <h1>
              <span className="fd-up">Decisions, not just data.</span>
              <span className="fd-up fd-d1">Inside your own walls.</span>
            </h1>
            <p className="fd-up fd-d2">
              Your data, your models and your operations in one place that you run and only your people can enter.
            </p>
          </section>
          <section className="fd-stand" ref={stand} aria-label="Sign in">
            <div className="fd-card fd-up fd-d3" ref={card}>
              {view === 'password' && (
                <form
                  className="fd-view"
                  onSubmit={(e) => {
                    e.preventDefault();
                    go('code');
                  }}
                >
                  <h2>Sign in</h2>
                  <p className="fd-sub">Use the account your administrators set up for you.</p>
                  {alert}
                  {notice !== null && error === null && (
                    <p className="fd-msg" role="status">
                      {notice}
                    </p>
                  )}
                  {microsoft && organisations.length > 0 && (
                    <>
                      {organisations.map((o) => (
                        <button
                          key={o.id}
                          className="fd-microsoft"
                          type="button"
                          onClick={() => {
                            setView('checking');
                            microsoft.leave(o.id);
                          }}
                        >
                          <MicrosoftMark />
                          {organisations.length === 1 ? 'Sign in with Microsoft' : `${o.name} with Microsoft`}
                        </button>
                      ))}
                      <p className="fd-or">or with a Midgard account</p>
                    </>
                  )}
                  <Field label="Username" value={username} onChange={type(setUsername)} autoComplete="username" />
                  <Secret label="Password" value={password} onChange={type(setPassword)} autoComplete="current-password" />
                  <button className="fd-go" type="submit" disabled={!username || !password}>
                    Continue
                  </button>
                  {activate && (
                    <div className="fd-links">
                      <button
                        type="button"
                        onClick={() => {
                          setPassword('');
                          go('activate');
                        }}
                      >
                        Activate a new account
                      </button>
                    </div>
                  )}
                </form>
              )}

              {view === 'code' && (
                <form className="fd-view" onSubmit={(e) => e.preventDefault()}>
                  <h2>Enter your code</h2>
                  <p className="fd-sub">Six digits from your authenticator app.</p>
                  <Code value={code} onType={() => scene.current?.touch()} onChange={setCode} onFull={(c) => void enter(c)} />
                  <div className="fd-links">
                    <button type="button" onClick={() => go('password')}>
                      Back
                    </button>
                    <button type="button" onClick={() => void enter()}>
                      My account has no code
                    </button>
                  </div>
                </form>
              )}

              {view === 'microsoft-code' && (
                <form className="fd-view" onSubmit={(e) => e.preventDefault()}>
                  <h2>Enter your Midgard code</h2>
                  <p className="fd-sub">
                    Microsoft has confirmed it is you. Now the six digits for Midgard from your authenticator app.
                  </p>
                  {alert}
                  <Code value={code} onType={() => scene.current?.touch()} onChange={setCode} onFull={(c) => void collect(c)} />
                  <div className="fd-links">
                    <button type="button" onClick={() => go('password')}>
                      Back
                    </button>
                  </div>
                </form>
              )}

              {view === 'asking' && (
                <div className="fd-view" role="status">
                  <h2>Your request is in</h2>
                  <p className="fd-sub">
                    Microsoft has confirmed it is you, but you do not have access to Midgard yet. Your administrators can
                    now see that you are asking. Once two of them approve it, sign in with Microsoft again.
                  </p>
                  <div className="fd-links">
                    <button type="button" onClick={() => go('password')}>
                      Back to sign in
                    </button>
                  </div>
                </div>
              )}

              {view === 'checking' && (
                <div className="fd-view" role="status">
                  <h2>Checking</h2>
                  <p className="fd-sub">Confirming it is you.</p>
                  <div className="fd-bar" />
                </div>
              )}

              {view === 'activate' && (
                <form className="fd-view" onSubmit={(e) => void start(e)}>
                  <h2>Activate your account</h2>
                  <p className="fd-sub">
                    Step 1 of 2. An administrator gave you a one-time code when your account was approved.
                  </p>
                  {alert}
                  <Field label="Username" value={username} onChange={type(setUsername)} autoComplete="username" />
                  <Field
                    label="Activation code"
                    value={activationCode}
                    onChange={type(setActivationCode)}
                    autoComplete="off"
                    mono
                  />
                  <Secret
                    label="Choose a password"
                    value={password}
                    onChange={type(setPassword)}
                    autoComplete="new-password"
                    hint={`At least ${MIN_PASSWORD} characters`}
                  />
                  <button className="fd-go" type="submit" disabled={!username || !password || !activationCode.trim()}>
                    Activate
                  </button>
                  <div className="fd-links">
                    <button
                      type="button"
                      onClick={() => {
                        setPassword('');
                        setActivationCode('');
                        go('password');
                      }}
                    >
                      Back to sign in
                    </button>
                  </div>
                </form>
              )}

              {view === 'authenticator' && link && (
                <form className="fd-view" onSubmit={(e) => e.preventDefault()}>
                  <h2>Add your authenticator</h2>
                  <p className="fd-sub">
                    {viaMicrosoft ? 'Midgard asks for a code of its own as well. ' : 'Step 2 of 2. '}Scan this with your authenticator app, then type the code it shows. Keep this page open
                    until you are in{viaMicrosoft ? '.' : ': the square is shown only once.'}
                  </p>
                  {alert}
                  <Square link={link} />
                  <Code value={code} onType={() => scene.current?.touch()} onChange={setCode} onFull={(c) => void confirm(c)} />
                </form>
              )}
            </div>
          </section>
        </main>
        <footer className="fd-foot">For authorised users. Every sign-in is recorded.</footer>
      </div>
    </div>
  );
}

/** Microsoft's four squares, as its sign-in buttons carry them. */
function MicrosoftMark() {
  return (
    <svg width="21" height="21" viewBox="0 0 21 21" aria-hidden="true">
      <path fill="#f25022" d="M0 0h10v10H0z" />
      <path fill="#7fba00" d="M11 0h10v10H11z" />
      <path fill="#00a4ef" d="M0 11h10v10H0z" />
      <path fill="#ffb900" d="M11 11h10v10H11z" />
    </svg>
  );
}

/** The gateway's own answer, asked again while the page is in view; null until known. */
function useHealth(check?: () => Promise<boolean>): boolean | null {
  const [up, setUp] = React.useState<boolean | null>(null);
  React.useEffect(() => {
    if (!check) return undefined;
    let gone = false;
    const ask = async () => {
      if (document.hidden) return;
      const answer = await check();
      if (!gone) setUp(answer);
    };
    void ask();
    const timer = setInterval(() => void ask(), HEALTH_EVERY_MS);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  }, [check]);
  return up;
}

interface FieldProps {
  label: string;
  value: string;
  onChange: (e: React.ChangeEvent<HTMLInputElement>) => void;
  autoComplete: string;
  mono?: boolean;
}

function Field({ label, value, onChange, autoComplete, mono }: FieldProps) {
  return (
    <label className={mono ? 'fd-field fd-mono' : 'fd-field'}>
      {label}
      <input value={value} onChange={onChange} autoComplete={autoComplete} autoCapitalize="none" spellCheck={false} />
    </label>
  );
}

function Secret({ label, value, onChange, autoComplete, hint }: FieldProps & { hint?: string }) {
  const [shown, setShown] = React.useState(false);
  const id = React.useId();
  return (
    <div className="fd-field fd-secret">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type={shown ? 'text' : 'password'}
        value={value}
        onChange={onChange}
        autoComplete={autoComplete}
        autoCapitalize="none"
        spellCheck={false}
        aria-describedby={hint ? `${id}-hint` : undefined}
      />
      <button type="button" aria-label={shown ? 'Hide the password' : 'Show the password'} onClick={() => setShown(!shown)}>
        {shown ? 'Hide' : 'Show'}
      </button>
      {hint && <small id={`${id}-hint`}>{hint}</small>}
    </div>
  );
}

interface CodeProps {
  value: string;
  onType: () => void;
  onChange: (code: string) => void;
  /** Called once with six digits: the code sends itself. */
  onFull: (code: string) => void;
}

function Code({ value, onType, onChange, onFull }: CodeProps) {
  return (
    <div className="fd-code">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <i key={i} aria-hidden="true" data-at={i === Math.min(value.length, 5) ? '' : undefined}>
          {value[i] ?? ''}
        </i>
      ))}
      <input
        value={value}
        inputMode="numeric"
        autoComplete="one-time-code"
        aria-label="Six-digit code from your authenticator app"
        onChange={(e) => {
          const digits = e.target.value.replace(/\D/g, '').slice(0, 6);
          onType();
          onChange(digits);
          if (digits.length === 6 && digits !== value) onFull(digits);
        }}
      />
    </div>
  );
}

/** The link as a square to scan, or as a key to type. */
function Square({ link }: { link: OtpLink }) {
  const [typed, setTyped] = React.useState(false);
  const m = React.useMemo(() => qrMatrix(link.uri), [link.uri]);
  return (
    <>
      {typed ? (
        <div className="fd-key">
          Add an account by hand, with this key:
          <code>{link.key}</code>
          Choose time-based, SHA-256, 6 digits, 30 seconds. An app that does not ask may not support SHA-256.
        </div>
      ) : (
        <svg
          className="fd-qr"
          viewBox={`-4 -4 ${m.length + 8} ${m.length + 8}`}
          role="img"
          aria-label="Square code for your authenticator app"
          shapeRendering="crispEdges"
        >
          <path d={qrPath(m)} fill="#000" />
        </svg>
      )}
      <div className="fd-links" style={{ margin: '0 0 12px', justifyContent: 'center' }}>
        <button type="button" onClick={() => setTyped(!typed)}>
          {typed ? 'Show the square' : 'I cannot scan it'}
        </button>
      </div>
    </>
  );
}
