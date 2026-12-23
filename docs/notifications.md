# Notification content and limits

What the shell accepts in a notification, for people writing senders.
The parity evidence is in the [parity ledger](parity-ledger.md) rows
P-NT-01, P-NT-02, P-NT-03 and P-NT-06.

## Body markup

`org.freedesktop.Notifications` advertises `body-markup`. A `Notify` body is
sanitized (`crates/shell-host/src/body_markup.rs`) before a banner or a date
menu card draws it:

| Sent | Shown |
|---|---|
| `<b>`, `<i>`, `<u>`, without attributes | Bold, italic, underlined |
| `<a href="...">`, with that one quoted attribute and an `http://`, `https://` or `mailto:` target without spaces or control characters | A link; a click opens it with the default app and does not activate the notification |
| `<img ...>` | Nothing. The source is never read or fetched, and the `alt` text is not shown |
| `&amp;` `&lt;` `&gt;` `&quot;` `&apos;`, and numeric references except to control characters | The character |
| Anything else: other tags, attributes or link targets, unbalanced or crossing tags, a link inside a link, other entities, a bare `<` or `&` | Literal text |

Tag names may be in either case. In a collapsed group, links work once the
group is expanded. The lock screen and screen readers get the same body as
plain text, without its tags.

A sender whose `Notify` body is plain text (a file name, an app name) must
escape it when `GetCapabilities` lists `body-markup`: `&` as `&amp;`, `<` as
`&lt;` and `>` as `&gt;`, or a tag or entity in it is read as markup. The
summary and the action labels are always plain text and are not escaped.
Tuna's own `Notify` senders do this: the uninstall notices
(`crates/shell-gtk/src/app_remove.rs`), `tuna-crash-agent` and the Files
Tailscale extension.

Bodies from `org.gtk.Notifications` and the notices the shell files itself
are plain text: a tag in them is always shown as typed.

## Limits

| What | Limit | Beyond it |
|---|---|---|
| Body | 16 KB (16384 bytes) as sent, tags included | Cut at a character boundary, then sanitized: a tag whose end was cut off is literal text |
| Nested markup | 16 levels | Deeper tags are literal text |
| App name, summary, action label | 1024 bytes each | Cut at a character boundary |
| Icon, desktop entry, action key, sound | 4096 bytes each | Dropped |
| Actions | 8 | The rest are dropped |

The `image-path` and `image-data` hints are not read, and nothing in a
notification makes the shell download anything.
