# Passkeys

Lets a website's passkey request in Firefox or Zen use the desktop's own
prompt: a security key over USB or NFC, with its PIN, or a phone by QR code.
The work is done by [credentialsd](https://github.com/linux-credentials/credentialsd)
(LGPL-3.0). Tuna adds the piece between the browser and credentialsd.

It is opt-in. Only Ohio packages it so far, and a browser uses it once the
person has added the add-on.

## Turn it on

1. In Firefox or Zen, open the
   [credentialsd add-on](https://github.com/linux-credentials/credentialsd/releases/download/v0.4.0/credentialsd-helper%40iinuwa.xyz-0.2.0.xpi).
2. Choose **Continue to Installation**, then **Add**.
3. Reload the page you want to sign in to.

To turn it off, remove "credentialsd-helper" from the browser's add-ons.
Mozilla signed the add-on. The browser then uses its own support again, which
in Firefox is a security key over USB.

Chromium browsers need nothing here: they have their own prompt.

## Password managers

A password manager's add-on goes first, and the desktop's prompt is what it
falls back to. Both managers below put their script in the page after
credentialsd's, so theirs gets the request.

| Password manager | Result |
|---|---|
| KeePassXC 2.7.10, add-on 1.9.9.6 | Saves a passkey and signs in with it; the desktop prompt never shows. Cancel in KeePassXC, or KeePassXC not running, opens the desktop prompt. Turn on passkeys in the add-on's settings first. |
| Bitwarden add-on 2026.9.3 | Signed out, its page script hands the request to the desktop prompt. Signed in to a vault: not tested. |
| 1Password | Not tested. |

Apps other than browsers cannot offer a manager's passkeys. That needs
credentialsd's provider interface
([credentialsd#26](https://github.com/linux-credentials/credentialsd/issues/26)),
which is still being designed.

## How it works

```
page -> add-on -> native messaging -> tuna-passkey-host -> credentialsd -> credentialsd-ui
```

- A Flatpak browser starts the host through
  [xdg-native-messaging-proxy](https://github.com/flatpak/xdg-native-messaging-proxy),
  outside its sandbox.
- `tuna-passkey-host` (`crates/passkeys`) replaces credentialsd's Python host.
  That one writes every request and credential to
  `/tmp/credential_manager_shim.log`; this one logs no contents.
- The host calls credentialsd directly. credentialsd is made to be called by
  xdg-desktop-portal's Credential portal, which is not in a release yet.
  `patches/credentialsd` adds the host to the callers it accepts. It knows them
  by their executable, so no other program can ask, and a sandboxed app
  cannot reach it.
- The prompt names "Web Browser" because the host cannot know which browser
  asked.

When a browser uses a released Credential portal itself
([Firefox bug 1983767](https://bugzilla.mozilla.org/show_bug.cgi?id=1983767)),
drop the add-on, the host and the patch.

## Limits

- No passkeys kept on this computer (TPM) yet; credentialsd plans them.
- The add-on does not run in frames. A sign-in form framed from another site
  uses the browser's own security key support.
- A page that stops waiting does not close the prompt.
- credentialsd calls itself experimental and has had no outside security
  review. That review comes before this is on by default (#1695).

## Packaging

Install `tuna-passkey-host` in `/usr/libexec`, from `share/passkeys` the
`.json` file in `/usr/lib/mozilla/native-messaging-hosts` and the `.desktop`
file in `/usr/share/applications`, and credentialsd with the patch applied.
The patch is for commit `e6a1c980ac84880be46de3b3f6600a868c34fe11`.

A Flatpak browser also needs the preference
`widget.use-xdg-desktop-portal.native-messaging-proxy` set to `2` and
permission to talk to `org.freedesktop.NativeMessagingProxy`.

## Tests

`cargo test -p tuna-passkeys` starts the built host as a browser does, on a
private bus with a stand-in for credentialsd.

On 2027-01-01 the whole chain ran by hand in a container: Zen 1.28b (not its
Flatpak) with the signed add-on, this host, credentialsd with the patch and a
software security key in place of a USB one. A passkey was created, and its
sign-in verified, alone and with each add-on above. Another program that
asked credentialsd was refused. Not tried: Firefox, a Flatpak browser, a real
security key, a phone.
