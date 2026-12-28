# Notifications

Open the account menu → **Notifications** for your private inbox, or **Settings →
Notifications** to choose external delivery. In-app updates require no external
service. New requests, approval decisions, ready copies, problems and issue replies
have separate event selections. Members receive their own notices; administrator
approval and operational alerts use separate **Administrator alerts** destinations.
Other requesters' names and issue bodies are not included in external messages.

Supported delivery: browser Web Push, email, Discord, Slack, Telegram, Pushover,
Pushbullet, ntfy, Gotify and administrator webhooks. Each channel can be disabled independently.
Email requires an administrator-configured TLS/STARTTLS server and recipient
verification. The six-digit proof expires after ten minutes, allows five attempts
and is stored only as a keyed digest. Configuration does not send a test message;
**Send test** is an explicit action with a per-account rate limit.

Credentials are encrypted in the private application data volume and are never
returned by ordinary settings reads. Blank credential fields preserve the saved
value. Changing a destination requires entering its token again. Members can
select only fixed provider endpoints or administrator-approved ntfy/Gotify servers;
they cannot introduce arbitrary outbound URLs. HTTPS certificate verification is
required and redirects are not followed. Custom webhooks and mail-server settings
are administrator-only.

Only future events after channel activation are delivered. A bounded worker sends
at most four external-channel notices and two browser notices per pass. Confirmed transient rejections have a bounded retry;
ambiguous submissions and interrupted sends wait for review instead of being sent
again automatically. Current account/content restrictions are checked before
delivery and when opening the inbox. Inbox pages show forty notices, drawn from
the most recent ninety days with a ten-thousand-event query bound. Test suites
use mocked providers; no real recipient is contacted for verification.

## Browser notifications

In personal notification settings, choose **Enable browser notifications** and
accept the browser's permission prompt. This requires HTTPS or localhost and a
browser with Web Push support. Chrome/Chromium, Firefox, Safari and Microsoft push
service endpoints are accepted; arbitrary server addresses are rejected. A member
can link up to five browser subscriptions. Each endpoint is bound to one account.
Signing out disables that browser's subscription before ending the session.

Notifications contain only “You have a new private update.” Opening one navigates
to the same application's signed-in inbox. Titles, requester identities and issue
bodies are not sent to the lock screen. The service worker does not cache private
pages or follow notification-supplied links. Subscription capability URLs,
encryption keys and the VAPID private key stay encrypted in the private data volume;
settings return only device labels, status and the public application key.

The worker checks account/content permissions again before delivery. It does no
network work when there are no eligible new events. Sent notices are recorded to
prevent duplicate delivery. Interrupted or ambiguous browser sends are quarantined;
expired subscriptions are disabled. Delivery and operating-system display depend
on browser/platform settings. **Send test** is explicit and rate-limited.

Encryption and VAPID use [pywebpush](https://github.com/web-push-libs/pywebpush),
with standard AES128GCM payloads. Microsoft endpoints use the documented
[raw notification headers](https://learn.microsoft.com/en-us/windows/apps/develop/notifications/push-notifications/push-request-response-headers).
Provider-specific interactive message actions remain separate from Web Push.
