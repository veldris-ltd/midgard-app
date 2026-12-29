# Sign in with Microsoft 365

People can sign in to Midgard with the Microsoft 365 account their organisation already
gives them. It is optional and off: a fresh install has no trace of it, and nothing in
Midgard leaves the server until it is switched on. [RF-IAM-4] [NFR-PRV-1]

Microsoft says **who** someone is. Midgard alone decides **what they may do**: roles,
clearance and purposes are given by two administrators here, and any role, group or
clearance in Microsoft's answer is ignored.

## What it changes about the server

- **It is no longer cut off.** The server has to reach `login.microsoftonline.com` on port
  443. The console's status light says `NOT AIR-GAPPED` for as long as it is on.
- **One way out, for two calls.** The gateway has no route out. It asks a small broker,
  which can reach that one name, over TLS with its certificate checked, and passes only
  the two calls signing in needs.
- **People are sent to one address.** Microsoft returns them to the `https://` address
  Midgard is published on. At any other address (the SSH tunnel, for instance) the page
  shows no Microsoft button, and passwords work as before.
- Only Microsoft's worldwide service is supported, not its national clouds.

## 1. Register Midgard in Microsoft Entra

Someone who administers your Microsoft 365 does this, in the
[Microsoft Entra admin center](https://entra.microsoft.com).

1. **App registrations → New registration.** Name it `Midgard`. Choose **Accounts in this
   organizational directory only**.
2. **Redirect URI**: the platform **Web**, and the address
   `https://YOUR-DOMAIN/api/v1/auth/microsoft/callback`.
3. From the overview, note the **Application (client) ID** and the **Directory (tenant)
   ID**. Neither is a secret.
4. **Certificates & secrets → New client secret.** Note the date it expires. Copy the
   **Value** straight into a file on the machine where you run `mg-admin`, readable by you
   alone. Do not send it in a message.
5. **Token configuration → Add optional claim → ID → `amr`.** This is how Microsoft tells
   Midgard that someone passed multi-factor authentication. Without it, Midgard refuses
   everyone, unless you add the organisation with `--no-mfa`.
6. **API permissions**: `openid` and `profile`, delegated, are all it needs. Grant
   administrator consent if your organisation requires it.
7. Recommended: in the application's **Enterprise application** properties, set
   **Assignment required** to **Yes** and assign the people who should reach Midgard; and
   require multi-factor authentication for it with a Conditional Access policy.

## 2. Open the way out

**Installed with `mg-install`.** Midgard must be published on a domain first
(`sudo mg-install publish`). Then:

```bash
sudo mg-install microsoft on
```

It prints the redirect address to use above, and checks that Microsoft answers.
`sudo mg-install microsoft` says how it stands, and `sudo mg-install microsoft off` closes
it again. In an answers file: `PUBLISH_MICROSOFT=yes`.

**On Kubernetes**, in the chart's values:

```yaml
microsoft:
  enabled: true
  origin: https://YOUR-DOMAIN
```

Your proxy must serve the console and `/api/v1/` on that one address. The broker's pod is
the only one allowed out of the cluster, on port 443 and never to a private address.

## 3. Add your organisation

One administrator asks, and a different one approves:

```bash
mg-admin microsoft organisation --gateway http://127.0.0.1:7710 \
  --admin FIRST --keystore FIRST.passkey --totp CODE \
  --id acme --name "Acme" --tenant TENANT-ID --client CLIENT-ID \
  --secret-file ./client-secret --secret-expires 2027-06-30 \
  --ceiling internal --justification "our own people"

mg-admin microsoft approve --gateway http://127.0.0.1:7710 \
  --admin SECOND --keystore SECOND.passkey --totp CODE \
  --id CHANGE-ID --subject acme
```

Then delete the secret's file. Midgard keeps the secret sealed and never shows it again.

| Option | Meaning |
|---|---|
| `--ceiling` | the highest band anyone from this organisation may hold, whatever they are given |
| `--no-mfa` | do not insist that Microsoft says multi-factor authentication was passed |
| `--midgard-code` | ask for Midgard's own one-time code as well, set up at the first sign-in |
| `--no-requests` | refuse people nobody has approved, without listing them as asking |

To change a setting, run the same command again and have it approved. Leave `--secret-file`
out to keep the present secret. Lowering the ceiling, or asking for a second factor that was
not asked for, ends the sessions of everyone from that organisation when it is approved: they
sign in again under the new settings.

## 4. Let people in

Someone new presses **Sign in with Microsoft**, and is told that their request is in. Then:

```bash
mg-admin microsoft list ...                      # who is asking, and under which id
mg-admin microsoft person --asking ID --subject j.smith --roles operator \
  --clearance internal --purposes operations --justification "joins operations" ...
mg-admin microsoft approve --id CHANGE-ID --subject j.smith ...   # the other administrator
```

Someone who already has a Midgard account keeps it: use `link --asking ID --subject NAME`
in place of `person`, and they can sign in either way.

A person is recognised by the identifiers Microsoft gives their account, never by their
email address, which can be given to someone else.

To turn someone away, `mg-admin microsoft remove --asking ID --reason "..."`. A change already
waiting to let them in is dropped with the request.

The purpose `operations` is needed to sign in. Someone who will approve human-gated actions
also needs Midgard's one-time code, so add their organisation with `--midgard-code`.

## 5. Take access away

One administrator is enough, and it takes effect at once, open sessions included:

```bash
mg-admin microsoft remove --person j.smith --reason "left" ...
mg-admin microsoft remove --organisation acme --reason "contract ended" ...
```

**Disabling an account at Microsoft is not enough on its own.** It stops the next sign-in,
but a session already open lasts until it expires, an hour at most. To end it at once,
remove the person here too. Someone with a Midgard password as well keeps that way in.
`mg-admin user remove` takes away both, and the account itself. So does an approved
`mg-admin user reset`, except that the person then gets a new password and code; link
their Microsoft account again if they should have it.

The reason is required. It is kept, sealed, with the record of the action in the state
directory's administration journal; the audit ledger says who removed what, and when.

## Looking after it

- **The client secret expires.** `mg-admin microsoft list` shows the date you gave. Make a
  new one in Entra beforehand and run step 3 again with `--secret-file`. If it lapses,
  Microsoft sign-in fails for everyone, and passwords go on working. Keep at least one
  administrator route that does not depend on Microsoft.
- **Every sign-in, refusal and change is in the audit ledger**, with the administrator who
  made it.

| The page says | Usually |
|---|---|
| Microsoft did not say it had asked for a second step | step 1.5 or the Conditional Access policy is missing |
| Midgard could not confirm the sign-in | the client secret has expired or is wrong, or the server cannot reach Microsoft (`mg-install microsoft`); the gateway's log says which |
| It took too long, or was started in another window | ten minutes passed, or cookies are blocked |
| No Microsoft button at all | the page is open at another address, or no organisation is approved |

## What it rests on

Microsoft's tokens are signed with RSA and carried over ordinary TLS. Neither is
post-quantum, unlike the rest of Midgard's identity. They prove who someone is for the few
seconds a sign-in takes; the session that follows is Midgard's own, signed with ML-DSA.
The desktop clients do not offer Microsoft sign-in yet.
