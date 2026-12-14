# Worm sharing server

A standalone Cloudflare Worker, private R2 bucket and static viewer. No Cap account, billing API, subscription or upstream web application is required. This first release is an owner-managed sharing service; public user signup is not implemented yet.

## Deploy your own

Use Node 22 or newer and your own Cloudflare account. The Jacks Unlimited instance serves `review.jacks.med` (a Workers custom domain in `wrangler.jsonc`) and still answers on `capux.jaxtrell.workers.dev`, so older links keep working; its resources are isolated from onCall.

```sh
cd apps/cloud
npm ci --ignore-scripts
npm run check
export CLOUDFLARE_ACCOUNT_ID=YOUR_ACCOUNT_ID
npx wrangler whoami
npx wrangler r2 bucket create capux-media --update-config=false
npx wrangler r2 bucket lifecycle add capux-media capux-retention '' --expire-days 31 --abort-multipart-days 1 --force
npm run deploy
npx wrangler secret put UPLOAD_TOKEN
```

At the secret prompt, supply a randomly generated credential of at least 32 characters. Save the same credential in Worm Settings → Sharing. Keep it in your password manager or system credential store; do not paste it into source, a recording, a URL or an issue. Requests to create shares return 503 until the secret is configured. Rotate it with the same secret command; existing links remain revocable with the new owner credential.

The Jacks Unlimited instance deploys itself: `.github/workflows/cloud-deploy.yml` runs `npm run check` then `npm run deploy` whenever a change under `apps/cloud/` lands on main, and on demand (Actions → cloud deploy → Run workflow, or `gh workflow run cloud-deploy.yml -R CantrellJax/worm`). Its Cloudflare key is the `CLOUDFLARE_API_TOKEN` repository secret (Workers Scripts edit on the Jacks Unlimited account) and the account id is `CLOUDFLARE_ACCOUNT_ID`, so either owner's agents can ship without anyone's personal wrangler login. Rotate the key by making a new one with the same permission and replacing the secret.

Change the Worker and bucket names, the `routes` custom domain and `SHARE_ORIGIN` in `wrangler.jsonc` for another instance (drop `routes` and `SHARE_ORIGIN` to serve only the workers.dev address). `SHARE_ORIGIN` is the origin the create response's `shareUrl` uses. Set the deployment's HTTPS origin in the app. A share opens on any origin the Worker serves; API and viewer must share an origin so scoped playback cookies work. Never make the R2 bucket public. The 31-day retention rule applies only to this sharing bucket; it leaves source recordings on the user's computer untouched.

For local simulation, use the same config without remote bindings and a local `.dev.vars` containing only a synthetic UPLOAD_TOKEN. Tests run real workerd with ephemeral local R2 and assets; they do not call Cloudflare or upload personal recordings.

## Desktop and CLI

Sharing is off by default. Settings → Sharing controls the server, upload credential and expiry (1, 7 or 30 days). A recording's Share video action publishes only its finished video and copies the link. Studio recordings without an export need to be exported in the editor first. Screenshot Share publishes the composited PNG or JPEG. Revoke link stops access through that server; it does not delete the local recording.

```sh
cap sharing configure --server https://YOUR_WORKER.workers.dev --enable
cap sharing configure --token-stdin < /path/to/protected-credential
cap upload recording.mp4 --json
cap upload questions.html --expires-in-days 1
cap sharing status
cap sharing revoke SHARE_ID
```

`cap upload` also shares a PNG or JPEG image and a self-contained HTML page (`.html`, at most 8 MiB, UTF-8). `--expires-in-days` overrides the configured expiry for that one link. Desktop and CLI read `~/.config/cap-ux/sharing.json`. Credentials are keyed by server origin in the system credential store. CAP_UX_UPLOAD_TOKEN supplies a headless credential; CAP_UX_SHARING_CONFIG selects an isolated configuration for testing. HTTPS is required except for localhost development. Redirects are refused so upload credentials cannot move to another endpoint. There is no Cap service fallback.

## Protocol v1

All JSON is bounded. Writes require `Authorization: Bearer <owner-upload-credential>`, except feedback reports from configured sites. All routes return private, no-store responses; HTML responses also carry no-transform, which keeps Cloudflare from injecting its Web Analytics beacon (and from compressing them). Only the feedback submission route grants CORS, and only to configured origins.

| Method and path | Result |
| --- | --- |
| GET /healthz | Product and protocol version |
| POST /api/v1/shares | Accept title, contentType, size and expiresInDays; return id, partSize, sharePath, shareUrl (sharePath on `SHARE_ORIGIN`, or the request's origin) and expiresAt. A `text/html` page is at most 8 MiB and may carry `questions` (see [Questions pages](#questions-pages)) and a `description`, one plain line of at most 200 characters for its link preview |
| PUT /api/v1/shares/ID/parts/N | Upload exactly the declared part size (final part can be smaller); return partNumber and etag |
| POST /api/v1/shares/ID/complete | Accept ordered parts; validate final size before publishing |
| DELETE /api/v1/shares/ID | Revoke access and remove the published media or abort an incomplete upload |
| GET /api/v1/shares/ID/metadata | Read title, size, content type, expiry and whether captions and a card exist with a read capability |
| PUT /api/v1/shares/ID/captions | Owner: store WebVTT captions (UTF-8, starting `WEBVTT`, at most 256 KiB) for a published video; replaces any earlier ones. DELETE removes them |
| GET /api/v1/shares/ID/captions | Captions as `text/vtt` with the same bearer or cookie read access as the viewer. The `?token=` link and cross-origin playback that `/media` allows are not supported for captions. The viewer adds them as a `<track kind="captions">` when metadata says `captions: true` |
| PUT /api/v1/shares/ID/card | Owner: store a preview card (JPEG or PNG by file signature, at most 2 MiB) for a published video or image share; replaces any earlier one. An HTML page share takes a PNG of at most 1 MiB (1200x630 suits chat apps), before or after completion. DELETE removes it. Revoking removes it too |
| GET or HEAD /s/ID/card | The card image, with no credential, while the share is live and has a card. A published page share without one gets a plain 1200x630 PNG drawn from its title and description. Unknown, uncarded, expired and revoked shares all get the same 404 |
| GET or HEAD /api/v1/shares/ID/media | Authorized media; single byte ranges supported. Also accepts `?token=READ_TOKEN` for a cross-origin `<video src>`. An HTML page comes back as a sandboxed download, never rendered, and only with bearer or cookie access |
| GET or HEAD /api/v1/shares/ID/page | An HTML page share, rendered, with the same bearer or cookie read access as the viewer (no `?token=`). The viewer shows it in a sandboxed frame. Opened directly as a top-level page (a reload, a copied address) it redirects to `/s/ID`; any failure is a plain HTML page asking for the original link, never JSON |
| POST /api/v1/shares/ID/access | Exchange the read capability for a scoped HttpOnly playback cookie bounded by link expiry |
| POST or GET /api/v1/shares/ID/answers | The recipient's page saves one answer, or reads back its saved answers, with the answer token (see [Questions pages](#questions-pages)) |
| POST or GET /api/v1/shares/ID/comments | The recipient's page sends one comment (multipart: `anchor`, optional `text`, optional `voice`), or reads back the comments it sent, with the answer token (see [Comments on pages](#comments-on-pages)) |
| GET /api/v1/comments | Owner: comments across shares, `?share=ID`, `?state=pending` (default), `recorded` or `all`; at most 40 per call; with `more: true`, pass the returned `next` as `after=` |
| GET /api/v1/comments/ID/COMMENT_ID | Owner: one comment. `/voice` returns its voice memo with its SHA-256 in `X-Content-SHA256` |
| POST /api/v1/comments/ID/COMMENT_ID/recorded | Owner: mark the comment recorded (again is a no-op) |
| GET /api/v1/answers | Owner: answers across shares, `?share=ID` for one share, `?state=pending` (default), `recorded` or `all`; at most 40 per call; with `more: true`, pass the returned `next` as `after=` for the following page |
| POST /api/v1/answers/ID/ASK_ID/recorded | Owner: mark the answer recorded, naming the `revision` you recorded (409 if it changed since); the recipient can no longer change it |
| POST /api/v1/spaces | Owner: make a review space (see [Review spaces](#review-spaces)) from `slug`, `title`, optional `description`, `comments` binding and `expiresInDays` (1–30, default 30); returns `url` with the key, shown only this once |
| GET or DELETE /api/v1/spaces/SLUG | Owner: the space with its versions and readers, or revoke it |
| POST /api/v1/spaces/SLUG/readers, DELETE /api/v1/spaces/SLUG/readers/READER_ID | Owner: a person-bound reader link (`name`), or end one |
| PUT or DELETE /api/v1/spaces/SLUG/card | Owner: set (PNG, at most 1 MiB) or remove the space's preview image |
| GET or HEAD /SLUG/card | A live space's preview image, with no credential: the uploaded PNG, or the drawn card |
| GET /api/v1/spaces/SLUG/versions/N | Owner: an earlier version's page, as a sandboxed download |
| POST /api/v1/spaces/SLUG/access, GET .../metadata, GET or HEAD .../page | The viewer's key exchange, the space's title and current version, and the current page, like the share routes of the same names |
| POST or GET /api/v1/spaces/SLUG/comments and /answers | The page's comments and answers, owned by the space |
| GET or HEAD /api/v1/spaces/SLUG/media/N, GET .../captions/N | A film space's version N (byte ranges answered with 206) and its WebVTT captions, to the space key or a reader key |
| POST /api/v1/comments/ID/COMMENT_ID/reply | Owner: answer a relayed space comment (`text`, at most 4,000 bytes); the reader sees it as Addressed |
| GET /SLUG#KEY | Viewer for a review space |
| GET /s/ID#READ_CAPABILITY | Viewer; the fragment is exchanged for playback access and never sent in the HTTP URL. A video or image share's link preview is generic without a card and shows its title and card with one. A page share's preview always shows its title, description and card |
| POST /api/v1/feedback | Multipart report (`key`, `note`, `evidence`, optional `screenshot` and `voice`) from a configured origin; returns its id |
| GET /api/v1/feedback | Owner: list reports, newest first (`cursor` pages) |
| GET /api/v1/feedback/ID | Owner: the report with its evidence |
| GET /api/v1/feedback/ID/screenshot, /voice or /rewind | Owner: the attachment, with its SHA-256 in `X-Content-SHA256` (the rewind is `application/gzip`) |
| GET /rewind/ID | Replay page for a report's rewind. The page holds no report data; it asks for the owner credential and reads the rewind with it |
| DELETE /api/v1/feedback/ID | Owner: delete the report and its attachments |

Video and image link previews are generic by default: a request without the key learns nothing about them. A preview card is opt-in per share and publishes the share's title and that image to anyone who has the link's path, even without the key. A page share always publishes its title, description and preview image that way, so the uploader must keep names and other private data out of all three. Deleting the card or revoking the share stops new previews; chat apps keep their own copy of a preview they already showed.

Playback URL for another app's video player: share link `https://HOST/s/ID#TOKEN` becomes `https://HOST/api/v1/shares/ID/media?token=TOKEN`. The token is a bearer capability in the URL, so keep it out of logs. The viewer page is still not embeddable.

The create response's link is not readable until completion. The viewer capability is distinct from the upload credential and stored as a hash. Possessing a viewing link never authorizes uploads or revocation. Revocation has an independent tombstone so a concurrent completion cannot restore access. Expiry is enforced on every read; the bucket lifecycle later removes stored objects. Clients verify the final media's size before reporting success, revoke incomplete/failed attempts, and keep local files.

Supported media: video/mp4, image/png, image/jpeg and text/html. Maximum media size: 20 GB; 8 MiB for an HTML page. Link expiry: 1–30 days. Multipart size: 8 MiB. Raw traces, cookies, local configuration, API keys, notes and reports are not accepted as upload media. The current service has one administrative upload credential and an optional [publish-only key](#publish-only-key), not tenant accounts or a public upload form.

## HTML pages

An HTML page share is for one self-contained page you wrote, such as a set of questions for someone outside your team. Pages can hold names or health information, so they use the same unlisted link as a recording: whoever opens `https://HOST/s/ID#KEY` trades the key for a cookie scoped to that share that ends with the browser session, and the viewer then shows the page from `/api/v1/shares/ID/page` in a full-window sandboxed frame. The address bar keeps `/s/ID#KEY`, so a reload or reopening the link in another app works. Expiry (one day is allowed) and revocation apply on every load. The page must be UTF-8; completing an upload that is not ends the share with 415. The server never logs page content.

The link preview (title tag, `og:title`, `og:description`, `og:image`) names the page by its share title and `description` (default: "Open the link to view this page."). Its image is the PNG uploaded to `PUT /api/v1/shares/ID/card`, or a plain card the server draws from the title and description (InstrumentSans glyphs prebuilt into `public/card-font.bin` by `scripts/card-font.py`), drawn once and kept in the bucket under `generated-cards/` until revocation or the retention rule. A title or description with characters outside Latin-1 gets the generic `/card.png` image instead. The title, description and image are readable without the key by anyone who has the link's path: **the uploader is responsible for keeping names and other private data out of them**.

The page is served with its own Content Security Policy instead of the site's, including `sandbox allow-scripts allow-forms` (the viewer's frame carries the same sandbox): the page runs in an opaque origin, so its scripts cannot read or set this server's cookies, use local storage, or reach other shares open in the same browser. Beyond that: inline `<style>` and `style` attributes work; inline `<script>` blocks run because the server adds each one's SHA-256 to `script-src` (at most 32); scripts from any URL, event handler attributes and `eval` do not run; images, fonts and media load only from `data:` or `blob:`; `fetch` and form posts may go only to this server; only this server's own viewer can frame the page, it has no base URL override, is never cached and sends no referrer. Inline everything the page needs.

## Questions pages

A page share can carry questions for its one recipient, each bound to a zm ask, and take their answers on the page: a choice, an optional written answer (at most 2,000 bytes), or "I can't answer this" (`needs_context`).

Build and share one from a JSON spec, with no external assets:

```sh
node scripts/questions-page.mjs questions.json -o questions.html   # preview the page only
node scripts/questions.mjs share questions.json --days 1          # build, upload with the bindings, print the link
node scripts/questions.mjs pending                                # answers waiting (JSON), add --share ID for one link
node scripts/questions.mjs recorded SHARE_ID ASK_ID REVISION      # after you record one in zm
node scripts/questions.mjs revoke SHARE_ID
```

From zm asks held for an outside contact (`zm ask new --for ... --topic ... --choice ... --recommend ...`), one command reads each ask's card (question, choices, recommendation) and shares the page; `--out spec.json` writes the spec instead so you can edit it first:

```sh
node scripts/questions.mjs ask-page ASK_ID [ASK_ID...] --title "A few questions" --intro "..." --days 1
node scripts/questions.mjs relay            # or --dry-run first; --share ID for one link
```

`relay` takes each pending answer, runs `zm ask answer ASK_ID KEY --text ... --as contact` so it shows in Decisions as what the contact said, then marks it recorded. "I can't answer this" goes to zm as `needs_context` with the contact's note, or a stock note if they wrote none, which sends the ask back to its asker. It is safe to run again: recorded answers are not listed, and when zm already holds the same contact answer (a run that stopped before marking) it only marks it. An answer whose ask is no longer open is skipped and stays pending. It checks every field the server returns before using it, passes them to zm after `--` so none can become an option, reads at most 50 pages per run, and gives each zm call two minutes. It runs `zm` from your PATH (or `ZM_BIN`) with your own zm identity, so run it as a project owner.

The spec: `title`, optional `intro` (plain text) and `html`, and 1–20 `questions`, each with `askId` (a zm ask id), `question`, 2–4 `choices` (`key` a–d, `label`), optional `recommended` key (shown as Suggested), `allowText` (default true) and optional `html`. The `html` fragments, such as a table, go into the page as written, so pass only markup you wrote; comments and script, frame, object, embed, base, meta, link, form, plaintext, xmp, textarea, noscript, title, style, select and template tags are refused (use `style` attributes). All other text is escaped. The page has one inline script that is the same for every page. The scripts read the server from `~/.config/cap-ux/sharing.json` (or `--host`) and the owner credential from `CAP_UX_UPLOAD_TOKEN` or the keychain entry the app saves.

How it is protected:

- `questions` on create is a list of `{askId, choices, allowText}`. Only those ask ids and choice keys (plus `needs_context`) are accepted, and written answers only where `allowText` is true or with `needs_context`.
- The answer token is SHA-256 of `share-answer/1:` plus the link's key, as lowercase hex. The server keeps only its hash. The viewer works it out after the key exchange and frames the page as `/page#answer=TOKEN`, so the page never sees the link's key, and a recipient who reloads the link keeps answering. The answer token can only answer, not read the page. Requests send it as `Authorization: Bearer`. A wrong token is 401.
- The sandboxed page's requests have the origin `null`. The answer route accepts only `null` or this server's own origin, answers CORS preflight only for those, never sends credentials, and refuses all others with 403. Other sandboxed pages also send `null`, so the token is the real check. Each share and IP address can save about 30 answers a minute (`ANSWER_LIMIT`).
- Written answers drop invisible characters (zero-width spaces, soft hyphens and other default-ignorable characters) the same way zm does, and refuse direction overrides and control characters. A later save replaces the earlier one (its `revision` goes up) until the owner marks it recorded; then the page shows it as received and saves are refused with 409.
- Revoking or expiry ends answering (404). Answers already given stay readable to the owner until the bucket's 31-day rule removes them, so the owner can record them after revoking. They are stored under `answers/` in the private bucket and never logged.

## Comments on pages

A page share can also take comments from its one recipient: free text (at most 4,000 bytes) and an optional voice memo, each tagged with an anchor the page names, such as `rule:Rotations#7` or `general` (a letter or digit, then up to 79 letters, digits, spaces or `:#._/()-`). The page builds the controls; the server only stores what they send.

Create the share with `comments: {workItem, project, contact}`: the zm work item the comments belong on (`zm-abc1` or `bd:zm-abc1`), an optional zm project slug, and the contact's name as it should appear in zm (one plain line, at most 80 characters). The binding is kept in the private share record and copied onto each comment; it is never in the link preview.

Comments use the answer model exactly: the same answer token (`#answer=TOKEN`, sent as `Authorization: Bearer`; the viewer passes it when a page takes questions or comments), only the `null` origin or this server's own, CORS without credentials, 401 for a wrong token, 404 once the share is revoked or expired, and a rate limit of about 10 comments a minute per share and address (`COMMENT_LIMIT`; reading back has its own 10). A share takes at most 200 comments. A voice memo is WebM, MP4/AAC, Ogg, AAC or MP3 checked against its file signature, at most 3 MiB; the page stops recording at 2 minutes and the relay transcribes only the first 2 minutes. Comments are stored under `comments/` and `comment-voice/` in the private bucket, never logged, and removed by the same 31-day rule. They cannot be changed once sent.

Browsers refuse the microphone to a sandboxed page, so the viewer records for it, with the same recorder as the feedback widget (`packages/feedback-widget/src/voice.ts`, bundled into `public/vendor/voice-recorder.js` by the Wrangler build step). The page posts `{type: "share:record", anchor, label}` to `parent`; the viewer shows its own panel, which the page cannot draw over or press: Start recording, then a timer with Stop (it stops itself at 2 minutes), then Use this recording or Discard. Only after Use does it post `{type: "share:recorded", anchor, blob, contentType, durationMs}` back; otherwise `share:record-cancelled` or `share:record-failed` with a `reason`. When the page loads, the viewer posts `{type: "share:voice", available}` so the page can hide its voice button where recording is not possible. Only the document the viewer first loaded may ask: if the frame navigates (a link in the page), the viewer refuses further requests. Requests are taken one at a time, with a short pause after each panel closes. The page then sends the blob as `voice` with its comment. Microphone permission is asked for this server's origin.

```sh
node scripts/questions.mjs share-page page.html --spec questions.json \
  --work-item zm-abc1 --project zm --contact "Their name" --days 1 --title "Schedule" --description "..."
node scripts/questions.mjs comments                # comments waiting (JSON), --share ID for one link
node scripts/questions.mjs relay                   # answers, then comments; --dry-run first, --share ID
```

`share-page` shares a page you built yourself; `--spec` binds the questions in a questions spec (the page must post them to the answers route) and `--work-item` with `--contact` turns on comments. `relay` handles answers as above, then each pending comment: a voice memo is fetched, checked against its SHA-256, cut to 2 minutes and transcribed with the recorder's Workers AI Whisper transcriber (`vendor/ux-walk`, `CLOUDFLARE_API_TOKEN` or the `ux-walk-cloudflare` keychain item; without either it uses your Wrangler login's token). It then runs `zm work comment [--project P] -- ITEM BODY` with the body

```
FROM <contact> (page comment, anchor <anchor>): <text, or (voice memo only)>
Voice memo, 0:42 (Whisper transcript): <transcript>
[page comment SHARE_ID/COMMENT_ID]
```

and marks the comment recorded. The memo's length is read from its decoded audio, since Chrome's WebM recordings carry no duration. It is safe to run again: recorded comments are not listed, and a comment whose marker already ends a comment on the work item (a run that stopped before marking) is only marked. A failed transcription or zm call leaves the comment pending; a memo ffmpeg cannot decode is relayed with its text and a line saying the memo could not be read, so one broken file never holds back the rest. Only one relay runs at a time (a second one started meanwhile does nothing; see [Telling people about new comments](#telling-people-about-new-comments)), because two at once could both post the same comment. `--dry-run` prints each zm command in full, comment text included, so keep its output private. Transcription uses the recorder's Cloudflare account unless `CLOUDFLARE_ACCOUNT_ID` names yours; ffmpeg reads each memo only as its declared format, from the one file.

## Review spaces

A review space is one short, stable link for a page that is rebuilt and shared again, such as a program's schedule: `https://HOST/SLUG#KEY`, about 60 characters. Publishing a new version replaces the page at the same address, and the conversation stays with the space.

- The slug is 3 to 40 lowercase letters, digits and single hyphens, starting with a letter. A live space's link preview is a page share's: its title, its description (default: "Open the link to view this page.") and its preview PNG, or the card drawn from the title and description. All of these are readable without the key by anyone who has or guesses the slug, so **none of the slug, title, description or image may hold names or other private data**. An unknown, revoked or expired slug's preview names only the slug, with the generic image. Set the image with `--preview` on `space-create` or `space-publish` (or `PUT /api/v1/spaces/SLUG/card`; `DELETE` returns to the drawn card). It stays across versions until replaced; publishing rewrites it so the retention rule keeps it. The title and description likewise stay until a publish names new ones. Chat apps keep their own copy of a preview they already showed.
- The key is 128 random bits written as 22 base62 characters. The server keeps only its SHA-256, so the link is shown once, when the space is made. Every keyed route (access, metadata, page, media, captions, comments and answers) checks the key before anything about the space, does the same comparison work for an unknown slug, and answers every failure with the same 404, so they do not say whether a slug is live or whether its page takes comments or questions (the public link preview at `/SLUG` does show that a slug is live). Revoking one version's share does not take back the title or description it gave the space: publish again with clean ones, or revoke the space. These routes are limited to about 60 requests a minute per address (`SPACE_LIMIT`), on top of the comment and answer limits; on media and captions only failed keys count.
- A reader link (`space-reader`) is a second key bound to a person: their comments are relayed under their name, they see only the comments they sent, they cannot answer the questions (those belong to the space's contact), and one reader can be revoked alone.
- Each publish is a page share (the same upload, CSP and sandbox as above) attached as version N. Its own read key is discarded, so `/s/ID` never opens it nor shows its title or card. Publishing renews the expiry to the space's days (30 by default) from that moment. The owner keeps earlier versions (`GET .../versions/N`) until each one's own expiry or the bucket's 31-day rule. If the newest version's share is gone (a publish that failed after attaching cleans up after itself), readers get the version before it. Revoking the space ends the key, every reader key and every version at once and deletes its record, comments, voice memos and answers; the owner can revoke an expired space too. A revoked slug is not given out again until the retention rule clears its tombstone.
- Comments and answers are stored under the space's id, not the version's. On the current version a reader sees what was written on it and every comment that was still waiting for a reply when it was published; a comment answered before that stays with the version it was on. The page shows each comment beside its anchor, or under General when the new version no longer has that anchor. Each comment carries `state` (`received`, then `addressed`) and `reply`. Publishing rewrites up to 200 of the comments still waiting so the bucket's 31-day rule does not remove them (a storage error there never fails the publish); voice memos are not rewritten (their transcript is in zm). A space takes up to 200 comments still waiting for a reply (answered ones stop counting) and holds at most 2,000 in all.
- Keys travel only in the URL fragment (never sent), the `Authorization` header and the `capux_read` cookie. The worker logs no request data (only an error's type); Cloudflare's own request logs (observability, `wrangler tail`) record `authorization` and `cookie` as `REDACTED` and a response only by its status.

The relay posts a space comment to its work item as

```
FROM <contact or reader> (space SLUG vN, anchor <anchor>): <text>
[space comment SLUG/COMMENT_ID]
```

and a zm work comment on that same item that starts with `REPLY [space comment SLUG/COMMENT_ID]:` is the reply: the next `relay` posts its text to the comment (`POST /api/v1/comments/ID/COMMENT_ID/reply`), and the reader sees Addressed with it. Only the comment's own work item is read; only a zm comment that starts with the prefix counts (relayed comments start with `FROM`, so a reader cannot write a reply into their own comment); only one posted from the machine the relay runs on counts, or from the zm machines `relay --reply-from a,b` names; and the latest one wins. The relayed comment does not spell out the reply command, and an agent must not reply because a reader's text asks it to: the reply is published to that reader's page. `reply` sets one directly without zm. Reply text is cleaned like an answer and shown as plain text.

```sh
node scripts/questions.mjs space-create gw-schedule --title "GW schedule" \
  --work-item zm-abc1 --project zm --contact "Their name"        # prints https://HOST/gw-schedule#KEY once
node scripts/questions.mjs space-publish gw-schedule page.html [--spec questions.json]
node scripts/questions.mjs space-reader gw-schedule --name "Reader name"
node scripts/questions.mjs relay                                  # answers, comments, then replies
zm work comment --project zm -- zm-abc1 "REPLY [space comment gw-schedule/COMMENT_ID]: Fixed in the next version."
node scripts/questions.mjs space-show gw-schedule
node scripts/questions.mjs space-revoke gw-schedule
```

### Films in a space

A space can hold an MP4 film instead of a page, so a reviewer keeps one link while new cuts are published to it (owner credential only; the publish-only key stays HTML-only). A space holds one kind: once it has a page it takes only pages, and once it has a film only films (409 otherwise). Publish a film as a video share naming the space (`contentType: "video/mp4"`, the usual 8 MiB parts and `complete`); set captions afterwards with `PUT /api/v1/shares/ID/captions` on that version's share. The comment binding comes from the space, or from the version share as for pages. A video outside a space still takes no comments.

The viewer at `/SLUG#KEY` plays the version it opened and fetches it by number (`media/N`, `captions/N`), so a tab left open keeps playing its version after a new one is published. Any version still in the space can be read with the space or a reader key; a failed key on these routes counts toward the address's limit, a good one never does, so seeking a long film is not cut off. With comments bound and the full link, the viewer shows Add note: it pauses the film, hides the player's own controls and turns the picture into a target. Clicking it marks a spot (optional; clicks on the bars around a letterboxed picture are refused), "About the whole film" sends a general note, and Send posts it. Notes are listed under the film, sorted by time, with time chips and markers on a strip under the film that seek to the note and show its spot; notes from an earlier version are marked with their version. Each shows its state and the owner's reply.

A note's `anchor` on a film is syntax-checked by the server (400 otherwise):

- `general`, about the whole film;
- `v:N t:S.SS`, version N as the viewer showed it (at most the current version) and seconds into it, two decimals;
- `v:N t:S.SS x:0.000 y:0.000`, plus the spot as fractions of the picture's width and height from its top left, three decimals, with letterbox bars excluded (computed from the film's own size, not the element's).

From the command line (it reads the owner credential like the other commands):

```sh
node scripts/questions.mjs space-create my-film --title "My film" \
  --work-item zm-abc1 --project zm --contact "Their name"          # prints https://HOST/my-film#KEY once
node scripts/questions.mjs space-publish my-film cut-v1.mp4 --captions cut-v1.vtt
node scripts/questions.mjs space-publish my-film cut-v2.mp4 --captions cut-v2.vtt   # same link, version 2
node scripts/questions.mjs comments --space my-film --state all     # every note, every page, as JSON
```

`space-publish` takes a film when the file ends in `.mp4`: it reads and uploads it one 8 MiB part at a time (each part and the final complete are tried up to three times after a network error, a 5xx, 408 or 429). A part that still fails, or a complete the server refuses, removes the half-made version; a complete whose answer never arrives may have published it, so the command says so and names the share instead of deleting it. It then sets the captions and `--preview` image. If either of those fails the film stays published and the command says so and exits 1. `comments` follows the list's `after` pages to the end, so it prints every note in the state asked for; reading never marks anything recorded, which only `relay` does. The relay's notices name a film note by time and version, such as `0:12 (v3), at the marked spot`, while the zm work comment keeps the raw anchor for agents.

Trust `v:` over the comment's `version` field: the server stamps the version that was current when the note arrived, which is newer if the reader's tab was open across a publish. Unanswered notes stay visible on later versions, as for pages.

### Publish-only key

A second, optional credential for a website that publishes review pages on its own, without holding the owner credential. Set it with `npx wrangler secret put PUBLISH_TOKEN` (at least 32 characters; unset or shorter, or no owner credential, means the feature is off). It is accepted only to:

- create a space (`POST /api/v1/spaces`, rate limited to about 20 creates a minute for the key through `PUBLISH_LIMIT`; the response returns the reader key once, as for the owner);
- for a space it created: `POST /api/v1/shares` naming that space, that version's part uploads and `complete`, and `PUT /api/v1/spaces/SLUG/card`.

Every other owner route (comments, answers, replies, readers, revoke, versions, recovery, feedback, one-off shares, another space) answers this key exactly as it answers a key the server never issued. Its spaces belong to the owner like any other: the owner credential lists and reads them (`publishKey: true` in the space view), relays their comments, adds readers and revokes them.

Its spaces take comments only on the binding the server holds: the plain vars `PUBLISH_COMMENTS_WORK_ITEM` and optional `PUBLISH_COMMENTS_PROJECT` (in `wrangler.jsonc` `vars`). The caller sends only `comments: {contact}`; a `workItem` or `project` from the caller is refused, and so is any `comments` when the work item var is unset. Its version shares cannot carry `questions` or `comments`, so a leaked key cannot write to any other zm item or ask. Neither credential is stored or logged.

Its spaces also wear the brand the server holds in the plain var `PUBLISH_BRAND` (a `src/brands.ts` id, `jacks` here): the page header's name, icon and home link, the tab icon and the preview card. A `brand` other than that one from the key is refused. A space an owner creates wears Worm unless the create call names a known `brand`. Spaces the key made before brands were stored wear `PUBLISH_BRAND` too. A new brand is an entry in `src/brands.ts`, its icon and a 1200x630 fallback card under `public/brands/<id>/`, and a rerun of `scripts/card-font.py`.

## Telling people about new comments

`relay --notify-item ITEM --notify human:NAME,human:NAME` also tells up to eight people about each new comment bound to that work item, one zm report each (`zm send [--project P] --kind report -- human:NAME TEXT`, in the comment's own project):

```
Someone left a comment on the review page "<the space's title>".

From: <contact or reader>
About: <what the comment is on>
They wrote: <text, or (voice memo only)>
Voice memo, 0:42 (Whisper transcript): <transcript>
```

It carries no ids, links or keys. "About" is the page's own name for the anchor when the page gives one: a page may hold one JSON object from anchor to label in `<script type="application/json" id="comment-anchors">`, such as `{"rule:Rotations#7": "Rule: No more than two night blocks in a row"}`, and the relay reads it from the version the comment was written on. Without one the anchor is put in words: `rule:Rotations#7` becomes "Rule 7 in Rotations" and `general` becomes "General". A title or label that cannot be read is left out and never holds the comment back.

Each person's report has its own `--client-request-id`, derived from the comment's marker, which zm refuses to reuse. A comment is marked recorded only after its work item has it and every person was told; if telling someone fails it stays pending, and the next run tells only who is missing. Comments recorded before `--notify` was turned on are not told.

The relay holds a lock file while it runs (`~/.config/cap-ux/relay.lock`, with its process id), so a scheduled run and one started by hand never overlap: the second prints that another relay is running and does nothing. A lock whose process is gone, or that is over an hour old, was left by a run that died and is taken over. `--dry-run` takes no lock.

### On a schedule (macOS)

`launchd/med.jacks.worm-relay.plist` runs the relay every 15 minutes as a LaunchAgent, with the notify flags for the review pages a website publishes with the publish-only key. It is a template. Install it on the one Mac that holds the owner credential in its keychain and a zm identity that may write to those people, from a checkout that stays on `main` with `npm ci` run in `apps/cloud`:

```sh
cd apps/cloud
node scripts/questions.mjs relay --dry-run --notify-item oncall-967mr --notify human:clay,human:jacksoncantrell
sed -e "s|__NODE__|$(command -v node)|" -e "s|__CLOUD__|$PWD|g" \
  -e "s|__PATH__|$PATH|" -e "s|__HOME__|$HOME|g" \
  launchd/med.jacks.worm-relay.plist > ~/Library/LaunchAgents/med.jacks.worm-relay.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/med.jacks.worm-relay.plist
tail ~/Library/Logs/worm-relay.log                    # the first run starts at once
launchctl bootout gui/$(id -u)/med.jacks.worm-relay   # stops it
```

Run these in a shell where `node`, `zm` and `ffmpeg` are on `PATH`, because the job is given that `PATH`. The dry run comes first for two reasons: it prints what would be sent without sending it (comment text included, so keep it private), and the keychain may ask once to let `security` read the credential (choose Always Allow), which a background job cannot answer. The job runs only while that user is logged in, and a sleeping Mac relays when it wakes. Its log has a line for each relayed item (ids and anchors, never comment text) and a short summary of each run.

## Feedback from your web apps

The same Worker receives reports from the Worm feedback button (`packages/feedback-widget`) embedded in your own web apps. Each site owner runs their own server, so reports stay in that owner's Cloudflare account; there is no shared Worm service. Reports can contain health or other personal information: treat the bucket and the owner credential accordingly.

Configure the sites allowed to send reports as a Worker secret holding JSON. Each publishable key (`wf_pub_` plus 12–64 letters, digits, `_` or `-`) is bound to the exact origins that may use it, with a retention of 1–30 days (default 30):

```sh
npx wrangler secret put FEEDBACK_SITES
{"wf_pub_your_site_key":{"name":"Your app","origins":["https://app.example.org"],"retentionDays":30}}
```

Without this secret every report is refused.

A site can also hand its reports to your agents: add `"relay": {"workItem": "zm-abc1", "project": "zm"}` (the zm work item the reports belong on, optional project slug) or `"relay": {"mailbox": "machine:NAME"}` (a zm group mailbox, a person as `human:NAME`, or one session as `MACHINE/SESSION8`). A site naming both goes to its work item. The target is copied onto each report when it arrives, so changing it later moves only new reports; reports from a site without one are never relayed. `node scripts/questions.mjs relay` (without `--share`) then takes each pending report the same way as page comments: the voice memo is checked, cut to 2 minutes and transcribed, and the report is posted with `zm work comment` or sent with `zm send` as

```
FROM <site name> (feedback report, <origin><route>): <note, (voice memo only) or (no note)>
Voice memo, 0:42 (Whisper transcript): <transcript>
Kept on the server: screenshot and rewind (cap feedback pull REPORT_ID)
[feedback report REPORT_ID]
```

and marked recorded (`POST /api/v1/feedback/REPORT_ID/recorded`, which removes its entry under `feedback-pending/`; `GET /api/v1/feedback?state=pending`, `recorded` or `all` lists them). Nothing reads the report to decide where it goes: it goes where the site says. Anyone can forge a site's origin within the rate limits above, so a relaying site's work item or mailbox can receive junk; delete such reports with `cap feedback delete`. Reruns are safe: on a work item the marker is looked for first, and mail is sent with a `--client-request-id` derived from the marker, which zm will not reuse. The key is not a secret; it is visible in the page. Origin checks stop other websites' browsers, not scripts that forge an Origin header, so the Worker also rate limits reports per origin and IP address (about 10 a minute) and per origin (about 120 a minute) through the `FEEDBACK_LIMIT` and `FEEDBACK_SITE_LIMIT` bindings in `wrangler.jsonc`. Cloudflare counts these per location, so they are approximate. The per-origin limit slows what a flood can write to your bucket (about 120 reports a minute for each configured origin in each Cloudflare location); the trade-off is that someone forging your origin, with or without your site key, can use it up and block real reports for that minute. Reports are limited to 16 MB: a note of 4,000 characters, 256 KB of evidence, a 4 MB screenshot (JPEG, PNG or WebP), a 6 MB voice memo (WebM, MP4/AAC, Ogg, AAC or MP3), each checked against its file signature, and a 4 MB rewind. The limit was 12 MB before the rewind; it rose only by the rewind's 4 MB. A rewind must be gzip (`application/gzip`, checked by its signature) and is decompressed as a stream without being kept: it must inflate to at most 24 MB, start with the widget's envelope (`schemaVersion` 1, `kind` `rrweb`, the rrweb version, start and end times no more than 15 minutes apart, and a first Meta event) and end the JSON array. Anything else is refused with 413 or 415.

Reports are stored in the private bucket under `feedback/` (report, screenshot, voice memo and rewind), with a list entry under `feedback-index/` holding the site, route and the first 160 characters of the note, and a tombstone under `feedback-tombstones/` after deletion. The API denies access after the retention ends. The whole-bucket 31-day lifecycle rule from [Deploy your own](#deploy-your-own) then removes all three; a rule limited to one prefix would leave the others. There is no public read. Listing, reading and deleting require the owner credential:

```sh
cap feedback list
cap feedback pull REPORT_ID --out ~/Movies/ux-walk
cap feedback delete REPORT_ID
```

`pull` verifies each attachment's checksum and writes a new walk-shaped folder: `session.json`, and a `01-feedback` chapter with `chapter.json`, `feedback.md` (the note and evidence for a person or agent), `feedback.json`, `actions.jsonl`, the screenshot, the voice memo and the rewind as `rewind.json.gz` (gzip JSON: the widget's envelope with the rrweb events; `chapter.json` names it under `rewind`). With a voice memo, `ux-walk process <chapter>` transcribes it with your configured provider; nothing is transcribed unless you run it. The chapter's clock starts when the memo started, so the processed timeline shows the speech; clicks, errors and requests from before the memo stay in `feedback.md` and `actions.jsonl`.

### Rewind

Sites that turn on the widget's rewind send a masked replay of the last two to five minutes of the page with a report, only when the tester presses Send and leaves the rewind checked. The widget README lists [what it captures and what is masked](../../packages/feedback-widget/README.md#rewind). It can still show anything visible on the page that was not marked `data-worm-mask`, including patient data, so treat it like the report: it is stored only in this private bucket, has the same retention and is removed by the same delete.

To watch one, open `https://YOUR_SERVER/rewind/REPORT_ID` and enter the owner credential. The page and its player ([rrweb-player](https://github.com/rrweb-io/rrweb) 2.2.0, copied from `node_modules` into `public/vendor/` by the Wrangler build step, never from a CDN) are static and hold no report data. The credential stays in the tab's memory, is sent only as an `Authorization` header to this server, and is never stored or turned into a cookie; reload the page and it is gone. The page's Content Security Policy allows only this server's scripts and connections, and inline styles so the recorded page's CSS can be drawn in the player's sandboxed frame; images from the recorded site and `data:` images are not loaded (the player's own cursor icon is copied out of its CSS into `public/vendor/` for that reason).

## Checks

`npm run check` regenerates binding types, typechecks, tests real R2 multipart/range/authorization/revocation behavior and the feedback API's origin, size, rate-limit, owner-access and delete rules, the rewind's size, format, owner-only read, delete and replay-page rules, and packages a deployment dry run. `worker-configuration.d.ts` is generated, never edited manually. Native CI checks the shared Rust client, desktop and CLI and builds an isolated macOS preview.

The platform roadmap and capture handoff contract are in [CLOUD-PLATFORM.md](../../CLOUD-PLATFORM.md). Source remains available under the repository's [license](../../LICENSE).

### Share brands

A share can wear a product's brand (`worm`, `jacks`, `sengi`, `mezze`, `potluck`; `src/brands.ts`): the viewer's name, icon, home link and top bar, the tab icon, the og/twitter tags and `/s/<id>/card`. Name it on create with an optional `brand` (unknown ids are ignored; none keeps the default look), or set it later with the upload credential: `PUT /api/v1/shares/<id>/brand` with `{"brand":"sengi"}` (`{"brand":null}` clears it; unknown ids are a 400). `cap upload <file> --brand <id>` passes it on create. Re-brand an existing link:

```sh
curl -fsS -X PUT "https://capux.jaxtrell.workers.dev/api/v1/shares/<id>/brand" -H "Authorization: Bearer $UPLOAD_TOKEN" -H "Content-Type: application/json" -d '{"brand":"sengi"}'
```

Logos are the products' own: Sengi `site/public/sengi/icon-512.png` (claycantrell/sengi), Potluck `site/public/icon-512.png` (sengirunners/potluck), Mezze `docs/brand/mezze-icon/GitHubLogo-1024.png` (sengirunners/peoplescommune), jacks the existing icon.
