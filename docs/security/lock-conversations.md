# Lock-screen authentication conversations

The lock screen authenticates the way GNOME Shell 51's unlock prompt does
through GDM's UserVerifier: a password conversation and a fingerprint
conversation run side by side, every PAM prompt and message reaches the
prompt in order, and either service can unlock. The compositor plays GDM's
part (`crates/compositor/src/runtime/auth.rs`); the GTK shell plays
`authPrompt.js` (`crates/shell-gtk/src/lock.rs` over the
`crates/auth-prompt` state machine, which the login screen shares with
GDM's own UserVerifier as its host; see [greeter.md](../greeter.md)).

GNOME 51 sources: [authPrompt.js](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authPrompt.js),
[authServicesLegacy.js](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authServicesLegacy.js),
[authServices.js](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authServices.js),
[unlockDialog.js](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/ui/unlockDialog.js),
GDM 51 [gdm-session-worker.c](https://gitlab.gnome.org/GNOME/gdm/-/blob/51.0/daemon/gdm-session-worker.c)
and fprintd's [pam_fprintd.c](https://gitlab.freedesktop.org/libfprint/fprintd/-/blob/master/pam/pam_fprintd.c)
with [fingerprint-strings.h](https://gitlab.freedesktop.org/libfprint/fprintd/-/blob/master/pam/fingerprint-strings.h).

## Where PAM runs

GNOME Shell's unlock dialog does not run PAM itself: it opens GDM's
reauthentication channel (`Gdm.Client.open_reauthentication_channel`,
`js/gdm/userVerifier.js`) and GDM's root session worker runs `gdm-password`
and `gdm-fingerprint`. The compositor does the same whenever GDM's channel
opens for the session (`crates/compositor/src/gdm_reauth.rs`, over the GDM
client in `crates/gdm` that the greeter uses): `OpenReauthenticationChannel`
for the session user, then `BeginVerificationForUser` on the channel's
`UserVerifier`. GDM's `Info` and `Problem` become the relay's info and error
messages, `InfoQuery` and `SecretInfoQuery` its visible and secret questions
(answered with `AnswerQuery`), and only `VerificationComplete` for the
conversation's own service, timely and uncancelled, retires it authenticated;
`VerificationFailed` or `ServiceUnavailable` keep GDM's class (failed,
expired, too many tries, unavailable), and a dismissed dialog sends GDM's
`Cancel`. The password and fingerprint conversations share one channel, as
GNOME's do. GDM answers a `Cancel` by resetting the channel's session, which
stops every conversation without `ConversationStopped` (a frozen session's
temporary channel closes instead): its `Reset` ends every attempt already
sent on the channel, and after a `Cancel` nothing more goes out on the
channel until that `Reset` arrived (or the channel closed), so the next
attempt is never stopped by an earlier cancel's reset; calls on a channel go
out one at a time. Both run on the same stable owners, Slots and epochs as
below, so every ownership rule here holds for either backend, and the legacy
single-password `Unlock` answers GDM's one question itself.

Which backend runs is decided per attempt: GDM's channel when it opens; a
refusal when it does not open in a session GDM started (logind's `Service`
is a `gdm-*` service), as GNOME's unlock dialog cannot verify without it;
otherwise (no GDM: nested sessions, other display managers) the private
helper on `tuna-lock` and `tuna-lock-fingerprint`, unchanged. With
`TUNA_LOCK_TRACE` each attempt logs `lock verification backend` with its
service and backend. Tests: `crates/compositor/tests/gdm_reauth.rs` against a
GDM 51 fixture (relay and completion, selection, cancellation and its reset,
the shared channel, and a real `pam_faillock` stack); VM gate
`V-LOCK-FAILLOCK` against GDM itself, and `V-LOCK-FPRINT` against the
`gdm-fingerprint` service of the GDM installed in the VM, with an emulated
fprintd.

### Choice lists

A PAM module can offer a list through GDM (`GDM_PAM_EXTENSION_CHOICE_LIST`),
such as `pam_sss`'s "Select a certificate" for a card that holds several. The
compositor enables that extension on each channel it opens, before the
first begin (`EnableExtensions` with
`org.gnome.DisplayManager.UserVerifier.ChoiceList`). It enables `CustomJSON`
too only while web login may run (below). When the call fails (a GDM without
the extensions) the compositor logs it and verifies as before, without lists.

`ChoiceQuery` for the conversation's own service is one question of the relay,
under the same Slot, epoch, cancellation and inactivity rules as a PAM prompt.
Its answer is the key of an offered choice and goes back with `SelectChoice`,
never `AnswerQuery`; a selection grants nothing, and the PIN that follows is a
question of its own. The runtime drops a key that was not offered, a stale
sequence and an answer for another service, and the question stays; the backend
checks the key again before it calls GDM. A list nothing can answer (empty,
beyond the wire's bounds, or with a key twice) cancels GDM's conversation and
ends it as a failure, with the session locked. The single-password `Unlock`
has nobody to ask, so a list ends it the same way.

The private helper has no such list: the extension is GDM's own PAM
conversation protocol, which the helper does not advertise to its modules, so
`pam_sss` there asks its questions as plain PAM prompts, unchanged.

### Web login

SSSD offers web login (its `eidp` mechanism) through GDM's `CustomJSON`
extension on the service `gdm-switchable-auth`. The lock runs it only in a
session whose GDM channel opened, and only while `org.gnome.login-screen
enable-switchable-authentication` is on; without GDM's schema or that key it is
off. The compositor reads the setting for each channel and each begin. With it
off, a channel enables the choice list alone, as before. There is no private
helper for it, and nothing in `share/pam.d` changes.

- **Beside the password.** `AuthService::WebLogin` has its own Slot, owed
  result and backend, as fingerprint has, and shares the winner and grant path.
- **What is relayed.** An `auth-mechanisms` request of at most 64 KiB with an
  `eidp` mechanism that has a link prompt and an http or https URI, and its
  `passkey` and `smartcard` mechanisms (below). SSSD's password mechanism is
  not relayed: the lock's password runs on `gdm-password`. The parser and the
  replies are the greeter's (`crates/gdm/src/sssd.rs`).
- **Unavailable is quiet.** A missing service, a plain PAM prompt, malformed
  JSON or none of the three mechanisms ends the begin as `Unavailable`. GDM's `Cancel` stops every
  conversation of the channel, so the backend does not call it: it stops reading
  the service, and does not begin it again on that channel until a `Reset`.
  Only a cancel of the lock's own (`CancelVerification`, a new lock epoch, a
  lost shell, another service's success) sends `Cancel`.
- **Done is not a credential.** The shell answers with the offer's sequence and
  an empty answer; a stale sequence or any text is dropped. The backend then
  sends `{"authSelection":{"status":"Ok","<id>":{}}}`, and only
  `VerificationComplete` for this service unlocks, after the same connection,
  request and epoch checks as every other success.
- **Timeout.** After SSSD's `timeout` the offer cannot be answered, which the
  runtime and the backend each check. The shell is told `Unavailable`: it starts
  over if web login is on screen, and otherwise drops the choice until the next
  begin. Only an absent, null or zero `timeout` means no limit of SSSD's (the
  relay's own inactivity and total bounds still hold). One that is no whole
  number of seconds, or that the clock cannot hold, makes the web login
  `Unavailable`; it is never read as no limit. A passkey of the same request
  has no such time and stays.
- **Privacy.** The URL, code and JSON never reach a log or `TUNA_LOCK_TRACE`:
  the types that carry them have no or a redacted `Debug`, and the shell does
  not trace the text of web login's messages. The lock screen shows the URL as
  text and a QR code and never opens it.

### SSSD's passkey

GDM has one conversation on `gdm-switchable-auth`, so the passkey is offered by
the one web login begins; there is no second begin, Slot or backend, and
`BeginVerification` of `AuthService::Passkey` is not for it: that begins
[the passkey added on this computer](#a-passkey-added-on-this-computer). A request may offer a
web login, a passkey or both, as `authServicesSSSDSwitchable.js` reads it.

- **One request, one answer.** Both offers carry the same sequence, and an
  answer to one uses up every offer of the request. The runtime tells the
  backend which mechanism was answered (`pam_conversation::Offered`); neither
  infers it from the answer's text. The runtime takes a PIN only for the live
  connection, epoch and sequence, only when SSSD said the key is connected, and
  never an empty one; the backend checks the last two again.
- **The PIN.** It goes back once as `{"pin", "kerberos", "cryptoChallenge"}`
  for the mechanism's id, the last two echoed from the request. Those two and
  the id stay in the compositor: they are not on the wire, in `Debug` or in a
  trace. The PIN travels in the same wiped types as every answer.
- **Never mixed.** Login Options lists the passkey beside the pending password
  and it never takes the prompt by itself. Going to it or back from it empties
  the entry, so a typed password is never a PIN, nor a PIN the password.
- **Without the key** the prompt shows SSSD's instruction to insert it and
  nothing is answered. Back starts verification over and returns to the
  password; the fresh request says whether the key is in. As on the login
  screen, a key plugged in does not restart the prompt by itself (gnome-shell
  watches udev for it): press Back and choose Passkey again.
- **The touch.** After the PIN the prompt shows SSSD's touch instruction and
  waits. Back then starts verification over. Only `VerificationComplete` for the
  service unlocks; a failure shows GDM's generic message and stays locked.

### A passkey added on this computer

[login-passkeys.md](../login-passkeys.md) says what it is. It runs as the smart
card does: a Slot and backend of its own on GDM's service `gdm-passkey`, begun by
`BeginVerification` of `AuthService::Passkey`, with PAM's own questions.

- **Who may begin it.** Only a shell that the compositor sent `local_passkey` with
  `available: true`, which it does while the session's user has a key on the list
  and the service is installed. Any other begin is refused.
- **GDM only.** A session without GDM's reauthentication channel doesn't fall back
  to the private helper.
- **Beside SSSD's.** Login Options lists one Passkey: SSSD's while its request
  offers one, unless the local one is in use. An answer goes to the request it was
  asked by, so a PIN for one never reaches the other.

### SSSD's smart card

SSSD's `smartcard` mechanism comes with the same request and runs on the same
conversation: no second begin, Slot or backend, and `BeginVerification` of
`AuthService::SssdSmartcard` is refused. It is not GDM's own `gdm-smartcard`
(`AuthService::Smartcard`), which works as before without the offer.

- **The setting.** With `enable-smartcard-authentication` off the compositor
  drops the mechanism from the request itself; the shell is not asked. The
  request is declined only when no web login or passkey is left either.
- **What stays.** Each certificate goes to the shell as a title, a subtitle, its
  PIN prompt and whether its reader has a keypad, under a wire sequence of its
  own that no later offer of the conversation uses again. SSSD's token name,
  module name, key id, label and mechanism id stay in the compositor: not on
  the wire, in `Debug`, in a trace or in a log. As on the login screen, the
  title is the subject's common name, or the label when it has none. A request
  with more than 64 certificates, or one without a PIN prompt, does not offer
  the smart card.
- **The PIN.** It goes back once as `{"pin", "tokenName", "moduleName",
  "keyId", "label"}` of the certificate the answer named. An empty PIN is
  accepted only for a certificate whose reader takes it (`usesKeypad`), and a
  typed one only for the others; the runtime and the backend each check. Only
  `VerificationComplete` unlocks.
- **One smart card in Login Options.** While it is offered, SSSD's takes the
  place of GDM's own, unless that one is in use: then nothing switches and
  nothing restarts. It never takes the prompt by itself, and going to it or
  back from it empties the entry.
- **A keypad answers once.** Its instruction shows alone and the empty PIN goes
  out at once. Back returns to the password, and so does a prompt that starts
  over after a failure, a refused password or a suspend when it was the only
  certificate: the reader is asked again only when the user chooses the smart
  card, or puts one in while it is chosen.
- **A card in or out** starts verification over while this mechanism is chosen,
  except an insertion while its PIN is checked. Only offered, it leaves the
  password alone, and choosing it then asks SSSD anew.

A JSON request on any other service has no handler: that conversation is
cancelled and fails, locked.

GDM verifies only the session's own user: an attempt for any other name
takes the private helper. The session user is the real uid's login name,
read with the reentrant `getpwuid_r` (`unlock::session_user`), since the
password and fingerprint owner threads and the runtime look it up at once.
`getpwuid` shares one static record per process, so a lookup on another
thread could rewrite it while it was being read. In coverage run 46218930536
an owner thread read a name other than the attempt's this way, sent the
attempt to the private helper, and failed
`dismissing_the_lock_dialog_cancels_gdm_verification` with `no challenge:
Disconnected` 11 ms in. That is too early for the fixture's `Reset`, which
comes 500 ms after the cancel.

### Consecutive refusals (run 46198922339)

`V-LOCK-FAILLOCK` once recorded `[True, False, True]` for its three wrong
passwords. The second was refused, not accepted and not lost: GDM's worker
logged its `pam_unix` failure, the compositor retired that request
unauthenticated and uncancelled and sent its `Problem`, the shell logged
its denied result, `faillock --user` listed all three failures (the third
logging the lockout) and the session stayed locked throughout. The image
carried #1300's per-channel gate (merge base `610c94e1`), and
`consecutive_wrong_passwords_are_each_refused_as_their_own` drives three
wrong passwords back to back beside fingerprint cancels at seeded random
points without a lost, misattributed or hung result. The gate misread its
own evidence: it polled the serial journal while the console was still
writing the retirement receipt and parsed the truncated JSON as malformed,
failing the attempt closed. It also attributed refusals by count, not by
conversation: Escape already lifts the curtain (unlockDialog.js), so its
following Return answered the first question with the empty entry, and
text typed while a refusal showed became the next question's answer
(authPrompt.js preemptive input). The gate now reads complete lines only,
types each password into a question nothing answered yet, and counts it
refused only when that same request was answered, retired unauthenticated
and uncancelled, and denied to the shell, with four distinct requests.

### A refusal is not a refused password (run 46213539801)

`V-AUTH-FAIL-CLOSED` swapped the unlock services to `auth required
pam_deny.so` and passed on any refused conversation. `pam_deny` asks no
question, so each conversation (requests 252 to 260) was refused at its
begin. Escape cancelled the conversation the earlier "probe" keys had
begun, the Return reached the prompt on its way off, Control lifted the
curtain again, and the typed `tuna` sat in the entry as an answer no
question ever took: no password reached PAM. The claim that the correct
password is refused was unproven. The deny stack now runs `pam_unix`
before `pam_deny`, so the correct password is asked for, checked and
accepted, then refused by policy. The gate types it only into an
unanswered question of a conversation begun after the swap (one begun
before runs the real stack) and needs that request answered, retired
unauthenticated and uncancelled, and denied to the shell, with no
password-check failure logged.

## Wire (shell protocol 0.44)

`BeginVerification { service }` starts one conversation for the session's
own user; the user is never taken from the shell. `AuthEvent { request,
service, event }` carries its steps: `Info`, `Problem`, `Query { sequence,
question, secret }`, `FingerprintScan { swipe }` and `Unavailable`.
`AnswerQuery { service, sequence, answer }` answers the outstanding query
through the same never-replayed, wiped writer as `Unlock`.
`CancelVerification` stops the connection's conversations. Each begin gets
exactly one `CommandResult`, sent only after its conversation retired:
`Applied` when it unlocked the session, `Denied` otherwise. A second begin
for a service whose result is still owed is denied at once. Protocol 0.43
is reserved for the on-screen keyboard (#839).

Protocol 0.88 appends the step `ChoiceQuery { sequence, prompt, choices }`:
(key, label) pairs in the module's order, answered by `AnswerQuery` with the
chosen key. `auth_choices_valid` bounds it to 1 to 64 choices, 1024 bytes for
each key and label and 4096 for the prompt, with no key twice; decoding refuses
anything else. A shell older than 0.88 is not sent one: its conversation is
cancelled.

Protocol 0.92 appends the service `WebLogin` and the step `WebLogin {
sequence, button, message, url, code }`, answered by `AnswerQuery` with an
empty answer. `web_login_valid` bounds it to 256 bytes for the button and the
code, 2048 for an http or https URL and 4096 for the message; decoding refuses
anything else. A shell older than 0.92 cannot begin it and is sent neither.

Protocol 0.98 appends the service `Passkey` and the step `Passkey { sequence,
key_connected, init_instruction, pin_prompt, pin_attempts, touch_instruction }`
on web login's request, answered by `AnswerQuery` of `Passkey` with the PIN. It
is sent before the request's `WebLogin`, or before `Unavailable` of `WebLogin`
when the request has none. `passkey_valid` bounds each text to 4096 bytes and
wants the one shown first (the PIN's prompt, or the instruction to insert the
key) not empty; decoding refuses anything else. A shell older than 0.98 is sent
nothing of it and still gets web login.

Protocol 0.103 appends the service `SssdSmartcard` and the step `SssdSmartcard {
certificates }`, each a `SmartcardCertificate { sequence, title, subtitle,
pin_prompt, uses_keypad }`, on web login's request and before its `Passkey`.
`AnswerQuery` of `SssdSmartcard` names one certificate's sequence and carries
the PIN, or nothing when it `uses_keypad`. `sssd_smartcard_valid` bounds it to
64 certificates, 1024 bytes for a title or subtitle and 4096 for a prompt, which
is not empty, with no sequence twice; decoding refuses anything else. A shell
older than 0.103 is sent nothing of it and still gets the others.

## Password conversation

The private PAM helper runs the `tuna-lock` service through
`Backend::begin_conversation` under the common unlock Slot
(`MethodKind::PamConversation`), so it excludes the legacy `Unlock` path and
any unretired helper. Each PAM batch is relayed one question at a time with
a fresh wire sequence; Info and Error messages are forwarded and answered
empty; the batch is submitted only when every question has its own answer.
A stale or foreign answer is wiped and dropped. Nothing decides from prompt
text: a PIN or code after the password is another question, never the
password again.

The admitted policy is 30 s per backend phase and 15 minutes in total. The
relay's 120 s inactivity watch matches GNOME's unlock-dialog idle timeout;
real seat key and button input to the locked session counts as activity,
as GNOME's idle monitor does. A failed conversation that was not cancelled
reports GDM's `gdm-password` message ("Sorry, password authentication
didn’t work. Please try again.") before its denial. `Unavailable` is only
sent for permanent refusals (no backend or user, a quarantined Slot, no reader
or prints); after a password `Unavailable` the shell keeps the single-password
`Unlock` path. A begin refused because a previous attempt is still retiring, and
every cancellation the compositor starts itself (lock-epoch change such as
suspend, origin loss), end with a plain `Denied` that the shell may retry.
The shell never replays an answer it held for such a conversation (typed
before PAM asked): the restarted conversation asks for fresh input, as the
single-password `Unlock` is denied and never resubmitted. The cancelled
helper's retirement writes the same `lock authentication owned retirement`
receipt as the single-password worker, and the `auth_owner` snapshot names
the conversation's Slot attempt, so the VM lanes bind it the same way.

## Smart-card conversation

GNOME runs `gdm-smartcard`: `pam_sss` asks for the card's PIN, then the
service's account stack decides. The compositor runs it on its own PAM
service, `tuna-lock-smartcard` (`share/pam.d/tuna-lock-smartcard`:
`auth required pam_sss.so require_cert_auth`, `account include login`; owner review needed,
it is login policy), through the password conversation's relay: the PIN
prompt reaches the shell as a hidden `Query` and every message as `Info` or
`Problem`, one at a time. Because it shares that relay, it shares the common
Slot (`MethodKind::PamConversation`), so it excludes the password service
while it runs and every ownership rule above applies unchanged. The
compositor enforces `org.gnome.login-screen enable-smartcard-authentication`
itself. A failed conversation shows GDM's smart-card message. `require_cert_auth` keeps the service from falling
back to a password (which would skip `login`'s lockout); sssd must allow the
service with `pam_p11_allowed_services = +tuna-lock-smartcard` as well as
`pam_cert_auth = True`, or the service is refused. In a session GDM started
it runs on GDM's `gdm-smartcard` through the shared channel
(`Reauth::smartcard`, its own owner `Backend::live_smartcard`), never on
`gdm-password`.

The user chooses it: as in GNOME 51's `authServicesLegacy.js` the smart card
is a selectable mechanism beside the password, listed by the lock screen's
Login Options (`authMenuButton.js`) when GDM's setting exists and is on. The
password is the first mechanism of every prompt. Choosing another one cancels
both running conversations and begins again once they retired, and drops
everything typed or held for the last mechanism: a password never answers a
PIN question, nor a PIN a password question. Only the password takes input
before its question; the smart card's entry stays shut until PAM asks.
gsd-smartcard's tokens (`crates/auth-prompt/src/smartcard.rs`) restart a
chosen smart-card conversation when a card comes or goes, except on an
insertion while a PIN is being checked; pulling the card cancels the check.

While the smart card is the chosen mechanism the clock's hint is GNOME's
"Insert smartcard" (`authServices.js` `RoleProperties`, `unlockDialog.js`
`selectAuthHint`) in place of "Swipe up" or "Click or press a key". Going back
to the clock keeps it; the next prompt, which begins with the password, clears
it, and so do the fallback from an unavailable card and the end of the lock.
It is text only: it starts no conversation and does not say whether a card is
in the reader.

`PAM_AUTHINFO_UNAVAIL` (no card, or sssd refuses the service), `PAM_MAXTRIES`
(a blocked card) and a refusal that asked nothing (no such PAM service) are
`Unavailable`: the shell then returns to the password with GDM's smart-card
message. GNOME leaves its prompt without a question there until another
mechanism is chosen. Any other failure, a wrong PIN included, asks again.

On GDM's channel a card with several certificates first offers them as a list
([above](#choice-lists)). The lock prompt shows it in the entry's place with
the widget the login screen uses (`crates/auth-prompt/src/choice_list.rs`): the
first row has the focus, Up and Down move, Return chooses, and Escape cancels
as at any question. Text typed before the list is dropped, so it becomes
neither the selection nor the PIN.

## Fingerprint conversation

GNOME runs `gdm-fingerprint`: `pam_fprintd` plus that service's account
stack. The compositor does the same (#1162 F5): through GDM's channel on
`gdm-fingerprint` when GDM runs the session (above), otherwise as a PAM
transaction on its own service, `tuna-lock-fingerprint`
(`share/pam.d/tuna-lock-fingerprint`: `auth required pam_fprintd.so`,
`account include login`, installed beside `tuna-lock`), in its own private
helper. Either way it has its own stable owner (`Backend::live_fingerprint`,
so it runs beside the password conversation) and its own Slot
(`MethodKind::Fingerprint`). Both stacks run `pam_authenticate` then
`pam_acct_mgmt`, so an expired or locked account or `pam_access` refuses a
finger exactly as it refuses a password; a match alone never unlocks.
Modules that keep root-owned state, such as `pam_faillock`'s tally, apply
where root runs the stack: in GDM's worker, not in the private helper. The
attempt retires only when its backend has retired, like the password
conversation's.

Before PAM runs, a probe off the loop reads
`org.gnome.login-screen enable-fingerprint-authentication` afresh (the
compositor enforces it; the shell's choice is not trusted; without GDM's
schema the key's default, on, applies) and asks fprintd whether a reader is
present, the user enrolled a print, and the reader's `scan-type`. It never
claims the reader. Without any of them the service is unavailable.

pam_fprintd's conversation drives the UI as in GNOME 51's
`authServicesLegacy.js`: an info message ("Place your finger on the
fingerprint reader", "Verification timed out") is only the cue for
`FingerprintScan`, GNOME's own "(or place finger on reader)" or "(or swipe
finger across reader)" hint by scan type; an error message ("Failed to match
fingerprint", retry statuses) is a `Problem`. A question has no place in this
conversation and cancels it. pam_fprintd makes up to `max-tries` (3) scans of
at most `timeout` (30 s); the policy gives a backend phase 60 s, and the
relay's 120 s inactivity watch bounds the whole conversation, since nothing
in it is user input.

The helper reports GDM's failure classes (`pam_helper::Refusal`), and the
compositor answers as GDM 51's session worker does: `PAM_MAXTRIES` is GDM's
max-tries message, then the service becomes unavailable
(`TOO_MANY_RETRIES`; the shell keeps the password prompt as it is and
begins fingerprint again only after the next reset or a return to the
clock, gnome-shell 51 `authServices.js` `_canRetry`); `PAM_AUTHINFO_UNAVAIL`
(a timed-out scan, no prints) is service-unavailable; `PAM_ACCT_EXPIRED` and
`PAM_AUTHTOK_EXPIRED` are "Your account was given a time limit that’s now
passed."; any other failure is "Sorry, fingerprint authentication didn’t
work. Please try again." Both of the last two end with a plain denial, so
the shell resets the prompt. GDM itself skips `pam_acct_mgmt` for
reauthentication; Tuna runs it for both services, as `tuna-lock` always did.

GNOME bounds nothing across fingerprint conversations on the unlock screen.
The compositor does: a lock epoch admits three failed fingerprint
conversations (one that relayed a rejected scan, or that PAM refused), so a
shell restarting the service can get at most three times `max-tries` scans
per lock; after that fingerprint is unavailable until the next lock, and the
password is unaffected. A fingerprint helper that does not retire leaves the
service refused for the life of the compositor.

## Grant

A success becomes a pending winner; the other conversation is cancelled.
The grant happens only when the common Slot has no live attempt (a
cancelled password helper must retire first), the origin connection and
request are still owed and live, the lock epoch is unchanged, and the epoch
compare-and-swap in `Slot::grant` succeeds. Every prompt is also rechecked
against the epoch and origin before it is sent; an epoch change (manual,
idle or sleep lock), origin loss or unlock cancels the conversation.

## Evidence

- `crates/compositor/tests/auth_owner_runtime.rs`
  `actual_main_runtime_pam_conversation_relay`: the actual nested runtime,
  private helper and controlled multi-prompt module (visible question,
  distinct secret, info, error, separate PIN); stale sequence, wrong PIN,
  cancellation and a second conversation stay locked; fresh answers unlock.
  At the parental limit right answers and logind's `Unlock` (a stub on a
  private bus) are refused.
  Run by `scripts/tuna-auth-owner-ci-proof`.
- `crates/compositor/tests/auth_owner_runtime.rs`
  `actual_main_runtime_fingerprint_through_pam`: the actual runtime, the
  fingerprint helper and a pam_fprintd-like controlled module behind a
  private-bus fprintd probe; a match on an expired account is refused with
  GDM's account message, max tries and a timed-out scan end the service as
  GDM does, the fourth failed conversation is refused before PAM runs, the
  password still unlocks, and a match on a new lock unlocks.
  `actual_main_runtime_fingerprint_setting_enforced`: with
  `enable-fingerprint-authentication` off the compositor refuses the service
  itself and PAM never runs.
- `crates/compositor/tests/pam_helper.rs`: the actual helper reports
  `Refusal::{Expired, MaxTries, Unavailable, Failed}` for the fingerprint
  shapes, and an expired account never authenticates after a match.
- `crates/compositor/src/fprintd.rs` unit tests: the probe (reader,
  enrolled prints, scan type) against the private-bus fprintd stub.
- `scripts/tuna-lock-auth-proof`: the nested GTK lock screen against a
  pam_wrapper `tuna-lock` stack (pam_matrix password, then a one-time code),
  a `tuna-lock-fingerprint` stack (`scripts/lib/tuna-pam-fprint.c`,
  pam_fprintd's loop, then an account stack the proof expires for
  G-LOCK-AUTH-FPRINT-EXPIRED) and an emulated fprintd on a private system
  bus. G-LOCK-AUTH-METHOD checks that the prompt names fingerprint as a
  background method only while its reader waits, and G-LOCK-OTHER-USER that
  "Log in as another user" switches to GDM's login session (a mocked logind
  seat, `scripts/lib/tuna-seat-mock.py`) and leaves this one locked.
  G-SWITCH-USER-LOCK checks that Switch User… in the power menu switches
  only after the compositor's lock, and not at all when that is late.
  `scripts/tests/test_tuna_lock_auth_fixtures.py` proves the fixtures.
- `scripts/tuna-vm-lane` V-SLEEP-AUTH-FAIL-CLOSED and V-AUTH-FAIL-CLOSED
  (marlin-vm, KVM, CI only): a real delayed PAM helper of an open
  conversation is cancelled and physically retired by real S3 without
  unlocking, and a real `pam_unix` then `pam_deny` stack refuses the
  correct password that answered its question.
- `scripts/tuna-vm-lane` V-LOCK-FPRINT (marlin-vm, KVM, CI only, source-built
  image; `scripts/lib/vm_lock_fprint.py`): GDM's session worker, the
  `gdm-fingerprint` stack of the GDM package installed in the VM and the real
  `pam_fprintd.so` from the test layer's `fprintd` package, against an emulated
  fprintd and reader (ADR 0008). In marlin-vm that GDM is the pinned native
  candidate (51.1.1), not the GDM the image shipped; the evidence records the
  service file's owner and sha256. The
  worker, not the compositor or the private helper, holds the reader; a finger
  that does not match stays locked and is asked again, a finger that matches
  unlocks with no password typed, and without enrolled prints nothing claims
  the reader and the password unlocks. Around the first match, the login
  keyring the password login unlocked stays unlocked in the same daemon with
  no prompt; the gate never locks it. An fprintd that vanishes mid-scan (the
  mock stopped, the real service still masked) leaves the session locked and
  the password unlocks; the returned mock is verified against on the next
  lock. That is not a USB reader unplugged.
- `scripts/tuna-vm-lane` V-LOCK-SMARTCARD-UNCONFIGURED (marlin-vm, KVM, CI
  only, source-built image; `scripts/lib/vm_lock_smartcard.py`): the image
  carries tunaOS's `/etc/pam.d/gdm-smartcard` (tunaOS#6149: `pam_sss.so` with
  `require_cert_auth`) and no sssd is configured. The gate proves the lock fails
  closed on it, with nothing emulated: Smartcard chosen by keyboard in Login
  Options runs in GDM's worker, where `pam_sss` asks to insert a card; what is
  typed there unlocks nothing, the card ends unavailable and is not tried
  again, the session stays locked and the password unlocks. It proves no
  smart-card unlock.
- `scripts/tuna-vm-lane` V-LOCK-SMARTCARD-UNLOCK (`marlin-vm-smartcard`, KVM,
  CI only, pinned `marlin:tuna-testing` digest;
  `scripts/lib/vm_lock_smartcard_unlock.py`): the installed `gdm-smartcard`
  with a real sssd and an emulated card and reader. A wrong PIN stays locked
  and the card's PIN unlocks without the account password (run 52698903219).
- `scripts/tuna-vm-lane` V-LOCK-KEYRING (marlin-vm, KVM, CI only;
  `scripts/lib/vm_lock_keyring.py`): the login keyring with the real
  GDM, `pam_gnome_keyring.so` and `gnome-keyring-daemon`. It runs on the
  source-built image, and is wired for the published image from the first
  release whose harness contains it; no published run has happened yet.
  GDM's password login
  leaves it unlocked; locked over D-Bus, it stays locked with the session, one
  wrong password opens neither, and the right one opens both without a prompt.
  The unlock is the module's auth phase in GDM's reauthentication worker: it
  sends the password to the running daemon at `$GNOME_KEYRING_CONTROL/control`,
  else `$XDG_RUNTIME_DIR/keyring/control` (gnome-keyring 51.1
  `pam/gkr-pam-module.c` `get_control_file`, `unlock_keyring`), and needs no
  session phase. GDM starts that worker with the login worker's PAM environment
  (GDM 51.1 `daemon/gdm-session-worker.c` `reauthentication_request_new`),
  which has `XDG_RUNTIME_DIR` from `pam_systemd`. Tuna sends nothing to the
  keyring itself.

- `scripts/tuna-vm-lane` V-LOCK-USER-SWITCH (marlin-vm, KVM, CI only;
  `scripts/lib/vm_lock_user_switch.py`): Switch User… locks the session and
  goes to GDM's login window. The same user's password is verified there over
  GDM's re-authentication channel; a wrong one leaves the session locked and
  the right one returns to the same logind session and compositor, unlocked.
  It runs on the source-built image, and is wired for a published image that
  ships the Tuna greeter ([greeter.md](../greeter.md)), from the first release
  whose harness contains that; no published run has happened yet.
- `scripts/tuna-vm-lane` V-LOCK-SECOND-USER (marlin-vm, KVM, CI only,
  source-built image; `scripts/lib/vm_lock_second_user.py`): a second account
  logs in at that login window while the first session stays locked, then
  switches back. Its password does not unlock the first session; the first
  user's does.
- `crates/compositor/tests/auth_owner_runtime.rs`
  `actual_main_runtime_smartcard_through_pam` (emulated `pam_sss`, no sssd,
  reader or card): the actual runtime and private helper; no card, a blocked
  card and a stack that asks nothing are unavailable; a wrong PIN, the
  password as PIN, an expired account, a cancel, a lost connection and an
  answer for the password service stay locked; the PIN unlocks.
  `actual_main_runtime_smartcard_setting_enforced`: with
  `enable-smartcard-authentication` off the compositor refuses the service.
- `crates/compositor/tests/gdm_reauth.rs`
  `a_smart_card_verifies_on_gdms_smartcard_service`: the GDM fixture sees
  `gdm-smartcard` only.
- `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-SMARTCARD and
  G-LOCK-AUTH-SMARTCARD-REMOVED: Login Options, the PIN prompt and the card's
  removal in the nested GTK lock screen, with an emulated `pam_sss`
  (`scripts/lib/tuna-pam-smartcard.c`) and gsd-smartcard
  (`scripts/lib/tuna-smartcard-mock.py`).
- `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-SMARTCARD-HINT (the same emulated
  card): the clock's hint before the choice, after Escape and after the next
  password prompt. `crates/shell-gtk/src/lock_curtain.rs`
  `the_hint_follows_touch_mode` checks its precedence, and
  `crates/shell-gtk/src/lock.rs` `actual_gtk_login_options_choose_the_smart_card`
  the text on real GTK widgets, a later monitor's included.
- `crates/compositor/tests/gdm_reauth.rs` (emulated GDM and card):
  `the_locks_channel_enables_custom_json_only_with_the_setting`;
  `a_certificate_is_chosen_from_gdms_list_before_the_pin`;
  `an_open_choice_list_stays_locked_without_an_offered_key` (an unoffered key,
  a stale answer, a cancel and GDM's own reset);
  `an_empty_choice_list_fails_the_conversation`;
  `a_gdm_without_extensions_still_verifies`. The runtime's own check is
  `a_choice_list_takes_only_an_offered_key_for_its_own_question`.
- `crates/shell-gtk/src/lock.rs`
  `actual_gtk_choice_list_sends_the_chosen_key_once`: the list's rows, focus
  and single answer on real GTK widgets.
- `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-CHOICE-LIST: a second nested
  session against an emulated GDM (`scripts/lib/tuna-gdm-mock.py`) whose card
  holds two certificates: Escape selects nothing, the keyboard selects the
  second, and only the PIN after it unlocks.
- `crates/compositor/tests/gdm_reauth.rs`, web login on the emulated GDM:
  `a_web_login_unlocks_only_once_it_was_approved`;
  `a_cancelled_expired_or_stale_web_login_stays_locked`;
  `an_unavailable_web_login_leaves_the_password_alone` (no `Cancel`, no second
  begin, an unusable `timeout` among the cases);
  `an_abandoned_web_login_begins_again_after_gdms_reset`;
  `web_login_needs_the_setting_and_gdm`;
  `a_json_request_on_another_service_fails_its_conversation`. The runtime's own
  check is `a_web_login_takes_only_done_for_its_own_offer_in_time`.
- `crates/shell-gtk/src/lock.rs`
  `actual_gtk_web_login_replaces_the_entry_and_done_answers_once`: the button,
  the dialog, Cancel and Done on real GTK widgets.
  `actual_gtk_web_login_dialog_fits_small_outputs`: the lock window never needs
  more than a 1280x800, 1280x720 or 400x300 output with the dialog up, and
  Cancel and Done scroll into view with the focus.
- `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-WEB-LOGIN (emulated GDM and SSSD,
  ADR 0008): Login Options, the dialog, Cancel, Done before the approval stays
  locked, Done after it unlocks. G-LOCK-AUTH-HYGIENE checks that the URL and
  code are not in the session's log. An expired offer and the setting changed
  while a session runs are not driven there.
- The passkey: `crates/compositor/tests/gdm_reauth.rs`
  `a_passkey_unlocks_only_with_the_right_pin`,
  `a_cancelled_empty_stale_or_keyless_passkey_stays_locked` and
  `a_passkey_and_a_web_login_share_one_request_and_one_answer`; the runtime's
  own check `a_passkey_takes_only_a_pin_for_its_own_offer`;
  `passkey_requires_minor98_and_is_never_begun` in `control.rs`; the prompt's
  tests in `crates/auth-prompt/src/lib.rs`, among them
  `a_passkey_pin_and_the_typed_password_never_mix`; on real GTK widgets
  `actual_gtk_passkey_asks_for_the_key_the_pin_and_the_touch`; and
  `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-PASSKEY (emulated GDM, SSSD and
  key, ADR 0008): the instruction without the key, Back, the PIN sent once, the
  touch instruction still locked, the touch unlocks.
- SSSD's smart card: `crates/compositor/tests/gdm_reauth.rs`
  `an_sssd_smart_card_unlocks_only_with_the_right_pin`,
  `a_cancelled_empty_stale_or_wrong_certificate_answer_stays_locked`,
  `a_smart_card_shares_one_request_and_one_answer_with_the_others` and
  `the_smart_card_setting_drops_only_the_smart_card`; the runtime's own check
  `an_answer_is_only_for_the_mechanism_and_certificate_it_names`;
  `sssd_smartcard_requires_minor103_and_is_never_begun` in `control.rs`; the
  prompt's tests in `crates/auth-prompt/src/lib.rs`, among them
  `a_smart_card_pin_and_the_typed_password_never_mix` and
  `a_keypad_answers_once_and_does_not_loop`; on real GTK widgets
  `actual_gtk_sssd_smart_card_lists_its_certificates_and_asks_the_pin`; and
  `scripts/tuna-lock-auth-proof` G-LOCK-AUTH-SSSD-SMARTCARD (emulated GDM, SSSD
  and card, ADR 0008): one Smartcard in Login Options, the list, Back, a wrong
  PIN stays locked, the second certificate's PIN unlocks. A keypad, a card put
  in or pulled and the setting off are not driven there.

Not covered: real readers and the
real fprintd daemon, real smart cards, sssd and PIN pads, a choice list from a
real GDM, web login through a real GDM, sssd or identity provider, a passkey
through a real GDM and sssd or with a real FIDO2 key, SSSD's smart card
through a real GDM and sssd or with a real card or keypad, SSSD's password
mechanism (not relayed on the lock), a login keyring locked before a
fingerprint unlock (V-LOCK-FPRINT, with fprintd and the reader emulated,
covers only one already unlocked), the login keyring after a smart-card, web
login or passkey unlock or without GDM (the private helper), and installed PAM
stacks, the keyring's among them, on the published image.
