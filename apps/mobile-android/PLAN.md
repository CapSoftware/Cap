# Cap for Android: iOS audit and build plan

Draft, 30 November 2026. This file is the whole of this branch: an audit of the iPhone app and a plan for a native Android app at feature parity. There is no Android code yet. It is opened as a draft to ask the Cap maintainers whether they want an Android app at all (Part 4, Q1). No Android code is proposed until they answer.

Repo state audited: main at 5a1b9c73a (2026-11-29, "Merge pull request #4647 from CapSoftware/fix/linux-mic-false-disconnect").

## How to read this

- Paths are repo-relative. To keep tables readable these prefixes are used: [A] apps/mobile-ios/Cap/App, [F] apps/mobile-ios/Cap/Features, [D] apps/mobile-ios/Cap/DesignSystem, [K] apps/mobile-ios/CapKit/Sources/CapKit, [B] apps/mobile-ios/CapBroadcast, [W] apps/mobile-ios/CapWidgets, [C] apps/mobile-ios/Config, [P] apps/mobile-ios/Cap.xcodeproj/project.pbxproj, [T] apps/mobile-ios/CapKit/Tests/CapKitTests, [U] apps/mobile-ios/CapUITests. "route.ts" means apps/web/app/api/mobile/[...route]/route.ts. "Mobile.ts" means packages/web-domain/src/Mobile.ts.
- UNCONFIRMED means the code that was read does not settle it. Nothing marked UNCONFIRMED should be built on without checking.
- Element-level detail (every string, size, animation and gesture constant) is in four audit notes that are kept out of this branch to keep it to one file: ios-ui-a.md (auth, home, settings, analytics, design system, shell), ios-ui-b.md (Cap detail, player, recorder, upload, editor, broadcast extension, Live Activities), ios-tests-config.md (tests, fixtures, project config, CI, history) and web-api.md (server side). References such as "A section 2.7" or "B section 4.4" point into ios-ui-a.md and ios-ui-b.md. Part 1 here is the map; the notes are the territory, and can be added to the branch if a reviewer wants them.
- Re-checked directly against the code after the audit notes were written: route.ts:563-592 (one mobile key per user), route.ts:820-832 and Mobile.ts:201-204 (push token schema), route.ts:3016-3024 (view tracking strings), route.ts:3441-3444 and :3485-3487 (upload source tag), route.ts:3556-3566 (recording metadata), route.ts:3630-3741 (recording completion), apps/web/lib/mobile-events.ts:15-28 and :52-62 (user agent and platform), Mobile.ts:18-34, :47-95, :233-239 and :1139-1150, .github/workflows/ci.yml:84-88 and :144-150, biome.json:3-21, the removed Expo app (git show ea1372851), the CapKit sources and Config plists, Theme.swift and the three colour sets. Line ranges that the audit notes mark "area" are approximate and are flagged where used.

## 0. Key findings

1. The iOS "widgets" are not widgets. [W]/CapWidgetsBundle.swift:5-9 contains two Live Activities (upload progress and screen recording) and nothing else: no home screen, lock screen or Control Centre widget. The Android counterpart is ongoing notifications (Live Updates on Android 16 and later). A Glance home-screen widget would be new scope beyond parity.
2. One mobile API key per user. createMobileApiKey deletes every auth_api_keys row with source "mobile" for the user before inserting the new one (route.ts:563-592). Signing in on Android signs the same user out of their iPhone, and the other way round. Desktop allows 20 keys (apps/web/app/api/desktop/[...route]/session.ts:111-165).
3. Push cannot work on Android without server work. The token schema only accepts 32 to 200 hex characters and environment "sandbox" or "production" (Mobile.ts:201-204), and the only sender is APNs (apps/web/lib/apns.ts, apps/web/lib/mobile-push.ts). There is no FCM code anywhere in the repo.
4. The server labels every mobile client as iOS: usage events get an iPhone user agent and platform "ios" (apps/web/lib/mobile-events.ts:19-26, :57), view tracking records browser "Cap for iOS" and os "iOS" (route.ts:3022-3024), and uploads are tagged x-amz-meta-source "cap-mobile-ios" (route.ts:3443, :3486). Android would be counted as iOS until that is generalised.
5. Everything else works against today's server with no change: email code sign-in, browser sign-in through cap://auth (already on the server allow-list, Mobile.ts:49-62), library, playback, comments, both upload pipelines, editor, settings and analytics.
6. Upstream has never shipped Android. The Expo app that Richie McIlroy removed in ea1372851 (2026-11-06, inside PR #3880, the same PR that added the native iOS app) declared `platforms: ["ios"]` in apps/mobile/app.config.js. So Android would be new territory for the maintainers, not a restoration.
7. Screen recording is simpler on Android than on iOS. iOS needs a separate broadcast extension process, an app group, a shared keychain, Darwin notifications and a hand-off protocol ([B]/SampleHandler.swift, [K]/ScreenRecordingStop.swift, [K]/RecordingHandoff.swift). Android does it in one process with MediaProjection and a foreground service, and can be tested on the emulator (iOS screen recording only runs on a device, apps/mobile-ios/README.md:59).
8. The hard technical risk is the encoder output, not the UI. The server only accepts fragmented MP4 as init.mp4 plus numbered .m4s segments per track (route.ts:3596-3628). Android's MediaMuxer does not write that, so the plan needs its own segment writer and a proof against a real Cap server before the recorder UI is built.
9. The development Mac needs little: JDK 17 and Gradle are already installed through Homebrew. What is missing is the emulator, a system image, an AVD, the API 37 platform, and Docker for a local Cap server. Details in Part 5.
10. Publishing has to go through Cap Software: the name, logo, application id and store account are theirs. That makes the maintainers' buy-in a hard dependency for release, not only for an upstream PR.

---

# Part 1. iOS audit

## 1.1 Size and shape (measured)

| Area | Swift lines | Notes |
|---|---|---|
| [A] Cap/App | 2,225 | app state, session, library, uploads, recording coordinator, push, usage |
| [D] Cap/DesignSystem | 460 | Theme.swift, RemoteImage.swift, SafariView.swift |
| [F]/Auth | 891 | sign-in view, model, hero animation |
| [F]/Home | 1,320 | library, folders, scope bar, add menu, sheets, Cap actions |
| [F]/Cap | 3,000 | Cap detail, player, comments, transcript, summary |
| [F]/Edit | 1,327 | editor model and timeline UI |
| [F]/Record | 1,952 | recorder UI, camera capture, screen recording, recent list |
| [F]/Settings | 812 | settings, profile, organisation, notifications, delete account |
| [F]/Analytics | 510 | one file |
| [K] CapKit sources | 5,552 | API client, models, links, storage, uploads, recording, editing, analytics |
| [T] CapKit tests | 2,300 | 131 @Test declarations in 10 files |
| [U] CapUITests | 1,440 | 52 XCTest methods in 6 files |
| [B] CapBroadcast | 321 | ReplayKit upload extension |
| [W] CapWidgets | 293 | two Live Activities |
| Total | 22,421 lines in 81 Swift files | plus Fixtures/server.py, 378 lines |

Counted with `git ls-files | grep .swift | xargs cat | wc -l` per directory at 5a1b9c73a.

Product facts: bundle id so.cap.mobile ([P]:566); deployment target iOS 26.0 ([P]:500, :528); iPhone only (TARGETED_DEVICE_FAMILY = 1, [P]:578) but with iPad-class layouts for the open iPhone Duo; version 1.0.0 build 1; zero third-party dependencies (apps/mobile-ios/README.md:3); English only (no string catalogue in the directory, UNCONFIRMED beyond the listing). It landed in 15 pull requests (#3880 to #4487) and 83 commits between 2026-11-06 and 2026-11-23 (ios-tests-config.md section 5).

## 1.2 App shell and lifecycle

| Behaviour | iOS source | What it does |
|---|---|---|
| Process launch | [A]/CapApp.swift:10-18 | Starts the upload and recording coordinators on every launch, including background wakes; registers for push if allowed; starts usage tracking |
| Root switch | [A]/CapApp.swift:99-117 | signedOut shows SignInView; signedIn shows MainTabView keyed on the API key; 0.3 s cross fade |
| Session restore | [A]/AppModel.swift:166-203 | Reads {apiKey, userId} from the keychain; wipes it on first launch after install (:25-34); re-checks after first unlock |
| Environment | [A]/AppModel.swift:105-120, [K]/Links.swift:6-47 | Base URL from Info.plist CapAPIBaseURL, default https://cap.so; debug builds accept an env override and http for local hosts |
| Forced sign-out | [A]/AppModel.swift:236-240 | Any 401 signs out with "Your session expired. Sign in again.", but only if the stored credentials still match the request's |
| Sign out | [A]/AppModel.swift:250-289 | Unregister push, POST session/revoke with a 4 s cap, wipe vault, uploads, recordings, caches, cookies and temp files |
| Tabs | [A]/CapApp.swift:262-294 | Caps, Record, Analytics, Settings. Record is not a page: selecting it opens the recorder full screen and snaps the tab back (:176-184) |
| Routes | [A]/CapApp.swift:139-148, :301-321 | cap(id), share(target), folder, capAnalytics, profile, organization, notifications, deleteAccount; every tab can push a Cap |
| Large screens | [A]/CapApp.swift:57-77, [F]/Home/LibrarySplitView.swift:6-13 | "Large" means both size classes regular. Caps tab becomes a split view sharing one path so folding keeps the open Cap; phones are portrait except fullscreen video |
| Deep links | [K]/Links.swift:135-165 | cap://auth, cap://record/stop, cap://s/<id>?t=&comment=&reply=, and https://<any host>/s/<id> |
| Universal links | [C]/Cap.entitlements, apps/mobile-ios/README.md:83 | Not enabled: no associated-domains entitlement and cap.so serves no apple-app-site-association. https links never reach the app today |
| Toasts | [A]/ToastCenter.swift:16-87 | One at a time, top of screen, 2.4 s (errors 4 s), haptic and VoiceOver announcement |
| Usage events | [A]/Usage.swift, [K]/Analytics.swift | Named events with plain values, batched to POST api/mobile/events; never titles, links, ids or typed text |
| Push | [A]/PushNotifications.swift | Asks once after the first upload; registers the APNs token; a tap with capId opens that Cap |

## 1.3 Screens and flows

Each row names the screen, its entry, the states it can show and where the full element list is. "A" and "B" are ios-ui-a.md and ios-ui-b.md in the audit folder.

### Sign in ([F]/Auth, detail in A section 2)

| Flow | Source | Behaviour |
|---|---|---|
| Layout | SignInView.swift:13-99 | One screen, two steps. Hero animation, form, legal text. Column capped at 520 pt. Titles "Sign in to Cap" / "Check your email" |
| Email step | SignInView.swift:145-174, SignInModel.swift:44-63 | Field "you@company.com", button "Continue with email", POST session/email/request, then a 30 s resend cooldown |
| Code step | SignInView.swift:237-346, SignInModel.swift:80-93 | Six boxes over one hidden field, one-time-code autofill, auto submit at 6 digits, "Different email", "Resend code" / "Resend in Ns" |
| Provider sign-in | SignInModel.swift:101-123, [K]/Links.swift:193-229 | Apple and Google buttons shown per GET session/config. Opens session/request in an ephemeral web auth session, callback cap://auth?api_key=&user_id= or ?error_description= |
| Errors | SignInModel.swift:127-140 | Fixed copy per error class (table in A section 2.7) |
| Hero | SignInHero.swift | 3.9 s decorative animation ending on the logo and wordmark lockup; frozen at the end frame under Reduce Motion |

workosAuthAvailable is decoded and never used by the UI (A section 2.5).

### Home, the Caps tab ([F]/Home, [A]/LibraryModel.swift, [A]/SessionModel.swift, detail in A sections 1.11, 1.12 and 3)

| Flow | Source | Behaviour |
|---|---|---|
| Bootstrap | SessionModel.swift:75-124 | Cached bootstrap shown first, then GET bootstrap and GET /api/desktop/plan in parallel |
| Library list | LibraryModel.swift:32-124, HomeView.swift:66-190 | Page size 30, cache first, refresh if stale or 20 s old, infinite scroll at 6 from the end, inline "Couldn't load more. Tap to retry." |
| Processing poll | LibraryModel.swift:152-190 | POST caps/statuses for up to 25 own Caps still processing; 3 s growing by 1.5x to 15 s |
| States | HomeView.swift:131-173 | Skeleton, "Couldn't load Caps" with Try again, "No Caps yet" / "This folder is empty", offline toast over cached data |
| Scope bar | HomeView.swift:330-459, SessionModel.swift:126-162 | "My Caps" plus one chip per Space; organisation switcher chip when the user has more than one; scope persisted per user and organisation |
| Folders | HomeView.swift:42-64, :248-285 | Horizontal folder strip at the root; a folder screen with the same list |
| Cap actions | CapActions.swift:7-138 | Long-press menu: Copy link, Share, Make private or public, Delete with confirmation; optimistic with rollback |
| Add menu | AddMenu.swift:21-97 | Record, Upload from Photos, Upload from Files, Import from Loom, New folder, Open a Cap link |
| Sheets | Sheets.swift:4-236 | New folder (name up to 100, four colours), Open a Cap link (paste and parse), Import from Loom (Pro only) |
| Upload banner | AddMenu.swift:130-231 | One job at a time: Preparing, Uploading N%, Finishing, Uploaded, Upload failed |
| Split layout | LibrarySplitView.swift:17-246 | Sidebar 300 to 380 pt, compact rows, "Pick a Cap" placeholder |

### Cap detail and player ([F]/Cap, detail in B section 1)

| Flow | Source | Behaviour |
|---|---|---|
| Load and access | CapDetailModel.swift:181-203 | GET caps/{id}; on 403, GET caps/{id}/access decides locked (password) or restricted |
| State screens | CapDetailView.swift:169-227 | Loading skeleton, "You don't have access", "Cap not found", "Couldn't load this Cap", password gate |
| Polling | CapDetailModel.swift:258-286 | While processing, transcribing or generating AI: 6 s doubling to 30 s, up to 34 tries |
| Playback | CapDetailModel.swift:218-237, :310-349 | GET caps/{id}/playback gives {kind mp4 or hls, url, transcriptUrl}. One player for both kinds. URL must be https or same origin |
| Controls | CapPlayer.swift:97-431 | Tap to show, auto hide after 3 s, double tap to skip 10 s, scrubber with chapter gaps and a time bubble, speeds 0.5 to 2 persisted, captions toggle |
| Fullscreen, PiP, AirPlay, lock screen | CapPlayer.swift:29-72, :435-474, :567-639 | Fullscreen cover with landscape, automatic Picture in Picture on backgrounding, AirPlay picker, Now Playing controls |
| Captions | CapPlayer.swift:478-521, [K]/Formatting.swift:51-133 | Drawn by the app from the transcript VTT, phrases of at most 64 characters |
| View count | CapDetailModel.swift:381-386 | First real playback by a non-owner posts caps/{id}/views with a per-process session id |
| Comments | CapDetailModel.swift:598-706, CapSections.swift:229-666 | Threads flattened to top-level, three sort orders, optimistic send, timestamp pin, replies, delete own, 2,000 character cap |
| Reactions | [K]/Social.swift:3-6, CapPlayer.swift:523-563 | Six emoji, optimistic, floating bursts during playback |
| Timeline markers | [K]/Social.swift:48-101, CapDetailView.swift:556-657 | Comment and reaction badges or a density bar chart along the timeline |
| Transcript | CapDetailModel.swift:564-594, CapSections.swift:108-225 | VTT list with active row, search, copy, copy with timestamps, share |
| Summary and chapters | CapSections.swift:7-104 | Markdown summary and tappable chapters, with generating and empty states |
| Owner menu | CapDetailView.swift:411-482, :768-822 | Edit, visibility, link access, Rename, password, Analytics, Delete |
| Viewer menu | CapDetailView.swift:411-482 | Copy link, Copy link at time, Open in Safari, Share, Report Cap, Block owner, Save to Photos when allowed |
| Save to Photos | CapDetailModel.swift:784-861 | GET caps/{id}/download then download and add to the photo library |

### Recorder ([F]/Record, [A]/RecordingCoordinator.swift, [B], detail in B section 2)

| Flow | Source | Behaviour |
|---|---|---|
| Modes | ScreenRecording.swift:11-67, RecordView.swift:266-365 | Capture modes Instant (only live one), Studio and Screenshot ("coming soon"). Record modes Camera and Screen. Screen + Camera is built but hidden |
| Camera state machine | RecordModel.swift:10-17, :62-282 | preparing, cameraDenied, unavailable, ready, recording, finishing (transition table in B section 2.2) |
| Camera capture | CameraCapture.swift:22-234 | 1080x1920 at 30 fps, about 4 Mbps, front camera by default, flip allowed mid-recording, saved un-mirrored |
| Start | RecordModel.swift:144-192 | Creates the job, the segment writer and the server Cap in parallel with the first frames; title "Cap Recording <date>" |
| Stop | RecordModel.swift:194-234 | Under 1 s: discard, toast "Recording was too short", delete the server Cap. Otherwise finish, start the upload Live Activity, stay on the recorder |
| Free plan | RecordModel.swift:184-191, [K]/Recording.swift:158-162 | Client stops at 300 s; the server refuses longer with 403 on complete (Mobile.ts:20-33, 5 s grace). The 300 s constant lives with the recorder model in PR 11; capkit only maps the server's 403 to the upgrade message |
| Screen recording | ScreenRecording.swift:69-273, [B]/SampleHandler.swift:42-301 | System broadcast picker starts the extension, which encodes and uploads live; three stop paths; hand-off back to the app (B section 2.5) |
| Recent list | RecordingCoordinator.swift:142-273, RecentRecordingsList.swift | Up to 3 rows: Saving, Uploading N%, Ready, failed; the newest link is copied automatically |
| No pause | [B]/SampleHandler.swift:102-103 | There is no pause or resume for either mode |

### Upload ([A]/UploadCenter.swift, [A]/BackgroundUploadCoordinator.swift, [K], detail in B section 3)

Two pipelines. A: one file from Photos or Files (B section 3.1). B: live segments from the recorder (B section 3.2). Both are described with the server in 1.4.

### Editor ([F]/Edit, [K]/Editing.swift, [K]/TrimTrack.swift, detail in B section 4)

| Flow | Source | Behaviour |
|---|---|---|
| Model | [K]/Editing.swift | One model only: a list of kept source ranges. Minimum clip 0.1 s. Operations: trim start or end, split at playhead, delete clip, undo, redo, restore original |
| No other tools | [F]/Edit (whole folder) | No speed, crop, rotate, volume, caption edit, filters, text or overlays |
| Gate | CapDetailView.swift:69-95, :377-399 | GET caps/{id}/edit returns available, pro_required, busy or not_editable; only mp4 sources are editable |
| Preview | EditorModel.swift:28-38, :230-310 | Nothing is re-encoded on the phone; a composition of the kept ranges plays locally |
| Timeline | EditorView.swift:175-476, [K]/TrimTrack.swift:13-25 | Modelled on the system Photos trimmer: 24 thumbnails, handles, hold 0.53 s to zoom 5x (constants in B section 4.4) |
| Save | [K]/Editing.swift:187-198 | POST caps/{id}/edit {sourceDuration, keepRanges}; the server renders; POST caps/{id}/edit/restore reverts. 30 edits per hour (apps/web/lib/rate-limit.ts:254) |

### Settings ([F]/Settings, detail in A section 4)

| Screen | Source | Behaviour |
|---|---|---|
| Root | SettingsView.swift:5-204 | Profile row, plan row ("Cap Pro" or "Free"), upgrade link (US storefront only), organisation picker, Notifications, dashboard link, Permissions, Version, Help and legal, Sign out, Delete account |
| Profile | SettingsView.swift:206-318 | First and last name, read-only email, photo (PUT or DELETE user/profile/image) |
| Organisation | OrganizationSettingsView.swift:5-209 | Name, allowed email domain, icon, read-only custom domain and id; managers only can save |
| Image picker | OrganizationSettingsView.swift:211-268, [K]/ImageCoding.swift | Downsample to 1024 px, JPEG quality ladder to fit 1 MiB, sent as base64 JSON |
| Notifications | NotificationSettingsView.swift | Push permission row plus five toggles (comments, replies, views, anonymousViews, reactions) saved through a one-at-a-time queue |
| Delete account | SettingsView.swift:320-392 | Type DELETE, confirm, POST user/account-deletion, then sign out. Deletion is completed by Cap Support, not instantly |

### Analytics ([F]/Analytics/AnalyticsScreen.swift, detail in A section 5)

Organisation scope on the tab and per-Cap scope pushed from Cap detail. Range picker 24H, 7D, 30D, All. Metric tiles, one area chart with scrubbing, Locations and Technology breakdown cards, Top Caps. States: skeleton, "Analytics is a Cap Pro feature", "Analytics unavailable". Organisation data is cached to disk; per-Cap data is not.

### Live Activities ([W], [K]/UploadActivity.swift, detail in B sections 3.3 and 5)

| Activity | Source | Behaviour |
|---|---|---|
| Upload | [W]/UploadLiveActivity.swift:8-83, [A]/BackgroundUploadCoordinator.swift:160-263 | Kinds video, image, loom, recording. Phases preparing, uploading, importing, finishing, done, failed. Throttled to 2% or 2 s, stale after 45 s, dismissed 15 min after done and 60 min after failed. Tap opens cap://s/<id> |
| Screen recording | [W]/ScreenRecordingLiveActivity.swift, [F]/Record/ScreenRecording.swift:169-243 | Counting timer, Stop button linking to cap://record/stop, "Saving your recording" while stopping |

## 1.4 Backend: endpoints, auth, upload path, data models

### Where the contract lives

One Effect HttpApi group. Contract: Mobile.ts:1141-1149 (prefix /api/mobile, OpenAPI title "Cap Mobile API", description "Authenticated API used by the Cap iOS app"), 51 HttpApiEndpoint declarations. Handlers: route.ts (4,438 lines), wired from :3743, exporting GET, POST, PUT, PATCH and DELETE only (:4432-4438). Server tests: apps/web/__tests__/unit/mobile-*.test.ts (listed, not read). The contract is not mounted in the public API (packages/web-domain/src/Http/Api.ts) and nothing generates an OpenAPI file for it (web-api.md section 7).

### Auth

- Header `Authorization: Bearer <apiKey>` ([K]/APIClient.swift:217). The key is a crypto.randomUUID() stored as the id of an auth_api_keys row with source "mobile", no expiry and no refresh token (route.ts:563-592; table packages/database/schema.ts:1023-1044).
- Server check: packages/web-backend/src/Auth.ts:76-131 takes the second word of the header, and if it is 36 characters long looks it up by id with no source check. So desktop and extension keys also work on mobile routes.
- Email code: POST session/email/request sends a 6-digit code valid for 10 minutes (route.ts:594-643); POST session/email/verify returns {type: "api_key", apiKey, userId} (route.ts:645-707). Rate limits: 10 sends and 20 verifies per 10 minutes per email (apps/web/lib/rate-limit.ts, ids rl_auth_otp_send and rl_auth_otp_verify).
- Browser sign-in: GET session/request?redirectUri=cap://auth&provider=apple|google (route.ts:3762-3809). With no cookie session it sends the browser to /login?next=...&mobileProvider=...; with one it mints a key and redirects to the redirectUri with api_key and user_id. Allowed redirect URIs are exactly cap://auth plus Expo dev-client forms (Mobile.ts:49-93).
- Sign out: POST session/revoke deletes the key row and its push tokens (route.ts:3820-3845).
- Client storage: keychain service so.cap.mobile.session, account primary, JSON {apiKey, userId}, this device only ([K]/Storage.swift:27-89).
- Other headers: User-Agent "Cap-iOS/<version> (<build>)" ([A]/AppModel.swift:64), Accept application/json, and X-Cap-Video-Access carrying a per-Cap unlock token after a password unlock ([K]/APIClient.swift:218-220, :267-276). Timeouts 30 s request and 120 s resource; redirects refused; one automatic retry of a GET on a dropped connection ([K]/APIClient.swift:117-147, :249-252).
- Error mapping: 400 and 422 badRequest, 401 unauthorized, 403 forbidden, 404 and 410 notFound, 409 conflict, 413 payloadTooLarge, 429 rateLimited, 5xx server ([K]/APIClient.swift:47-60), each with fixed user copy (:21-37, listed in A section 1.14).

### Endpoint list

Paths are under /api/mobile. "iOS" is the line in [K]/APIClient.swift unless stated. Server lines are from web-api.md; ranges it marks "area" are approximate.

| Method and path | iOS | Server | Notes |
|---|---|---|---|
| GET session/config | :344 | route.ts:3751-3761 | public; {appleAuthAvailable, googleAuthAvailable, workosAuthAvailable} |
| POST session/email/request | :349 | route.ts:594-643 | public; {email} |
| POST session/email/verify | :354 | route.ts:645-707 | public; {email, code} gives {apiKey, userId} |
| GET session/request | :359-366 | route.ts:3762-3809 | opened in a browser, not through the client |
| POST session/revoke | :369 | route.ts:3820-3845 | |
| GET bootstrap | :373 | | {user, organizations, activeOrganizationId, rootFolders, spaces} |
| PATCH user/active-organization | :377 | | {organizationId} gives a fresh bootstrap |
| PATCH user/profile | :382 | | {name, lastName or null} |
| PUT, DELETE user/profile/image | :386, :390 | route.ts:185 (1 MiB cap) | base64 JSON payload |
| POST user/account-deletion | :394 | packages/database/auth/revoke-credentials.ts:25-68 | {confirmation: "DELETE"} |
| POST user/blocks | :398 | | {userId} |
| GET, PATCH user/notification-preferences | :402, :406 | | five booleans; PATCH sends one key |
| POST user/push-tokens | :410 | route.ts:820-864, Mobile.ts:201-204 | {token hex 32 to 200, environment sandbox or production} |
| POST user/push-tokens/remove | :414 | | {token} |
| GET caps | :418 | | folderId, spaceId, page, limit (iOS 30, server default 20, max 50) |
| POST caps/statuses | :429 | | {ids} up to 25 |
| POST folders | :439 | packages/web-domain/src/Folder.ts:15 | {name, color normal, blue, red or yellow, spaceId} |
| GET caps/{id} | :443 | | CapDetail |
| GET caps/{id}/access | :447 | | {status granted, password_required, restricted} |
| POST caps/{id}/unlock | :452 | route.ts:2179-2181, :2257-2263 | {password}; token valid 12 h; 20 tries per 10 min, answered with 400 not 429 |
| POST caps/{id}/views | :458 | route.ts:2952, :3016-3024 | {sessionId} |
| POST caps/{id}/report | :462 | | {reason} |
| PATCH caps/{id}/sharing | :466 | | {public, linkAccess?} gives CapSummary |
| PATCH caps/{id}/title | :470 | | {title} |
| PATCH caps/{id}/password | :474 | | {password or null} |
| DELETE caps/{id} | :478 | | |
| GET caps/{id}/playback | :482 | apps/web/app/api/playlist/route.ts:164 | segmented Caps return a web-origin playlist URL that needs the Bearer header |
| GET caps/{id}/download | :486 | | {fileName, url} |
| GET caps/{id}/thumbnail | :599-613 | route.ts:3934-3949 | answers 302 to storage; the image loader follows it and strips auth headers cross-origin ([K]/ImagePipeline.swift:54-80) |
| GET, POST caps/{id}/edit, POST caps/{id}/edit/restore | [K]/Editing.swift:187-198 | apps/web/lib/rate-limit.ts:254 | 30 per hour per user |
| GET caps/{id}/analytics, GET analytics | :490, :494 | | range 24h, 7d, 30d or lifetime; spaceId optional |
| POST events | :590 | route.ts:3307, Mobile.ts:233-239, apps/web/lib/mobile-events.ts | 1 to 50 events, 30 requests per minute; body {sentAt, app {version, build, os, device phone or tablet}, events} |
| GET, PATCH organization/settings | :501, :506 | | |
| PUT, DELETE organization/settings/icon | :510, :514 | | |
| POST imports/loom | :518 | route.ts:3333-3339 | Pro only; rate limit answered with 400 |
| POST caps/{id}/comments | :537 | route.ts:2872-2874 | {content, timestamp or null, parentCommentId?} |
| DELETE comments/{id} | :541 | | |
| POST caps/{id}/reactions | :546 | | {content emoji, timestamp or null} |
| POST uploads | :550 | route.ts:3363-3495 | pipeline A, step 1 |
| POST uploads/{id}/progress | :554 | route.ts:4282-4309 | |
| POST uploads/{id}/complete | :562 | route.ts:4310-4413 | {rawFileKey, contentLength} |
| POST recordings | :575 | route.ts:3500-3578 | pipeline B, step 1 |
| POST recordings/{id}/segments/targets | :580 | route.ts:3596-3628 | 1 to 25 subpaths per call |
| POST recordings/{id}/complete | :585 | route.ts:3630-3741 | |
| GET /api/desktop/plan (outside the prefix) | :596 | apps/web/app/api/desktop/[...route]/root.ts:355-398 | {upgraded, stripeSubscriptionStatus} |

### Upload path

Pipeline A, single file ([A]/UploadCenter.swift:114-230, [K]/UploadEngine.swift:57-116, [K]/BackgroundUploads.swift):
1. Stage a copy of the picked file. Images are re-encoded to JPEG (quality 0.9, longest side 4,096 px), which strips location data. Probe duration, size and fps.
2. POST uploads {organizationId, folderId, fileName, contentType, contentLength, durationSeconds, width, height, fps} returns {id, shareUrl, rawFileKey, upload}.
3. The upload target is a tagged union ([K]/Models.swift:892-940): s3Post (multipart form with the returned fields, then the file), put (PUT with returned headers) or driveResumable (PUT with Content-Range for the whole file). Only https targets; the Cap Bearer key is never sent to storage; reserved headers are never forwarded.
4. The transfer runs in a background URLSession that survives the app being killed. Progress is posted to the server at most every 5 s.
5. POST uploads/{id}/complete. Retryable failures keep the record and retry on next launch or foreground. There is no automatic retry of a failed transfer.

Pipeline B, live segments ([K]/SegmentWriter.swift, [K]/Recording.swift, [K]/RecordingUploads.swift, server route.ts:3500-3741):
1. The writer produces fragmented MP4 (CMAF) with separate video and audio tracks, cut every 2 s. Video: H.264 High, no B-frames, a keyframe every 2 s. Audio: 48 kHz mono AAC at 96 kbps, gaps filled with silence.
2. POST recordings {organizationId, folderId, fileName, width, height, fps} returns {id, shareUrl}. The server stores source type desktopSegments and metadata source "mobileCamera" for every mobile recording, camera or screen (route.ts:3556-3563).
3. POST recordings/{id}/segments/targets with subpaths matching `segments/(video|audio)/(init.mp4|segment_[0-9]{3,6}.m4s)` returns one presigned PUT per subpath. The client asks 8 segments ahead and refetches links after 25 minutes.
4. Each segment is PUT as video/mp4, 3 at a time per recording, init segments first. Storage may refuse a segment up to 20 times before the recording fails; a transfer that got no answer is retried without counting. Backoff 0.5 s doubling to 30 s. A segment file is deleted only after the job file records it as uploaded.
5. POST recordings/{id}/complete {durationSeconds, totalBytes, videoSegments [{index, duration}], audioSegments}. The server checks indices run 1..n, each duration is at most 10 s, at most 18,000 segments and 43,200 s, and the free-plan limit, then writes a version 2 manifest and queues finalisation (all within route.ts:3630-3741).
6. Jobs are persisted, so a crash mid-recording is finished on next launch with what reached disk. A job belonging to a different signed-in user is discarded.

### Data models ([K]/Models.swift)

Decoding is deliberately lenient: unknown enum values fall back to a safe default, bad array elements are dropped, counts accept whole or fractional JSON numbers (rounded, and clamped to zero and above) but not a number sent as a string, which fails or falls back to the field's default, dates are ISO 8601 with or without fractional seconds ([K]/Decoding.swift:19-66). The Android models must copy that behaviour; the five JSON fixtures in [T]/Fixtures pin it.

| Model | Lines | Fields that matter |
|---|---|---|
| CapUser | :61-85 | id, name, lastName, email, imageUrl, activeOrganizationId |
| Bootstrap | (A section 7.1) | user, organizations (role owner, admin, member; unknown is member), activeOrganizationId, rootFolders, spaces (kind organization or space, privacy, canManage) |
| Folder, FolderColor | :138-155 | id, name, color (unknown is normal), parentId, videoCount |
| UploadProgress | :185-250 | uploaded, total, phase uploading, processing, generating_thumbnail, complete, error (unknown is processing), processingProgress, processingMessage |
| CapSummary | :257-364 | id, shareUrl, title, dates, ownerId, ownerName, durationSeconds, thumbnailUrl, thumbnailCacheKey, folderId, public, protected, counts, upload, ownedByCurrentUser, linkAccess, linkRestricted |
| CapComment | :386-408 | id, type text or emoji, content, timestamp, parentCommentId, author |
| CapViewer | :464-510 | six disable flags, defaultPlaybackSpeed, canDownload, isScreenshot, overShareLimit, aiGenerationStatus |
| CapAccessStatus | :512-519 | granted, password_required, restricted, unknown |
| CapDetail | :530-563 | cap, summary, chapters, transcriptionStatus, comments, shareUrl, viewer |
| Playback | :643-660 | kind mp4 or hls, url, transcriptUrl |
| Analytics | :667-863 | range, counts, chart buckets, six breakdowns |
| OrganizationSettings | :865-885 | id, name, role, canManage, iconUrl, allowedEmailDomain, customDomain, domainVerified |
| UploadTarget, UploadCreated | :892-947 | s3Post, put, driveResumable |
| APIKeySession, AuthConfig, Plan | :949-981 | sign-in and plan responses |
| Report reasons | :983-1003 | harassment, hate, sexual, violence, copyright, other |

## 1.5 Platform features

The full table with sources is B section 6. The items that drive Android design:

| iOS capability | Source | Purpose |
|---|---|---|
| ReplayKit broadcast upload extension | [B]/SampleHandler.swift, [C]/CapBroadcast-Info.plist | Whole-screen recording in a separate process with a small memory budget |
| App group, shared keychain group, Darwin notifications | [C]/Cap.entitlements:7-10, [K]/ScreenRecordingStop.swift | App and extension share files, the session and stop signals |
| AVCaptureSession with data outputs | [F]/Record/CameraCapture.swift | Camera and microphone frames into the segment writer |
| AVAssetWriter CMAF segments, in-process AAC | [K]/SegmentWriter.swift | 2 s fragmented MP4 pieces |
| Background URLSession, three identifiers | [K]/BackgroundUploads.swift:48, [K]/RecordingUploads.swift:13-14, [A]/CapApp.swift:40-55 | Transfers that survive suspension and kill |
| ActivityKit Live Activities | [W], [P]:554-555 | Progress and stop control on the Lock Screen and Dynamic Island |
| AVPlayer, PiP, AirPlay, Now Playing | [F]/Cap/CapPlayer.swift | Playback surfaces |
| AVMutableComposition, AVAssetImageGenerator | [F]/Edit/EditorModel.swift | Editor preview and filmstrip |
| APNs | [A]/PushNotifications.swift, [C]/Cap.entitlements:5-6 | Comment, reply, reaction and view alerts |
| Local notifications | [B]/SampleHandler.swift:288-301 | "Your recording is saved" when stopped outside the app |
| PhotosPicker, fileImporter, PhotoKit add-only | [F]/Home/AddMenu.swift:54-58, [A]/PhotoLibrary.swift | Pick media without a library permission; save downloads |
| ASWebAuthenticationSession, SFSafariViewController | [F]/Auth/SignInModel.swift:101-123, [D]/SafariView.swift | Sign-in and in-app web pages |
| StoreKit storefront | [A]/WebUpgrade.swift:4-28 | Upgrade link only on the US storefront, an App Store rule |
| Keychain, UserDefaults, file protection, no-backup flags | [K]/Storage.swift, B section 7.6 | Credentials, preferences, durable queues |
| Privacy manifest | apps/mobile-ios/Cap/PrivacyInfo.xcprivacy | Declares email, name, photos or videos, other user content, product interaction, coarse location |
| Permission copy | [C]/Info.plist:22-27 | Camera: "Cap records you with the camera so you can share a video message." Microphone: "Cap records your voice with your videos." Photos add: "Cap saves videos you download to your photo library." |

Not used on iOS: BGTaskScheduler, location permission, speech recognition, associated domains, any third-party SDK.

## 1.6 Design system

Sources: [D]/Theme.swift (178 lines), [D]/RemoteImage.swift (239), [D]/SafariView.swift (43) and apps/mobile-ios/Cap/Assets.xcassets. Full tables are in A section 6.

| Token | Light | Dark | Source |
|---|---|---|---|
| AccentColor (app tint) | #276BF0 | #5C93FF | Assets.xcassets/AccentColor.colorset/Contents.json |
| CapBlue | #4785FF | #5C93FF | Assets.xcassets/CapBlue.colorset/Contents.json |
| CapBlueSoft | #ADC9FF | #2B4A85 | Assets.xcassets/CapBlueSoft.colorset/Contents.json |
| Brand gradient | #4785FF to #295CF0 | same | Theme.swift:12-16 (only used by an unused button style) |
| Record red | #FF3B30 | same | [F]/Record/RecordView.swift:448-483 |
| Editor chrome and trim accent | #6C6C6F, #FFCC00 | same | [F]/Edit/EditorView.swift (B section 4.4) |

- Spacing and radii (Theme.swift:4-17): page padding 16, card radius 22, thumbnail radius 18, control radius 14.
- Type: system font only, Dynamic Type text styles, rounded design for big numbers, monospaced digits wherever numbers change. No custom font ships in the iOS app.
- Surfaces: Liquid Glass everywhere (toasts, chips, badges, banners, glass buttons, the floating tab bar). This has no Android equivalent and is the one place where parity has to mean "same structure, native material".
- Components: InkButtonStyle (primary-colour capsule, 52 pt), ProviderButton, ErrorText, SectionHeader, GlassBadge, StatLabel, capCardBackground, readableWidth(620), AvatarView, OrganizationIcon, CapThumbnail with duration and "Protected" badges and an upload overlay, skeleton shimmer, ContentUnavailableView for every empty and error state.
- Image pipeline ([K]/ImagePipeline.swift): memory cache 96 MiB, disk cache 150 MiB pruned at 30 days, key includes the size bucket, Bearer header only to the Cap origin, 25 MiB download cap.
- Motion constants and haptics are inventoried in A section 7.5.
- Assets: AppIcon (1024 px, light and dark), CapLogo, CapLogoLarge, CapWordmark (light and dark), GoogleLogo (SVG). There is no Android adaptive icon, no monochrome icon and no vector logo in the repo.

## 1.7 Tests, fixtures and CI

| Layer | Where | Count | Runs in CI |
|---|---|---|---|
| CapKit unit tests (Swift Testing, no simulator) | [T] | 131 @Test in 10 files | Yes: `swift test` |
| UI tests (XCTest, simulator, fixture or live server) | [U] | 52 methods in 6 files | No |
| Fixture API | apps/mobile-ios/Fixtures/server.py | 378 lines, Python standard library, default port 4310 | No |
| Server tests | apps/web/__tests__/unit/mobile-*.test.ts | 8 files (not read) | Yes, with the web suite |

- CapKit suites: APIClientTests (19), DecodingTests (8), LinkTests (14), SocialTests (11), EditingTests (9), TrimTrackTests (9), AnalyticsTests (26), RecordingTests (16), BackgroundUploadTests (5), UtilityTests (14). They use an injected transport and manual timers, so nothing sleeps and nothing leaves the process (ios-tests-config.md section 1.1).
- Fixture server: fixed keys for a Pro user and an empty free user, sign-in code 123456, locked-Cap password letmein, synthetic media made with ffmpeg on first run. It does not implement recordings, folders, profile, report, password, active-organization, session/revoke, account-deletion or blocks; those return 404 (ios-tests-config.md section 2.7). It emits absolute http://localhost:<port> URLs, which matters on an emulator.
- Debug hooks the UI tests rely on (debug builds only): CAP_API_BASE_URL, CAP_DEBUG_SESSION, CAP_DEBUG_SIGNED_OUT, CAP_DEBUG_ROUTE, CAP_DEBUG_STOREFRONT, CAP_DEBUG_RECORDER_FILE (ios-tests-config.md section 1.2.1).
- CI: job "ios" in .github/workflows/ci.yml:144-163 on macos-26, gated on the path filter 'apps/mobile-ios/**' (:86-87). Two steps: `swift test` in CapKit, then an unsigned Release simulator build. No UI tests, no artefacts. How the merge-queue gate treats the job is UNCONFIRMED.
- Monorepo wiring: apps/mobile-ios has no package.json, so Bun and Turbo ignore it; turbo.json does not mention it; Biome has no exclusion for it and formats its JSON with tabs (biome.json:8-21). There is no release workflow; App Store builds are archived by hand.

## 1.8 UNCONFIRMED register

Carried from the audits. None of these blocks the plan, but each needs a look before the code that depends on it.

| # | Item | Where it matters |
|---|---|---|
| 1 | Whether the server puts a screen recording in the user's active organisation and root folder when the client sends neither (the extension sends nil for both, [B]/SampleHandler.swift:132-169) | Screen recorder |
| 2 | Whether the server tracks recording progress without the uploads/{id}/progress call | Recording uploads |
| 3 | In-process fallback for the comment rate limit outside Vercel (apps/web/lib/rate-limit.ts:243-244) | Local testing |
| 4 | Whether anything uses the cap://account?checkout= redirect (apps/web/lib/mobile-checkout.ts:35-37); no handler exists in the iOS app | Billing |
| 5 | Whether the live front-camera preview is mirrored (the saved file is not) | Camera recorder |
| 6 | Behaviour of a screen broadcast during a call or Siri; pause and resume handlers are empty | Screen recorder |
| 7 | How the EditorUITests fixture on port 4312 is produced | Editor tests |
| 8 | Seed data for CapLiveTests against a real server | End-to-end tests |
| 9 | Which Xcode the CI runner uses; how the merge-queue gate handles path-filtered jobs; branch protection and review rules | CI |
| 10 | Whether Biome reports anything for unknown file types (CI passes with Swift, plist and Python present) | Monorepo fit |
| 11 | Whether the identity "x <x@x>" on 48 of the 83 iOS commits is scripted | Contribution norms |
| 12 | Whether a share link held while signed out opens after sign-in (inferred from code, not run) | Deep links |
| 13 | Behaviour at the largest accessibility text sizes (fixed heights on the email field, code boxes, chips) | Accessibility |
| 14 | Apple platform colour and type-size defaults quoted in A sections 6.1 and 6.2 are platform knowledge, not repo values | Design system |
| 15 | Whether pushes use content-available (there is no remote-notification background mode) | Push |
| 16 | The complete share-page speed list as asserted in UI tests; the list in code is [0.5, 0.75, 1, 1.2, 1.5, 1.75, 2] ([K]/Models.swift:465) | Player |
| 17 | What cap.so shows an Android phone on the download page (apps/web/components/pages/DownloadPage.tsx:134 routes phones to a PhoneDownload component, not read) | Upstream intent |

Quirks to decide on rather than copy blindly (B section 8): the server's defaultPlaybackSpeed (1.2) is decoded and never used, so the real default is 1; the over-share-limit wording compares ownerId with itself; "Open a Cap link" drops ?t= and ?comment= from a pasted https link ([F]/Home/Sheets.swift:143); showingCachedData is set and never shown.

---

# Part 2. Android plan

## 2.1 Stack: Kotlin and Jetpack Compose, with a small dependency list

Kotlin and Jetpack Compose is the right default and I would not argue for anything else. The reasons are in the repo, not in taste:

- Upstream already made this choice once. The cross-platform Expo app was deleted in the same PR that added a native SwiftUI app with zero third-party dependencies (ea1372851 and 9e66cde2e in PR #3880; apps/mobile-ios/README.md:3). A React Native, Flutter or Compose Multiplatform Android app would be the thing the maintainers just removed.
- The hard parts are platform media APIs: MediaProjection, MediaCodec, camera, foreground services, background transfer, Picture in Picture. Every cross-platform layer ends in Kotlin for those anyway.
- Nothing can be shared with the iOS code. CapKit is Swift on Foundation and AVFoundation. Kotlin Multiplatform would only pay off if iOS adopted it, which nobody has asked for.
- Compose is the direct counterpart of SwiftUI's model (state-driven UI, a navigation path that is plain data), so the iOS structure ports file for file.

Where I would push back is on the usual Android dependency pile. The iOS app has no dependencies, and an unsolicited Android app is easier to accept if it is equally plain. The plan uses AndroidX plus four small libraries, and deliberately leaves out the rest:

| Need | Choice | Left out, and why |
|---|---|---|
| Language, UI | Kotlin, Jetpack Compose, Material 3 | Views and XML layouts |
| Navigation | AndroidX Navigation 3 (the back stack is a plain list the app owns, which matches the single shared path in [F]/Home/LibrarySplitView.swift:17-38 and gives list-detail on large screens) | Navigation 2 (route strings, awkward for the two-pane path) |
| Dependency wiring | One hand-written `AppServices` container, like `AppServices.shared` in [A]/AppModel.swift:25-34 | Hilt, Koin: code generation and build time for about a dozen singletons |
| HTTP | OkHttp, with a hand-written client mirroring [K]/APIClient.swift (about 50 calls) | Retrofit, Ktor: the client needs custom redirect, retry and header rules that are clearer written out |
| JSON | kotlinx.serialization with lenient custom serialisers | Moshi, Gson |
| Async | Kotlin coroutines and Flow | RxJava |
| Images | Coil 3 on the same OkHttp client | Glide |
| Video playback | Media3 ExoPlayer (HLS and MP4), Media3 session | A WebView player |
| Camera | Camera2 directly, one stream into a GL stage that feeds both the viewfinder and our encoder (decision in 2.5.1) | CameraX: its VideoCapture writes one file where the server needs segments, and with our own GL stage its use-case plumbing is unused |
| Encoding | MediaCodec (H.264, AAC) and a small fragmented MP4 writer | MediaMuxer and MediaRecorder: neither writes init plus .m4s segments |
| Background work | WorkManager for uploads after capture; a foreground service only while the screen is being recorded | A permanent service |
| Preferences | DataStore Preferences | SharedPreferences |
| Credentials | An Android Keystore AES-GCM key wrapping a small file in no-backup storage | EncryptedSharedPreferences (androidx.security-crypto is deprecated, to be re-checked at scaffold time) |
| Durable queues and caches | JSON files, as on iOS (pending.json, job.json, snapshot cache) | Room: there is no relational data, and files keep the port one to one |
| Charts | One custom Canvas area chart (the app has exactly one chart) | A chart library |
| Web pages and sign-in | AndroidX Browser: Custom Tabs, and Auth Tab where the browser supports it | WebView |
| Push | Firebase Cloud Messaging, isolated in its own module and only once the server supports it (Part 4) | Baking Firebase into the base app |
| Formatting and lint | Spotless with ktfmt, Android Lint with warnings as errors, Kotlin `allWarningsAsErrors` | detekt for now |
| Tests | JUnit and kotlinx-coroutines-test on the JVM; Compose UI tests and UI Automator on the emulator | Mocking libraries: tests use a real local HTTP server, in the spirit of AGENTS.md "Tests: wait on signals, not time" |

SDK levels: targetSdk 37 and compileSdk 37.2 (corrected when the scaffold was built: Compose 1.13.0 only compiles against API 37.1 or later); minSdk 29 (Android 10). Android 10 is the floor because playback audio capture for screen recordings (AudioPlaybackCapture) and permission-free saving to MediaStore both start there. The iOS app only supports the newest OS, so if the maintainers would rather have fewer code paths, minSdk 34 removes most version branches (foreground service types, per-session capture consent, native photo picker, notification permission). That is a maintainer decision (Part 4, Q9).

## 2.2 Versions, checked on 30 November 2026

Checked against developer.android.com on the day (the AndroidX stable channel page dated 18 November 2026, the Compose BOM mapping page) and against the tools on the development Mac. The Android Gradle plugin rows were first taken from the AGP 9.6 release notes, which describe a version that is only published as alphas (9.6.0-alpha07 on that day). They were corrected against the AGP 9.5 release notes and Google's Maven repository when the scaffold was built.

| Piece | Version | Source |
|---|---|---|
| Android Gradle plugin | 9.5.3, the newest stable release (supports up to API 37) | AGP 9.5.0 release notes; Google Maven metadata |
| Gradle | 9.6.0 or later (AGP 9.5 minimum and default); 9.9.3 pinned in the wrapper; Homebrew has 9.9.3 | AGP 9.5.0 release notes; `gradle --version` |
| JDK | 17 (the AGP minimum and default) | AGP 9.5.0 release notes; Homebrew openjdk@17 17.0.21.1 |
| SDK Build Tools | 36.0.0 (AGP 9.5 minimum and default; the plugin downloads it) | AGP 9.5.0 release notes |
| Platform | android-37.2 to compile against (37.0 and 37.1 also exist; Compose 1.13.0 needs 37.1 or later) | `sdkmanager --list`; the build's AAR metadata check |
| Kotlin | 2.4.x (Gradle 9.9.3 embeds 2.4.21) | `gradle --version`; latest stable Kotlin UNCONFIRMED |
| Compose BOM | 2026.11.01 (Compose 1.13.0, Material 3 1.5.0) | BOM mapping page, stable channel |
| Navigation 3 | 1.2.2 | stable channel |
| Lifecycle | 2.11.1 | stable channel |
| CameraX | not used (1.7.0 is current, should 2.5.1 be revisited) | stable channel |
| Media3 | 1.11.1 seen (10 September); a newer stable is likely, UNCONFIRMED | stable channel |
| WorkManager | 2.12.0 | stable channel |
| Glance (only if a widget is wanted) | 1.2.0 | stable channel |
| OkHttp, kotlinx.serialization, coroutines, Coil, DataStore, AndroidX Browser | not checked; pin at scaffold time | UNCONFIRMED |

All versions go in one catalogue, `gradle/libs.versions.toml`, pinned exactly, with the Gradle wrapper checked in so CI and every machine build with the same toolchain.

## 2.3 Module layout under apps/mobile-android

The iOS split is the model: a Foundation-only package that tests without a simulator, and an app that owns UI and platform glue ([K] and apps/mobile-ios/Cap). The two iOS extensions have no Android counterpart because Android records the screen in the app's own process.

```
apps/mobile-android/
  README.md                      build, run, test, debug hooks (mirrors apps/mobile-ios/README.md)
  .gitignore                     build/, .gradle/, .kotlin/, local.properties, captures/
  settings.gradle.kts
  build.gradle.kts
  gradle.properties
  gradle/libs.versions.toml
  gradle/wrapper/                gradle-wrapper.jar and properties
  gradlew, gradlew.bat
  capkit/                        pure Kotlin on the JVM, no Android imports
    src/main/kotlin/so/cap/kit/
      ApiClient.kt  ApiError.kt  Models.kt  Decoding.kt  Links.kt  Formatting.kt
      Social.kt  Editing.kt  TrimTrack.kt  Recording.kt  RecordingUploads.kt
      UploadEngine.kt  PendingUploads.kt  Analytics.kt  SnapshotCache.kt  WebVtt.kt
    src/test/kotlin/so/cap/kit/  one test file per iOS suite, same names
    (test resources point at ../../mobile-ios/CapKit/Tests/CapKitTests/Fixtures)
  media/                         Android library: everything that touches codecs and capture
    src/main/kotlin/so/cap/media/
      SegmentWriter.kt  Fmp4Writer.kt  VideoEncoder.kt  AudioEncoder.kt
      CameraCapture.kt  ScreenCapture.kt  GlFrameRenderer.kt
    src/androidTest/             encode synthetic frames on the emulator and check the segments
  app/
    src/main/AndroidManifest.xml
    src/main/kotlin/so/cap/mobile/
      CapApplication.kt  MainActivity.kt
      app/          AppServices, AppModel, SessionModel, LibraryModel, UploadCenter,
                    RecordingCoordinator, ToastCenter, Usage, CredentialVault, Notifications
      designsystem/ Theme, Buttons, Badges, RemoteImage, EmptyState, Skeleton, Toast
      features/     auth/ home/ cap/ edit/ record/ settings/ analytics/
      services/     ScreenRecordingService, UploadWorker, RecordingUploadWorker
    src/debug/      debug-only launch arguments and the network security config for local servers
    src/androidTest/ Compose and UI Automator tests against the fixture server
```

Three Gradle modules, not thirty. `capkit` holds everything iOS keeps in CapKit so the 131 unit tests can be ported one for one and run on a plain Linux runner with no emulator. `media` is separate because it is the only code that needs instrumented tests and the only code with real device risk. Feature folders inside `app` mirror [F] so a reviewer can put the Swift and Kotlin files side by side.

Package and application id: `so.cap.mobile`, matching the iOS bundle id, with a `.debug` suffix for debug builds so a debug and a store build can coexist. The final id is the publisher's call (Part 4, Q2).

## 2.4 iOS to Android mapping

| iOS | Source | Android | Notes |
|---|---|---|---|
| SwiftUI, @Observable models | apps/mobile-ios/Cap | Compose, state holders exposing StateFlow, ViewModel for screen models | |
| TabView with a Record tab that is really an action | [A]/CapApp.swift:176-184, :262-294 | Navigation bar with three destinations and a centre Record action; navigation rail on large screens | |
| NavigationStack paths, NavigationSplitView | [A]/CapApp.swift:156-158, [F]/Home/LibrarySplitView.swift | Navigation 3 back stacks per tab; Material 3 adaptive list-detail scene over the same back stack | Keeps the open Cap across fold, unfold and rotation |
| Liquid Glass | throughout | Material 3 tonal surfaces with Cap colours; optional blur on API 31 and later | Visual gap, needs design sign-off (Q11) |
| ContentUnavailableView | every empty and error state | One `EmptyState` composable | |
| Keychain item {apiKey, userId} | [K]/Storage.swift:27-89 | Keystore-wrapped file in `noBackupFilesDir` | Excluded from Auto Backup and device transfer, like "this device only" |
| First-launch keychain wipe | [A]/AppModel.swift:25-34 | Not needed: app data goes with the uninstall | |
| Re-check after first unlock | [A]/AppModel.swift:195-203 | Not direct-boot aware; the app only starts after unlock | |
| UserDefaults | B section 7.6 | DataStore Preferences, same key meanings | |
| JSON snapshot cache | [K]/Storage.swift:150-193 | Files in `cacheDir/snapshots/<userId>/` | |
| Image pipeline | [K]/ImagePipeline.swift | Coil with a 150 MiB disk cache, size-bucketed keys, an interceptor that adds Bearer only for the Cap origin and strips both auth headers on cross-origin redirects | |
| ASWebAuthenticationSession (ephemeral) | [F]/Auth/SignInModel.swift:101-123 | Auth Tab where supported, else an ephemeral Custom Tab, else a normal Custom Tab with a cap://auth intent filter | See risk R6 on redirect interception |
| SFSafariViewController sheet | [D]/SafariView.swift | Custom Tabs | |
| Open in Safari, dashboard links | [F]/Settings/SettingsView.swift:37-56, :87-111 | `ACTION_VIEW` to the default browser | |
| cap:// URL scheme | [C]/Info.plist:7-19 | Intent filters for cap://s/*, cap://auth | cap://record/stop needs no intent filter: the recording notification and its Stop action open it in MainActivity directly |
| Universal links (not enabled) | [C]/Cap.entitlements | App Links for https://cap.so/s/* would be new scope and need assetlinks.json on cap.so | Not parity (Q7) |
| APNs | [A]/PushNotifications.swift | FCM, blocked on server work | Q5 |
| Local notification "Your recording is saved" | [B]/SampleHandler.swift:288-301 | Notification from the recording service | |
| Live Activity: upload | [W]/UploadLiveActivity.swift | Progress notification; on Android 16 and later a promoted Live Update (`Notification.ProgressStyle`), verify the API at build time | Same phases and copy |
| Live Activity: screen recording | [W]/ScreenRecordingLiveActivity.swift | The foreground service notification with a chronometer and a Stop action | Stop works without opening the app, which iOS cannot do |
| WidgetKit extension | [W]/CapWidgetsBundle.swift | Nothing to port. A Glance widget or Quick Settings tile would be an extra | Finding 1 |
| ReplayKit broadcast extension | [B]/SampleHandler.swift | MediaProjection plus a foreground service of type mediaProjection, in process | No app group, hand-off or Darwin notifications |
| Broadcast mic toggle, app audio fallback | [B]/SampleHandler.swift:87-99 | AudioRecord for the microphone; AudioPlaybackCapture for app audio when the mic is off | Some apps opt out of playback capture; then the track is silence |
| Idle frame repeat for static screens | [B]/SampleHandler.swift:176-191 | Same: re-submit the last frame every 0.5 s so segments keep their rhythm | |
| AVCaptureSession | [F]/Record/CameraCapture.swift | Camera2: one repeating request into a SurfaceTexture; a GL renderer draws each frame to the viewfinder and to the encoder's input surface | The GL step rotates to upright 1080x1920 and un-mirrors the front camera, as iOS saves it; the encoder surface outlives a camera switch (2.5.1) |
| AVAssetWriter CMAF segments | [K]/SegmentWriter.swift | `media/SegmentWriter.kt`: MediaCodec plus `Fmp4Writer` | Section 2.5 |
| In-process AAC with priming trim and silence fill | [K]/SegmentWriter.swift:236-479 | MediaCodec AAC-LC, 48 kHz mono, 96 kbps, same gap rules | |
| Background URLSession | [K]/BackgroundUploads.swift, [K]/RecordingUploads.swift | WorkManager long-running work with a foreground notification (dataSync type); OkHttp inside | On Android 14 and later also evaluate user-initiated data transfer jobs |
| beginBackgroundTask | [A]/UploadCenter.swift:350-368 | Covered by the same worker | |
| handleEventsForBackgroundURLSession relaunch | [A]/CapApp.swift:40-55 | WorkManager restarts the worker after process death and reboot | |
| AVPlayer | [F]/Cap/CapDetailModel.swift:310-349 | Media3 ExoPlayer with a data source that adds Bearer for same-origin URLs only. capkit decides the origin with OkHttp's URL parser, so the player must load through OkHttp or be given the URL in the form SafeUrl.media returns: Media3's default data source opens a java.net.URL, which reads `https://cap.so\@evil.example/x` as evil.example where OkHttp reads cap.so | |
| AVPictureInPictureController | [F]/Cap/CapPlayer.swift:29-36 | Activity Picture in Picture with auto-enter | |
| AirPlay picker | [F]/Cap/CapPlayer.swift:62-72 | Leave out in v1; Cast needs Google Play services and a receiver app | Not behaviourally required (Q12) |
| Now Playing and remote commands, background audio mode | [F]/Cap/CapPlayer.swift:567-639, [C]/Info.plist:28-31 | Media3 MediaSession; a MediaSessionService if background audio should continue | |
| App-drawn captions | [F]/Cap/CapPlayer.swift:478-521 | A Compose overlay using the same cue and phrase logic in capkit | |
| AVMutableComposition preview | [F]/Edit/EditorModel.swift:28-38 | ExoPlayer playlist of clipped items over the same source, or Media3 CompositionPlayer; decided by a spike in the editor PR | |
| AVAssetImageGenerator filmstrip | [F]/Edit/EditorModel.swift:139-186 | MediaMetadataRetriever or Media3 frame extraction on the remote MP4 | Slow seeks on long-GOP sources (R4) |
| Swift Charts | [F]/Analytics/AnalyticsScreen.swift:272-373 | Compose Canvas | |
| PhotosPicker | [F]/Home/AddMenu.swift:54 | Android Photo Picker (ActivityResultContracts.PickVisualMedia) | No permission needed |
| fileImporter | [F]/Home/AddMenu.swift:55-58 | Storage Access Framework (OpenDocument) | |
| PHAssetCreationRequest, Photos add permission | [A]/PhotoLibrary.swift | MediaStore insert into Movies/Cap | No permission on API 29 and later |
| StoreKit storefront gate | [A]/WebUpgrade.swift | A build-time flag, off by default, until Cap decides the Play billing position | Q8 |
| UIImpactFeedbackGenerator, sensoryFeedback | A section 7.5 | HapticFeedbackConstants | |
| isIdleTimerDisabled | [F]/Record/RecordModel.swift:182, :199 | `keepScreenOn` on the recorder | |
| Orientation control | [A]/CapApp.swift:57-77 | Portrait on phones except fullscreen video; free rotation on large screens | Recent Android versions ignore orientation locks on large screens anyway (verify for API 37) |
| Privacy manifest | apps/mobile-ios/Cap/PrivacyInfo.xcprivacy | Play Data safety form with the same six data types | |
| Debug env hooks (CAP_DEBUG_*) | ios-tests-config.md section 1.2.1 | Instrumentation arguments and intent extras read only in `src/debug` | Release builds compile none of it |
| Dynamic Type, VoiceOver, Reduce Motion | A section 7.4 | Font scale, TalkBack semantics with the same labels, the system animation scale | |

## 2.5 Recording architecture

This is where the real work and the real risk are, so it gets its own section.

What the server needs (route.ts:3596-3741): per track, one init.mp4 and media segments named segment_001.m4s upward, indices consecutive from 1, each at most 10 s, uploaded by presigned PUT as video/mp4, then a completion call listing index and duration per segment. iOS produces these with AVAssetWriter's CMAF profile at a 2 s interval ([K]/SegmentWriter.swift:79-121).

Android design:

1. `VideoEncoder`: MediaCodec H.264 with a surface input, bitrate as on iOS (camera 4 Mbps; screen min(8 Mbps, max(2.5 Mbps, width x height x 2)), [B]/SampleHandler.swift:171-174), 30 fps, key-frame interval 2 s, no B-frames, High profile where the device offers it. A sync frame is requested at each 2 s boundary so every segment starts on a key frame.
2. `AudioEncoder`: AudioRecord (microphone) or AudioPlaybackCapture (app audio) into MediaCodec AAC-LC at 48 kHz mono, 96 kbps, with the iOS silence-fill rules ([K]/SegmentWriter.swift:127-163).
3. `Fmp4Writer`: turns encoded samples into ftyp plus moov (the init segment) and moof plus mdat pairs (media segments), one writer per track, cutting on the first key frame at or after each 2 s mark. Two ways to get there, to be settled by the spike in PR 10:
   - a. Media3's muxer module has a fragmented MP4 muxer. If its output can be split cleanly at top-level box boundaries into init and media segments, use it and write only the splitter.
   - b. Otherwise write the boxes directly. For one H.264 or AAC track with no B-frames this is a few hundred lines (ftyp, moov with mvex and trex, then moof with tfhd, tfdt and trun per segment) and has no dependency.
4. `SegmentWriter`: owns the two encoders and writers, shifts timestamps so the first sample is zero, skips non-monotonic samples, lets audio fail without stopping video, holds the last frame to the stop time, and reports each finished segment with its duration, exactly as [K]/SegmentWriter.swift does.
5. `RecordingUploads` in capkit: a direct port of [K]/RecordingUploads.swift and [K]/Recording.swift (job.json, target planner, three concurrent PUTs, retry and backoff, completion validation, crash recovery). The iOS hand-off, adoption and background-session parts are not ported. It is pure Kotlin and fully testable on the JVM against a local HTTP server.
6. Capture sources: camera frames come from Camera2 into a SurfaceTexture and pass through a GL renderer that rotates and crops to upright 1080x1920 (1920x1080 on large screens in landscape) and un-mirrors the front camera (2.5.1); screen frames come from a MediaProjection virtual display rendering into the encoder surface, thinned to 30 fps, with the last frame repeated every 0.5 s when the screen is static. The renderer stamps frames with the camera's own timestamps only while they stay within a second of the capture clock; otherwise it ties them to arrival. On Android 10, where the software encoder's input surface has no default size, it draws into an ImageReader of the right size and hands each image to the encoder through an ImageWriter. The microphone is read by `media/MicrophoneCapture.kt`.
7. Process model: camera recording runs in the foreground activity and stops when the app is backgrounded, the same outcome iOS has ([F]/Record/RecordModel.swift:271-273). Screen recording runs in `ScreenRecordingService`, a foreground service of type mediaProjection (plus microphone when the mic is on), which also uploads segments live. After stop, whatever is left is drained by `RecordingUploadWorker`.

### 2.5.1 Camera2 or CameraX

Two routes were on the table for getting camera frames into the encoder, and each had half of the right answer.

- Camera2 directly, with the capture session targeting the viewfinder surface and the MediaCodec input surface. The point in its favour is the mid-recording flip, which iOS allows by swapping the input inside one session ([F]/Record/CameraCapture.swift:200-214): the encoder's input surface belongs to the app, so it survives closing one camera and opening the other, and the recording carries on in the same segment sequence.
- CameraX for the device and preview, with a GL renderer between the camera and the encoder to produce upright, un-mirrored frames.

Decision: Camera2, and keep the GL stage. Reasons:

1. The flip needs the GL stage whichever API opens the camera. MediaCodec encodes the buffers it is given and does not rotate them, and the front and back sensors are normally mounted at different orientations (to be confirmed per device from `SENSOR_ORIENTATION` in PR 11). A session that feeds the encoder surface straight from the sensor would change picture orientation at the flip, and the front camera would be saved mirrored or not depending on the device. iOS records upright pixels with the front camera un-mirrored ([F]/Record/CameraCapture.swift:178-189), so the pixels have to be transformed before the encoder. A rotation flag in the container cannot express a change part-way through a track.
2. With the GL stage in place, the "surface survives a reopen" property holds for free: the camera only ever sees a SurfaceTexture owned by the renderer, the encoder only ever sees the renderer's output, and a flip is close, open, carry on, with the renderer holding the last frame across the gap.
3. What is then left for the camera layer is small: open a device, run one repeating request at a fixed 30 fps into one surface, and report disconnects and errors. Camera2 does that in one file with exact control of the request (record template, fixed frame-rate range, stabilisation) and gives the raw device callbacks the recorder's state machine wants: disconnected maps to the iOS "interrupted" event and error to its runtime error ([F]/Record/CameraCapture.swift:216-234). There is no 'resumed' event: after 'interrupted' the capture is closed and the recorder opens it again. CameraX's value is its use-case plumbing and VideoCapture, and this design uses neither.
4. It removes a dependency family, in keeping with 2.1.

Cost: CameraX carries workarounds for device-specific camera bugs that Camera2 code has to meet on its own. Mitigation: one conservative stream configuration (a single 1920x1080 preview-class stream), testing on real phones from PR 11, and keeping all camera code inside `media/CameraCapture.kt` so that swapping in a CameraX Preview feeding the same SurfaceTexture is a one-file change if a device forces it.

The gate: before any recorder UI is built, PR 10 must show that a recording made by this writer on the emulator and on one physical phone is accepted by a real Cap server's finaliser (queueDesktopSegmentsFinalization, apps/web/lib/desktop-segments-finalization.ts) and plays on the share page. The fixture server cannot prove this because it has no recording routes. If the finaliser rejects something about Android's output, that is found in week one instead of after the UI exists.

Platform rules to design around (to be re-verified against current documentation when the PR is written): capture consent is asked for every session and the token is single use on Android 14 and later; the foreground service must start after consent and before the virtual display; the user can choose to share one app instead of the whole screen; newer Android versions end projection when the device locks; sensitive content such as one-time codes can be hidden from capture by the system. Each of these maps to an existing iOS stop path ("stopped elsewhere", B section 2.5), so the app needs no new behaviour, only the right handling.

## 2.6 Shared contracts with the web API

Today there is no machine-readable contract to share: MobileApiContract is not in the generated spec and nothing emits one (web-api.md section 7). The plan therefore has three layers, cheapest first:

1. Hand-written Kotlin models and client that mirror [K]/Models.swift and [K]/APIClient.swift, with the same lenient decoding. This is what iOS does.
2. Shared fixtures. `capkit` tests decode the same five JSON files the iOS tests use ([T]/Fixtures: bootstrap.json, caps.json, cap-detail.json, analytics.json, org-settings.json) by pointing a test resource directory at them. Both clients are then pinned to identical payloads, including the deliberately broken entries. The Android CI path filter includes that directory so a fixture change re-runs the Android tests.
3. The same request-shape tests as iOS: every endpoint's method, path, query and body is asserted against a recording transport, ported from [T]/APIClientTests.swift, plus the endpoints iOS never tests (session/revoke, active-organization, folders, report, blocks, account deletion, image uploads; ios-tests-config.md section 6.2).

What would make drift detectable, and needs the maintainers: a small `feat(web)` change that exports `OpenApi.fromApi(MobileApiContract)` to a checked-in or CI-generated file. Android (and iOS) could then validate their models against it. I would propose it to Richie rather than include it, because it touches packages/web-domain (Q6).

UI tests reuse apps/mobile-ios/Fixtures/server.py in place rather than copying it. It binds 127.0.0.1 and returns absolute http://localhost:<port> URLs (server.py:12, :378), so the emulator reaches it through `adb reverse tcp:4310 tcp:4310`, which makes localhost inside the emulator point at the Mac. Its missing recording routes mean the recorder is verified against a real local Cap server instead (Part 5).

## 2.7 Monorepo fit

- Workspaces and Turbo: `apps/*` is a workspace glob (package.json:118-122), but a directory without a package.json is ignored by Bun and Turbo, which is how apps/mobile-ios sits there today. apps/mobile-android gets no package.json and no Turbo task. Gradle is the only build tool inside it.
- Biome: `biome ci . --linter-enabled=false` runs over the whole repo (ci.yml:180) with tabs for JSON and `vcs.useIgnoreFile` on (biome.json:3-7). Consequences: any JSON committed under apps/mobile-android must be tab-indented (the shared fixtures already are); Gradle's build output contains JSON, so apps/mobile-android/.gitignore must exist from the first commit or a local `biome ci` will trip over `build/`; Kotlin, Gradle scripts, XML, TOML and properties files are not Biome's business (the Swift, plist and Python files pass today; UNCONFIRMED until run, so PR 1 runs `bun run biome ci . --linter-enabled=false` as an acceptance check).
- AGENTS.md rules that bind this work: no code comments except hard-won context (AGENTS.md:8); conventional commits; never a Co-authored-by or any other trailer (AGENTS.md:88-90); do not start dev servers; tests wait on signals, not time. For Kotlin that means virtual time in coroutine tests, Compose test clocks and idling for UI tests, and no `Thread.sleep` or `delay` in tests.
- Kotlin hygiene, in the spirit of the repo's `-D warnings`: ktfmt through Spotless (a formatter with no options, like rustfmt and Biome), Kotlin warnings as errors, Android Lint with `warningsAsErrors` and a checked-in empty baseline.
- Commit and branch style, copied from the iOS history: subjects like `feat(mobile-android): add the email code step`, lower case, imperative, no full stop; branches `feat/mobile-android-<thing>`; server changes in their own `feat(web)` or `fix(web)` commits.
- CI: add `android: - 'apps/mobile-android/**'` (plus the shared fixtures path) to the change filter beside `ios` (ci.yml:86-87) and a job beside the iOS one (ci.yml:144-163):

```yaml
  android:
    name: Android
    needs: changes
    if: needs.changes.outputs.android == 'true'
    runs-on: blacksmith-8vcpu-ubuntu-2404
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-java@v6
        with: { distribution: temurin, java-version: 17 }
      - uses: gradle/actions/setup-gradle@v6
      - name: Check, test and build
        working-directory: apps/mobile-android
        run: ./gradlew spotlessCheck :capkit:test :app:testDebugUnitTest :app:lintDebug :app:assembleRelease :media:testDebugUnitTest :media:lintDebug
```

  This mirrors the iOS job (unit tests plus an unsigned release build), but on the Linux runner the rest of CI uses, so it costs less than the macOS job. Action versions are to be matched to what the repo already pins. Emulator tests stay out of CI, as the iOS UI tests do. How the merge-queue gate treats a new path-filtered job is UNCONFIRMED (scripts/ci/merge_queue.py was not read) and must be checked with the maintainers before an upstream PR.
- Docs: apps/mobile-android/README.md in the shape of the iOS one. AGENTS.md and CONTRIBUTING.md do not mention the iOS app, so they are left alone.
- Licence: the repo is AGPLv3 apart from named crates (LICENSE). PR 1 lists every dependency with its licence in the README, read from the published POMs: everything shipped in the app is Apache 2.0, and two test-only dependencies are not (JUnit 4 is under the Eclipse Public License 1.0 and Hamcrest under the New BSD licence).

## 2.8 Copy that has to change

The iOS strings name the platform in about a dozen places. These need a wording decision, ideally from Cap, before they are typed in (Q10):

| iOS string | Source | Proposed Android wording |
|---|---|---|
| "Sign out of Cap on this iPhone?" | [F]/Settings/SettingsView.swift:164 | "Sign out of Cap on this device?" |
| "You'll be signed out on this iPhone." | [F]/Settings/SettingsView.swift:377 | "You'll be signed out on this device." |
| "On this iPhone", "...push notifications on this iPhone, emails..." | [F]/Settings/NotificationSettingsView.swift:52, :69 | "On this device" |
| "Turn on in iOS Settings" | [F]/Settings/NotificationSettingsView.swift:99 | "Turn on in Settings" |
| "Opens your Cap dashboard in Safari", "Opens cap.so in Safari", "Open in Safari" | [F]/Settings/SettingsView.swift:55, :99, [F]/Cap/CapDetailView.swift:224, :463 | "in your browser", "Open in browser" |
| "You won't see their Caps or comments in Cap for iPhone." | [F]/Cap/CapDetailView.swift:140 | "...in Cap for Android." |
| "Save to Photos", "Saved to Photos", "Saving to Photos…", "Allow Cap to add videos in Settings > Privacy > Photos." | [F]/Cap/CapDetailView.swift:454, [F]/Cap/CapDetailModel.swift:784-807 | "Save to device", "Saved to your device"; no permission message needed |
| Screen recording steps naming the Dynamic Island and Lock Screen, and "Tap the record button, then **Start Recording**" | [F]/Record/ScreenRecording.swift:275-366 | "Tap record, then allow Cap to record your screen." / "Use any app. Cap keeps recording." / "Stop from the notification. Your link is ready straight away." |
| "Upload from Photos", "Upload from Files" | [F]/Home/AddMenu.swift:22-40 | Keep, or "Upload from gallery" |

Everything else is kept word for word, including accessibility labels, so one test plan can describe both apps (label inventory in ios-tests-config.md section 6.3).

## 2.9 What ships with no server change, and what does not

| Area | Works against today's server | Needs upstream server work |
|---|---|---|
| Email code sign-in, browser sign-in | Yes | Per-device keys, so Android does not sign out the iPhone (Q4); a safer redirect for Android (R6) |
| Library, Cap detail, playback, comments, reactions, transcript, summary | Yes | |
| File upload, Loom import | Yes | Source tag reads "cap-mobile-ios" (route.ts:3443, :3486) |
| Camera and screen recording | Yes, if the segment writer passes the PR 10 gate | |
| Editor, settings, analytics | Yes | |
| View counting | Yes | Recorded as browser "Cap for iOS", os "iOS" (route.ts:3022-3024) |
| Usage events | Accepted, but stored as platform "ios" with an iPhone user agent (apps/web/lib/mobile-events.ts:19-26, :57) | A platform field in MobileEventsInput (Mobile.ts:233-239). Until then Android sends none |
| Push notifications | No | FCM token schema, an FCM sender beside apps/web/lib/apns.ts, a Firebase project owned by Cap |
| https share links opening the app | No (not on iOS either) | /.well-known/assetlinks.json on cap.so |

---

# Part 3. Build plan as a PR stack

## 3.0 Rules for the stack

- Seventeen PRs in the base stack, three more that wait on server-side changes (3.3). Each one builds, installs, runs and can be reviewed alone, and each leaves the app in a usable state: a later PR never has to land for an earlier one to make sense.
- Built as draft PRs on the contributor's fork first, stacked with `gh stack`, one branch per PR named `feat/mobile-android-<slug>`. They are proposed to CapSoftware/Cap only once the maintainers have said they want them and in what shape (Part 4, Q1).
- One commit per real step. The step lists below are the commits. Nothing is split to raise a count, and a step that turns out to be two real changes becomes two commits. The planned total is about 167 commits across the base stack before review fixes (the iOS app took 83 commits and 15 PRs for 22,421 lines). That number is a consequence of the step lists, not a target.
- Commit subjects: `feat(mobile-android): ...`, `test(mobile-android): ...`, `build(mobile-android): ...`, `ci: ...`. No trailers of any kind. Tests land in the PR that adds the behaviour.
- One ordering choice worth stating: file upload comes before recording. Recording depends on the upload engine, target handling and notifications, and file upload is the low-risk way to prove those first.

Standing acceptance checks, run for every PR from apps/mobile-android unless the PR says otherwise:

```sh
./gradlew spotlessCheck :capkit:test :app:testDebugUnitTest :app:lintDebug :app:assembleDebug :app:assembleRelease :media:testDebugUnitTest :media:lintDebug
bun run biome ci . --linter-enabled=false        # from the repo root, when the PR adds or changes JSON
```

Standing emulator checks: the debug build installs and cold-starts with no entry in `adb logcat -b crash` on two AVDs, API 37 (primary) and API 29 (the floor); screenshots for the PR body are taken with `adb exec-out screencap -p` in light and dark; TalkBack reads the new screen's controls with the labels from the iOS inventory.

Emulator session used by most PRs (fixture data, no real account needed):

```sh
python3 apps/mobile-ios/Fixtures/server.py 4310          # needs ffmpeg on first run; both are installed
adb reverse tcp:4310 tcp:4310
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n so.cap.mobile.debug/so.cap.mobile.MainActivity \
  --es capApiBaseUrl http://localhost:4310 \
  --es capDebugSession 0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie
```

The two extras are read only by code in `app/src/debug`, the Android form of CAP_API_BASE_URL and CAP_DEBUG_SESSION ([A]/AppModel.swift:105-120, :206-219). The second fixture key, 1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e with user_empty, gives the empty free-plan account.

## 3.1 The stack at a glance

| # | Branch slug | What a reviewer can do when it lands | iOS source mirrored | Planned commits |
|---|---|---|---|---|
| 1 | scaffold | Build an empty app; CI is green | project, CI job | 8 |
| 2 | capkit-core | Run the ported unit tests for the API client, models and links | [K] APIClient, Models, Decoding, Links, Formatting | 12 |
| 3 | design-system | Open a component gallery and the four-tab shell | [D], [A]/ToastCenter.swift, [A]/CapApp.swift | 9 |
| 4 | auth | Sign in by email code or browser, stay signed in, sign out | [F]/Auth, [A]/AppModel.swift, [K]/Storage.swift | 11 |
| 5 | library | Browse Caps, folders, spaces and organisations | [F]/Home, [A]/SessionModel.swift, [A]/LibraryModel.swift | 13 |
| 6 | playback | Open a Cap and watch it, including locked Caps and deep links | [F]/Cap (model, view, player) | 14 |
| 7 | social | Comment, react, read transcript and summary | [F]/Cap/CapSections.swift, [K]/Social.swift | 10 |
| 8 | cap-management | Share, rename, protect, delete, report, block, save | [F]/Cap/CapDetailView.swift, [F]/Home/CapActions.swift | 9 |
| 9 | upload | Upload a video or photo, import from Loom | [A]/UploadCenter.swift, [A]/BackgroundUploadCoordinator.swift, [K]/UploadEngine.swift, [K]/BackgroundUploads.swift | 11 |
| 10 | recording-engine | Run tests that encode, segment and upload a synthetic recording | [K]/SegmentWriter.swift, Recording.swift, RecordingUploads.swift | 10 |
| 11 | camera-recorder | Record with the camera and get a link | [F]/Record (RecordView, RecordModel, CameraCapture, RecentRecordingsList) | 9 |
| 12 | screen-recorder | Record the screen and get a link | [F]/Record/ScreenRecording.swift, [B]/SampleHandler.swift | 9 |
| 13 | editor | Trim, split and cut a Cap | [F]/Edit, [K]/Editing.swift, [K]/TrimTrack.swift | 11 |
| 14 | settings | Edit profile, organisation, notification preferences; delete account | [F]/Settings | 9 |
| 15 | analytics | Read organisation and per-Cap analytics | [F]/Analytics | 7 |
| 16 | live-updates | See upload and recording progress outside the app with the iOS copy and states | [W], [K]/UploadActivity.swift | 6 |
| 17 | large-screens-polish | Use the app on a tablet or foldable; pass the accessibility pass | [F]/Home/LibrarySplitView.swift, A section 7.6 | 9 |
| 18 | usage-events (waits on server) | Send usage events once the server can label Android | [A]/Usage.swift, [K]/Analytics.swift | 5 |
| 19 | push (waits on server) | Receive comment and view notifications | [A]/PushNotifications.swift | 6 |
| 20 | app-links (new scope, waits on server) | Open https://cap.so/s/<id> in the app | none | 3 |

## 3.2 The PRs

### PR 1. Scaffold and CI

Scope: an empty Compose app and an empty capkit module that build, format, lint and test, wired into CI and invisible to Bun, Turbo and Biome.

Files: apps/mobile-android/{settings.gradle.kts, build.gradle.kts, gradle.properties, gradlew, gradlew.bat, gradle/wrapper/*, gradle/libs.versions.toml, .gitignore, README.md}; capkit/build.gradle.kts and one placeholder test; app/build.gradle.kts, AndroidManifest.xml, CapApplication.kt, MainActivity.kt, res (adaptive icon placeholder from the existing AppIcon.png, themes), src/debug/res/xml/network_security_config.xml; .github/workflows/ci.yml (filter and job).

Commits: (1) Gradle wrapper, settings and version catalogue; (2) capkit JVM module with a placeholder test; (3) app module with an empty Compose activity; (4) Spotless with ktfmt, warnings as errors, lint settings; (5) debug and release build types, debug-only cleartext for local hosts; (6) ignore Gradle and IDE output; (7) CI filter and Android job; (8) README with build, run and dependency licences.

Acceptance: standing checks pass locally with `JAVA_HOME` set to JDK 17; `bun run biome ci . --linter-enabled=false` and `bun install` behave exactly as before (proves Bun, Turbo and Biome ignore the directory); the CI job runs on the fork PR and is skipped on a PR that touches nothing under apps/mobile-android; the wrapper jar passes Gradle's wrapper validation; the release APK builds unsigned.

Emulator: install the debug APK on API 37 and API 29, launch, see a blank screen titled "Cap", no crash. Screenshot of each.

### PR 2. CapKit core

Scope: everything a screen needs to talk to the server, with no UI. Environment and URL rules, CapID, share links, deep-link and auth-callback parsing, validators, lenient decoding, all models, the error model, the client transport (headers, Bearer, video-access header, an unauthorised callback that carries the credentials that failed, single GET retry, refused redirects) and every endpoint.

Files: capkit/src/main/kotlin/so/cap/kit/{Environment.kt, Links.kt, Decoding.kt, Models.kt, ApiError.kt, ApiClient.kt, Formatting.kt}; tests ApiClientTest, DecodingTest, LinkTest, UtilityTest; test resources pointing at [T]/Fixtures.

Commits: (1) environment and base URL validation; (2) CapID, share URLs and the deep-link parser; (3) email, code and auth-callback validators; (4) lenient decoding helpers; (5) user, bootstrap, organisation, space and folder models; (6) Cap summary, upload progress, detail, comment and viewer models; (7) analytics, organisation settings, playback and upload-target models; (8) error model and status mapping; (9) client transport; (10) endpoints; (11) formatting helpers; (12) decode the shared iOS fixtures.

Acceptance: `./gradlew :capkit:test` passes with the 16 tests of the APIClientTests suite, DecodingTests (8), LinkTests (14) and the 3 FormattingTests in UtilityTests.swift ported test for test (the other 3 tests in APIClientTests.swift are CredentialVaultTests and belong with the vault in PR 4; UtilityTests has no validator tests, the validators are covered by LinkTests), plus request-shape tests for the endpoints iOS leaves untested (ios-tests-config.md section 6.2); the module has no Android import (enforced by it being a plain JVM module); tests use a loopback HTTP server from the JDK, no mocks and no sleeps.

Emulator: none needed; the app is unchanged. This PR is reviewed from the tests.

### PR 3. Design system and app shell

Scope: theme (colours from 1.6 for light and dark, type scale, shapes, motion constants), the reusable components, the toast host, the image pipeline, and the four-destination shell with placeholder pages.

Files: app/.../designsystem/{Theme.kt, Color.kt, Type.kt, Buttons.kt, Badges.kt, SectionHeader.kt, StatLabel.kt, ErrorText.kt, EmptyState.kt, Skeleton.kt, Toast.kt, RemoteImage.kt, Avatar.kt, OrganizationIcon.kt, CapThumbnail.kt}; app/.../app/{AppServices.kt, ToastCenter.kt}; app/.../MainShell.kt; app/src/debug/.../GalleryActivity.kt.

Commits: (1) colours and type; (2) shapes, spacing and motion; (3) ink, provider and tonal buttons; (4) error text, section header, stat label and badges; (5) toast host with haptics and announcement; (6) image pipeline, avatar, organisation icon and thumbnail; (7) empty state and skeleton; (8) tab shell with the Record action; (9) debug gallery and a Compose test that renders every component.

Acceptance: standing checks; the gallery test renders each component in light, dark and at font scale 2.0 without clipping; an image request to a non-Cap host carries no Authorization header (unit test on the interceptor).

Emulator: open the gallery (`adb shell am start -n so.cap.mobile.debug/so.cap.mobile.GalleryActivity`); screenshot every component in light and dark beside the iOS screenshots; tap through the four tabs; the Record action opens a placeholder full-screen page and returns.

### PR 4. Auth

Scope: the sign-in screen (both steps, hero as the final lockup with a short fade, static under reduced motion), email code flow, browser sign-in, credential vault, session restore, forced sign-out on 401, sign-out with server revoke, and a minimal Settings page holding Version and Sign out so the flow can be exercised end to end.

Files: app/.../features/auth/{SignInScreen.kt, SignInModel.kt, CodeField.kt, SignInHero.kt}; app/.../app/{AppModel.kt, CredentialVault.kt}; app/.../features/settings/SettingsScreen.kt (minimal); manifest intent filter for cap://auth; res/xml backup rules; src/debug launch-argument reader.

Commits: (1) credential vault with an instrumented round-trip test; (2) app phases, session restore and backup exclusion; (3) sign-in layout and hero; (4) email step; (5) code step with six boxes, auto-submit and resend timer; (6) browser sign-in and the cap://auth callback; (7) error copy; (8) 401 handling and the expired-session notice; (9) sign-out and the minimal settings page; (10) debug launch arguments; (11) UI tests against the fixture.

Acceptance: standing checks; UI tests cover: invalid email message, code 123456 signs in, a wrong code shows "That code didn't work...", resend countdown, sign-out returns to sign-in, relaunch stays signed in; the vault file is excluded by the backup and device-transfer rules and is not readable as plain text; a 401 from any call signs out with the notice.

Emulator: fixture session without the seeded key. Sign in with any email and 123456; kill and relaunch (still signed in); sign out. For browser sign-in, point the app at https://cap.so with a real account once (the contributor's own) and confirm the Google and Apple buttons return to the app through cap://auth. Screenshots: start step, code step, error state, dark mode, font scale 2.0 with the keyboard up on a small-screen AVD.

### PR 5. Library

Scope: session bootstrap and plan, cache-first library with paging and the processing poll, the Caps home with all states, folders, the scope bar with spaces and the organisation switcher, Cap row actions, the Add menu shell, New folder and Open a Cap link.

Files: capkit SnapshotCache.kt; app/.../app/{SessionModel.kt, LibraryModel.kt}; app/.../features/home/{HomeScreen.kt, LibraryContent.kt, CapCard.kt, FolderStrip.kt, FolderScreen.kt, ScopeBar.kt, CapActions.kt, AddMenu.kt, NewFolderSheet.kt, OpenLinkSheet.kt}.

Commits: (1) session model, cache first; (2) snapshot cache; (3) library model with refresh and generation counter; (4) paging and load-more retry; (5) processing poll; (6) home list, Cap card and states; (7) pull to refresh; (8) folder strip and folder screen; (9) scope bar, organisation switch and scope persistence; (10) Cap actions menu; (11) Add menu and New folder; (12) Open a Cap link; (13) UI tests.

Acceptance: standing checks; unit tests for the library model (stale-response discard, dedupe on load more, poll backoff 3 s to 15 s on virtual time); UI tests against the fixture: list loads, scroll loads page 2, scope chips switch, a private toggle updates and rolls back on a forced error, delete confirms with the exact iOS wording, empty account shows "No Caps yet".

Emulator: seeded fixture session. Scroll the stress Caps, switch scope and organisation, open a folder, long-press a Cap for the menu, create a folder (the fixture returns 404 for folders, so this one step is checked against a real server later, in PR 9's session), paste a share link. Turn on aeroplane mode: the cached list stays and a toast reports offline. Screenshots: list, skeleton, empty, error, scope bar, menu, both sheets.

### PR 6. Cap detail and playback

Scope: the detail screen with its five states, the Media3 player for HLS and MP4, the control overlay, scrubber with chapter gaps, speed menu, app-drawn captions, fullscreen with landscape, Picture in Picture, media session, the password gate with the video-access token, polling while processing, view counting, and cap://s deep links with ?t= and ?comment=.

Files: capkit WebVtt.kt; app/.../features/cap/{CapDetailScreen.kt, CapDetailModel.kt, CapPlayer.kt, PlayerControls.kt, Timeline.kt, Captions.kt, PasswordGate.kt}; manifest: intent filter for cap://s, PiP flags on the activity.

Commits: (1) detail model: load, access check, states; (2) header and state screens; (3) player attach with same-origin auth only; (4) controls overlay with auto-hide and double tap; (5) scrubber; (6) speed menu and persistence; (7) fullscreen and orientation; (8) Picture in Picture; (9) media session; (10) captions; (11) password gate; (12) processing poll; (13) view counting; (14) deep links and tests.

Acceptance: standing checks; unit tests port the VTT parser, cue lookup and phrase splitting; UI tests: play and pause, speed change persists across relaunch, wrong password shows "That password didn't work." and letmein unlocks, `adb shell am start -a android.intent.action.VIEW -d "cap://s/<id>?t=30"` opens the Cap at 30 s; the Bearer header is never sent to a storage host (data-source unit test).

Emulator: fixture session. Play demo.mp4 and long.mp4, scrub, change speed, toggle captions, go fullscreen and rotate, press Home during playback and confirm PiP, check the media notification controls, open the locked Cap. A segmented (HLS) Cap is checked against a real server in PR 10's session. Screenshots: each state, controls, fullscreen, PiP, password gate.

### PR 7. Comments, reactions, transcript and summary

Scope: the three sections under the player, with the section selector: comment threads with sort orders, composer with the timestamp pin, optimistic send, replies, delete; the reaction bar, optimistic reactions and bursts over the video; timeline markers; transcript list with active row, search and copy or share; summary and chapters with their generating and empty states.

Files: capkit Social.kt; app/.../features/cap/{CommentsSection.kt, Composer.kt, Reactions.kt, TimelineMarkers.kt, TranscriptSection.kt, SummarySection.kt}.

Commits: (1) thread model with tests; (2) comment list and rows; (3) composer, pin and optimistic send; (4) replies, collapse and highlight; (5) delete; (6) reactions and bursts; (7) timeline markers; (8) transcript list and search; (9) transcript copy and share; (10) summary and chapters.

Acceptance: standing checks; SocialTests (11) ported; UI tests: post a comment and see "Sending…" become the server comment, reply, delete with confirmation, react, search the transcript, tap a chapter to seek; a failed send restores the draft.

Emulator: fixture session on a Cap with comments. Exercise each section with the keyboard up on a small-screen AVD to confirm the video steps aside as on iOS ([F]/Cap/CapDetailView.swift:152-158). Screenshots: each section, empty states, the composer with a pin.

### PR 8. Sharing and Cap management

Scope: the More menu and its flows: copy link and copy link at time, open in browser, system share, visibility and link access, rename, set or remove password, delete, report, block owner, save to device, and the entry points for Analytics and Edit (shown, routed to placeholders until PRs 13 and 15).

Files: app/.../features/cap/{MoreMenu.kt, RenameDialog.kt, PasswordSheet.kt, ReportDialog.kt, BlockDialog.kt, SaveToDevice.kt}.

Commits: (1) copy, open and share; (2) visibility and link access; (3) rename; (4) password; (5) delete; (6) report; (7) block; (8) save to device through MediaStore; (9) UI tests.

Acceptance: standing checks; UI tests: visibility toggles with the three iOS toast texts, rename trims and caps at 255, delete closes the screen and removes the row; a saved video appears in `adb shell content query --uri content://media/external/video/media`; no storage permission is declared in the merged manifest.

Emulator: fixture session for owner flows; the empty account or a second real account for viewer flows (report, block). Save a Cap and open it in the system gallery. Screenshots: menu as owner and as viewer, each dialog.

### PR 9. File upload and Loom import

Scope: pipeline A end to end: pick from the Photo Picker or Files, stage and probe, create, transfer to an s3Post, put or driveResumable target, report progress, complete with retry, survive process death; the in-list banner; a plain progress notification; Loom import with its status poll.

Files: capkit {UploadEngine.kt, PendingUploads.kt}; app/.../app/{UploadCenter.kt, MediaProbe.kt}; app/.../services/UploadWorker.kt; app/.../features/home/{UploadBanner.kt, LoomImportSheet.kt}; manifest: POST_NOTIFICATIONS, foreground service type dataSync.

Commits: (1) request builder for the three target kinds with tests; (2) sending a request to storage, once, with a loopback test per target kind; (3) pending-upload store; (4) staging, probing and image re-encode; (5) upload worker; (6) progress reporting; (7) completion and retry; (8) upload centre and banner; (9) Photos and Files entries; (10) Loom import; (11) progress notification; (12) tests.

Acceptance: standing checks; BackgroundUploadTests (5) and the upload parts of UtilityTests ported; a JVM test uploads to a loopback server for each target kind and asserts headers (no Authorization, no reserved headers, correct Content-Range); UI test with the fixture: pick a file pushed with `adb push`, see "Uploading", then "Uploaded"; kill the backgrounded app's process mid-transfer with `adb shell am kill` (not `force-stop`, which also cancels scheduled work) and confirm the worker finishes the transfer and the completion call.

Emulator: fixture session for the happy path. Then a real Cap server (Part 5): upload a 200 MB file on the API 37 AVD, background the app, confirm the notification progresses and the Cap plays on the share page; repeat with aeroplane mode toggled mid-transfer. Screenshots: banner in each phase, notification, Loom sheet.

### PR 10. Recording engine (no UI)

Scope: the gate from section 2.5. The segment writer (H.264 and AAC encoders, fragmented MP4 writer, silence fill, finish semantics) in `media`, and the recording job, target planner, upload state machine, completion validation and crash recovery in `capkit`.

Files: capkit {Recording.kt, RecordingUploads.kt}; media {SegmentWriter.kt, Fmp4Writer.kt, VideoEncoder.kt, AudioEncoder.kt} and androidTest; app/.../services/RecordingUploadWorker.kt; a debug-only screen that records a generated test pattern.

Commits: (1) job model and segment naming; (2) target planner; (3) completion validation; (4) upload state machine with a loopback storage server; (5) crash recovery and resume; (6) fragmented MP4 writer; (7) video encoder wrapper; (8) audio encoder and silence fill; (9) segment writer; (10) instrumented tests on synthetic frames.

Acceptance: RecordingTests ported and passing on the JVM: the 8 model and planner tests and 4 of the 5 upload tests in capkit, the 3 writer tests in media. aHandedOffRecordingIsFinishedByCapOnce is not ported because Android has no second process to hand over to; instrumented tests on the emulator encode 10 s of generated frames and tone and assert: init.mp4 and segment_001.m4s onward exist per track, every media segment starts with a key frame, durations are 2 s within a frame, the concatenation init plus segments is accepted by `ffprobe` on the Mac. The gate itself: a recording from the debug screen, made on the emulator and on one physical phone, is completed against a real Cap server, finalises and plays on the share page with correct duration and audio in sync. The PR body carries the ffprobe output and the share-page screenshot. If the finaliser rejects it, the writer is fixed here before PR 11 starts.

Emulator: real Cap server session (Part 5). Run the debug pattern recorder for 10 s, 2 min and 6 min (the last on a free account to see the server's 403 and the client message). Kill the app mid-recording, relaunch and confirm the job is finished with what reached disk.

### PR 11. Camera recorder

Scope: the recorder screen in camera mode: capture mode switch with "coming soon" modes, camera and screen mode picker (screen disabled until PR 12), preview, record button, timer with the free-plan suffix, flip, permission and unavailable states, the state machine, too-short discard, discard confirmation, the free-plan stop, stop on backgrounding, the recent recordings list with automatic link copy.

Files: media {CameraCapture.kt, GlFrameRenderer.kt, MicrophoneCapture.kt}; app/.../features/record/{RecordScreen.kt, RecordModel.kt, CameraRecorder.kt, RecordButton.kt, RecordTimer.kt, RecentRecordingsList.kt}; app/.../app/RecordingCoordinator.kt; manifest: CAMERA and RECORD_AUDIO come from the media module's manifest, and the app declares the camera and microphone features as not required.

Commits: (1) render camera frames upright through GL, capture the microphone as 48 kHz mono, and open, flip and close the camera with Camera2, as three commits; then wait for unfinished recording jobs without taking events, because the recent list becomes a second collector of the recording events; (2) record state machine, with the camera driven through commands so it runs on the JVM; (3) recorder UI; (4) permission flows and blocked views; (5) free-plan limit and too-short discard; (6) discard and teardown; (7) stop on backgrounding and interruptions; (8) recent recordings and link copy; (9) tests. There is no file-backed camera source: the emulator's image cameras (`-camera-back imagefile:...`) give the media tests a known picture instead.

Acceptance: standing checks; state-machine unit tests cover every row of the transition table in B section 2.2 on virtual time (the 300 s limit does not wait 300 s); a recording under 1 s deletes the server Cap; the saved video is upright and not mirrored for the front camera; flipping the camera mid-recording yields one recording whose segment indices stay consecutive and whose picture stays upright on both sides of the flip.

Emulator: real Cap server session. The AVD's front camera can be mapped to the Mac's webcam and the back camera to the emulator's virtual scene, so both are testable. Record 15 s front, flip mid-recording, stop; the link is on the clipboard and the Cap plays. Deny the camera permission and check the blocked view and "Open Settings". Press Home while recording and confirm the recording is kept. Screenshots: ready, recording, last 30 s warning (debug clock), blocked, recent list.

### PR 12. Screen recorder

Scope: screen mode end to end in one process: consent, the foreground service, the virtual display into the encoder with 30 fps thinning and idle-frame repeat, microphone or app audio, the ongoing notification with timer and Stop, every stop path (notification, in app, system stop, device lock, free-plan limit), finishing, the completion notification and link copy.

Files: media/ScreenCapture.kt; app/.../services/ScreenRecordingService.kt; app/.../features/record/ScreenModePanel.kt; manifest: foreground service types mediaProjection and microphone.

Commits: (1) consent flow and service start; (2) virtual display, thinning and idle frames; (3) audio source selection; (4) screen panel UI and copy; (5) ongoing notification with Stop; (6) stop paths and finishing; (7) completion notification and link copy; (8) coordinator integration; (9) UI Automator test that accepts the system dialog and stops from the notification.

Acceptance: standing checks; the UI Automator test passes on API 37 and API 29; a 10 s recording of a static screen yields five 2 s segments (idle-frame repeat works); stopping from the notification never opens the app; a recording under 1 s is discarded and its Cap deleted.

Emulator: real Cap server session. Record the home screen and another app with the mic on, then with the mic off while a video plays; stop from the notification; lock the device mid-recording; choose "share one app" in the system dialog and switch apps. Each case must end with a playable Cap or a clear message. Then repeat the basic case on a physical phone, because emulator encoders are not representative. Screenshots: panel idle and recording, system dialog, notification, completion notification.

### PR 13. Editor

Scope: the editor opened from the More menu: gate handling, the kept-ranges model, preview playback of the edit, filmstrip, the trim timeline with its gestures and zoom-on-hold, split, delete, undo, redo, save, restore original, and the refresh of the detail screen afterwards.

Files: capkit {Editing.kt, TrimTrack.kt}; app/.../features/edit/{EditorScreen.kt, EditorModel.kt, EditorTimeline.kt, Filmstrip.kt, EditorPreview.kt}.

Commits: (1) timeline model and operations with tests; (2) trim geometry with tests; (3) edit API; (4) entry and gating; (5) preview from kept ranges; (6) filmstrip; (7) timeline UI; (8) trim gestures and zoom; (9) split, delete, undo, redo; (10) save, restore and post-save refresh; (11) UI tests.

Acceptance: standing checks; EditingTests (9) and TrimTrackTests (9) ported; UI tests: split makes "Clip 2", delete removes it, undo restores, save posts the expected keepRanges, Cancel with changes asks "Discard your changes?"; the first commit of step 5 is a short spike choosing between an ExoPlayer clipped playlist and CompositionPlayer, with the choice and why in the commit body.

Emulator: fixture session on port 4310 for the UI (the fixture logs the EDIT body); a real server to see the edited Cap re-render and replace the video. Check scrubbing stays responsive on long.mp4. Screenshots: untouched, split, trimming with the readout bubble, zoomed, discard dialog.

### PR 14. Settings

Scope: the full settings tree replacing the minimal page from PR 4: account and plan rows, organisation picker, organisation settings and icon, profile and photo, notification preferences with the save queue, permissions and browser links, help and legal, delete account. The upgrade link stays behind a build flag that is off (Q8).

Files: app/.../features/settings/{SettingsScreen.kt, ProfileScreen.kt, OrganizationScreen.kt, NotificationSettingsScreen.kt, DeleteAccountScreen.kt, ImagePickerControl.kt}; app/.../app/ImageEncoder.kt.

Commits: (1) root sections; (2) plan row and refresh on resume; (3) profile name; (4) image picker and encoder, profile photo; (5) organisation settings and icon; (6) notification preferences; (7) delete account; (8) links, permissions and version; (9) tests.

Acceptance: standing checks; the image encoder test reproduces the 1,024 px and 1 MiB ladder ([K]/ImageCoding.swift:35-88); the notification queue test shows out-of-order responses cannot revert a switch (the class of bug in upstream issue #3150, "Mobile Cap settings revert when independent saves finish out of order"); UI tests: Free and Cap Pro rows, toggles, the DELETE confirmation enabling the button.

Emulator: fixture session for layout and toggles; a real server for profile, photo, organisation and deletion on a throwaway account (the fixture has none of those routes). Screenshots: each screen, light and dark.

### PR 15. Analytics

Scope: the Analytics tab and the per-Cap screen: range picker, states, metric tiles, the area chart with scrubbing and haptics, breakdown cards with tabs, Top Caps, the space filter, disk cache for organisation data.

Files: app/.../features/analytics/{AnalyticsScreen.kt, AnalyticsModel.kt, TrendChart.kt, BreakdownCard.kt, MetricTile.kt}.

Commits: (1) model and cache; (2) range picker and states; (3) metric tiles; (4) trend chart; (5) breakdown cards; (6) Top Caps and the per-Cap route; (7) tests.

Acceptance: standing checks; model tests for cache-first load and the Pro-required state; a screenshot test of the chart at three data shapes (empty, one point, many); UI test: switching range re-queries with 24h, 7d, 30d, lifetime.

Emulator: fixture session (it generates analytics); the empty account shows the Pro state. Drag across the chart and check the subtitle and haptic. Screenshots: loaded, Pro required, error, skeleton, per-Cap.

### PR 16. Live Updates (the CapWidgets counterpart)

Scope: bring the notifications from PRs 9, 11 and 12 to parity with the two Live Activities: the same kinds, phases and copy, the "in the background" stale state, throttling, dismissal timings, the "Saving your recording" state, taps that open cap://s/<id>, and on Android 16 and later the promoted progress style with a status-bar chip.

Files: app/.../app/Notifications.kt; app/.../services/{UploadWorker.kt, ScreenRecordingService.kt} (use the shared builder); res: channels and strings.

Commits: (1) channels and a shared builder; (2) upload phases, copy and stale state; (3) recording stopping state; (4) promoted Live Update style with a fallback; (5) taps open the Cap; (6) tests.

Acceptance: standing checks; a unit test maps every (kind, phase) pair to the iOS status line ([W]/UploadLiveActivity.swift:56-83); UI Automator reads the notification shade during an upload and after completion; nothing is posted when the notification permission is denied and the upload still completes.

Emulator: fixture session, upload a file and watch the shade through preparing, uploading, finishing and done on API 37 (promoted style) and API 29 (plain style). Screenshots of each phase on both.

Optional and outside parity, only if Cap wants it: a Quick Settings tile or a one-button Glance widget that starts a screen recording. Neither exists on iOS.

### PR 17. Large screens, accessibility and release polish

Scope: the two-pane Caps layout over the shared back stack with the "Pick a Cap" placeholder and compact rows, readable widths for settings and sign-in, the wide analytics layout, the orientation policy, a TalkBack and font-scale pass against the iOS label inventory, edge-to-edge and predictive back, R8 rules, a baseline profile, and the store notes in the README.

Files: app/.../features/home/{LibraryTwoPane.kt, CapRow.kt}; touch-ups across features; app/proguard-rules.pro; a baseline profile module; README.md.

Commits: (1) two-pane layout; (2) readable widths and wide analytics; (3) orientation policy; (4) TalkBack labels; (5) font scale and reduced motion fixes; (6) edge-to-edge and predictive back; (7) R8 rules with a release smoke test; (8) baseline profile; (9) large-screen UI tests and README.

Acceptance: standing checks; the LargeScreenUITests (4) equivalents pass on a tablet AVD; the release build with R8 signs in, plays, uploads and records (reflection and serialisation survive shrinking); Android Lint accessibility checks are clean; cold start measured before and after the baseline profile on the same AVD and reported as measured numbers.

Emulator: tablet and foldable AVDs. Fold and unfold with a Cap open and confirm it stays open; open the editor and rotate; run TalkBack through sign-in, library, player and recorder. Screenshots: two-pane, folded, settings width, analytics wide.

### PRs 18 to 20. Waiting on server-side changes (3.3)

- PR 18, usage events: port [K]/Analytics.swift (queue, batching at 20 events or 30 s, retry, one-week and 500-event limits) and AnalyticsTests (26), with the event names from B section 7.6. Ships disabled until S1 lands; then the flag flips. Commits: (1) queue and batching; (2) persistence and retry; (3) call sites; (4) disable on debug and non-local hosts; (5) tests.
- PR 19, push: FCM in its own module so the base app has no Firebase dependency, token registration, the permission prompt after the first upload, tap-to-open. Needs S2 and the Firebase project in Q5. Commits: (1) module and manifest; (2) token registration and removal; (3) permission prompt timing; (4) notification rendering and channels; (5) tap handling; (6) tests.
- PR 20, App Links: verified https://cap.so/s/* links. New scope, needs S3. Commits: (1) intent filter with auto-verify; (2) link handling shares the cap://s path; (3) tests.

## 3.3 Server-side PRs the last three wait on

These are changes to apps/web and packages/, so they are upstream work that needs the maintainers to agree and, for push, to own the credentials. They are listed so the dependency is explicit; none of them is started here.

| # | Server PR | What it changes | Unblocks |
|---|---|---|---|
| S1 | `feat(web): label mobile events and views by platform` | An optional platform on `MobileEventsInput.app` (Mobile.ts:233-239), used by `mobileUserAgent` and the `properties.platform` line (apps/web/lib/mobile-events.ts:19-26, :57) instead of the fixed iPhone values; the same for the view-tracking strings (route.ts:3022-3024) and the upload source tag (route.ts:3443, :3486). Absent platform keeps today's iOS behaviour, so the iPhone app is unaffected. Tests beside apps/web/__tests__/unit/mobile-events.test.ts | PR 18 |
| S2 | `feat(web): send push to Android through FCM` | A platform or provider on push tokens: a column on mobile_push_tokens (packages/database/schema.ts:1105), so a Drizzle schema change with `bun run db:generate` and the generated migration committed; `MobilePushTokenInput` accepting FCM tokens, which contain characters outside hex, and not requiring the APNs-only `environment` value of sandbox or production (Mobile.ts:201-204; the column is also an enum of those two, schema.ts:1113-1116); the token column is 200 characters (schema.ts:1110) and FCM does not promise a token length, so it may need widening (verify); an FCM HTTP v1 sender beside apps/web/lib/apns.ts, whose payload is APNs-shaped (apps/web/lib/apns.ts:92-97), with its project id and service-account secret in the server environment; apps/web/lib/mobile-push.ts choosing the sender per token. Needs a Firebase project owned by Cap. Tests beside mobile-push.test.ts and apns.test.ts | PR 19 |
| S3 | `feat(web): serve assetlinks.json for Android App Links` | A /.well-known/assetlinks.json route under apps/web/app/.well-known naming the Android package and its signing certificate fingerprint, which only exists once the publisher and signing key are settled (Q2) | PR 20 |

Smaller server items that are not PRs in this plan but are raised as questions in Part 4: per-device mobile keys (Q4), an OpenAPI export of the mobile contract (Q6) and a sign-in redirect that cannot be intercepted on Android (R6).

## 3.4 What "done" means for the stack

Every screen in 1.3 exists; every endpoint in 1.4 is called by the same flow as on iOS; the 131 CapKit tests have Kotlin counterparts; the 52 iOS UI test scenarios that make sense on Android have counterparts that run on a local emulator; a camera and a screen recording made on a physical phone play on cap.so. Push, usage events and https links are explicitly listed as waiting on the server, not silently missing.

---

# Part 4. Risks and open questions

## 4.1 Questions only Richie or the Cap maintainers can answer

| # | Question | Why it matters | Evidence |
|---|---|---|---|
| Q1 | Does Cap want an Android app in this repo at all, and if so in what shape: one foundation PR like #3880 followed by small ones, or a reviewed stack? | Everything else depends on it. An unsolicited app of this size is a large review load | The Expo app was iOS only (`platforms: ["ios"]`, apps/mobile/app.config.js at ea1372851^) and was removed in favour of native iOS; no Android app issue or PR turned up in a search of CapSoftware/Cap issues and PRs on 30 Nov (search was by keyword, not exhaustive) |
| Q2 | Who publishes? Play Console account, application id (so.cap.mobile?), signing key custody, and whether a GitHub release APK is acceptable in the meantime | The name, logo and application id are Cap's, so the store account and signing key have to be too | iOS uses bundle id so.cap.mobile under team 47B7FCLL43 (apps/mobile-ios/README.md:83) |
| Q3 | Will the server stop labelling every mobile client as iOS? | Otherwise Android usage, views and uploads are recorded as iPhone | apps/web/lib/mobile-events.ts:19-26, :57; route.ts:3022-3024, :3443, :3486; Mobile.ts:1146 |
| Q4 | Can mobile keys be per device or per platform instead of one per user? | Today signing in on Android signs the user out of their iPhone | route.ts:563-592; desktop keeps up to 20 (apps/web/app/api/desktop/[...route]/session.ts:111-165) |
| Q5 | Push: will Cap add FCM (token schema, sender, a Firebase project it owns), or should Android ship without push? FCM also needs Google Play services, so phones without them would get no push; is that acceptable? | No Android push is possible today | Mobile.ts:201-204; apps/web/lib/apns.ts; apps/web/lib/mobile-push.ts:25-75 |
| Q6 | Is /api/mobile a contract a second client may rely on? It has no version and changes with the iPhone app. Would Cap accept exporting it as OpenAPI so both apps can be checked against it? | A change made for iOS would silently break Android; an exported contract is the only way to detect drift without a live server | MobileApiContract is not in packages/web-domain/src/Http/Api.ts; packages/web-domain/scripts/generate-openapi.ts:10 |
| Q7 | Are verified https share links wanted (assetlinks.json for Android, and the matching file for iOS)? | Not parity: iOS does not have them yet either | apps/mobile-ios/README.md:83; apps/web/app/.well-known has only api-catalog, mcp and oauth routes |
| Q8 | What is Cap's position on upgrade links under Google Play's payments rules? | iOS shows the dashboard upgrade link only on the US storefront, an App Store rule. Play's rules are different and change by region. The plan ships with the link off | [A]/WebUpgrade.swift:4-28; [F]/Settings/SettingsView.swift:37-56; [F]/Record/RecordView.swift:367-394 |
| Q9 | Minimum Android version: 10 (API 29, wide reach) or 14 (API 34, far fewer code paths, closer to the iOS "newest only" stance)? | Sets the amount of version-specific code in the recorder, picker and notifications | iOS targets 26.0 only ([P]:500) |
| Q10 | Sign-off on the Android wording in section 2.8 | About a dozen strings name iPhone, Safari, Photos or the Dynamic Island | section 2.8 |
| Q11 | Design: is Material 3 in Cap colours acceptable where iOS uses Liquid Glass, and can Cap supply an adaptive icon (foreground, background and monochrome layers) and vector logo and wordmark? | The repo only has PNG logos and a 1,024 px iOS icon | apps/mobile-ios/Cap/Assets.xcassets |
| Q12 | Is a Cast button needed to stand in for AirPlay? | Cast needs Google Play services and a receiver; the plan leaves it out | [F]/Cap/CapPlayer.swift:62-72 |
| Q13 | Screen + Camera: iOS has it built but hidden for lack of an entitlement. Should Android leave it out too? | Android could do it with an overlay permission; that would be ahead of iOS | [F]/Record/ScreenRecording.swift:66; [F]/Record/CameraBubble.swift |
| Q14 | Where should Android screen recordings land? The iOS extension sends no organisation or folder; Android can send the active ones as the camera does | Parity says send nothing; correctness may say otherwise. What the server does with neither is UNCONFIRMED | [B]/SampleHandler.swift:132-169 |
| Q15 | May Android PRs extend apps/mobile-ios/Fixtures/server.py (recordings, folders, profile routes), or move it somewhere shared? | It would let both apps test the recorder without a real server, but it lives in the iOS directory | ios-tests-config.md section 2.7 |
| Q16 | CI: is a new path-filtered job on the Linux runner welcome, and how does the merge-queue gate treat it? | scripts/ci/merge_queue.py was not read | .github/workflows/ci.yml:86-87, :144-163; .github/workflows/merge-queue.yml:39-46 |
| Q17 | Contribution terms for something this large: any CLA, and who reviews Kotlin? | CONTRIBUTING.md only says "Submit a PR" (line 21); the repo is AGPLv3 (LICENSE) | CONTRIBUTING.md, LICENSE |
| Q18 | Is there a public web page for requesting account deletion? | Play's listing asks for one in addition to the in-app flow | [F]/Settings/SettingsView.swift:320-392; UNCONFIRMED on cap.so |

## 4.2 Open on the contributor's side

| # | Item | Plan |
|---|---|---|
| A1 | Install the missing toolchain pieces listed in Part 5 | When building starts; nothing is needed before then |
| A2 | A physical Android phone to test on | Needed from PR 10: emulator encoders, Picture in Picture and OEM battery rules are not representative |
| A3 | End-to-end recording tests: run the Cap web stack locally (needs Docker or OrbStack), or use a real cap.so account and delete the test Caps | Local stack. It keeps test data off production and lets the finaliser logs be read |
| A4 | When to show working code | A demo once PRs 1 to 6 and the PR 10 gate work on the fork (sign in, browse, play, and one Android recording playing on a Cap share page). Building all 17 before asking would risk the whole effort on Q1 |
| A5 | What v1 is | The 17-PR base stack, with push, usage events and https links waiting on the server |

## 4.3 Risks

| # | Risk | Likelihood and impact | Mitigation |
|---|---|---|---|
| R1 | Upstream declines, or cannot review roughly as much code as the iOS app (22,421 lines of Swift) | The biggest risk; it decides whether the work ships at all | Fork-first; ask early (A4); mirror the iOS structure so review is by comparison; keep dependencies few; small PRs with tests and screenshots |
| R2 | The server finaliser rejects Android's segments | Unknown until tried; would stall both recorders | The PR 10 gate proves it before any recorder UI exists (section 2.5) |
| R3 | Encoder differences between devices: key-frame interval only approximately honoured, profile support, bitrate control, the emulator's software codec | Likely somewhere; affects segment timing and quality | Cut on real key frames and report measured durations (the server allows up to 10 s per segment, route.ts:3630-3741); test on a physical phone; fall back from High to Main profile when needed |
| R4 | Editor preview and filmstrip are slow on remote long-GOP video | Likely; iOS notes 250-frame GOPs making exact seeks cost up to 8 s (B section 4.4) | Reuse the iOS policy: key-frame seeks while dragging, one exact seek on release; cache filmstrip frames; spike in PR 13 |
| R5 | MediaProjection rules keep tightening, vendors kill background services, and Play requires a declaration for each foreground service type | Certain to need care | One service, started after consent, with correct types; every system stop path ends in a saved recording; Play declarations written into the README in PR 17 |
| R6 | Sign-in redirect interception. The browser flow returns the API key in a cap://auth URL (route.ts:3762-3809), and on Android any app can register that scheme | Low likelihood, high impact (a long-lived key with no expiry) | Use Auth Tab where the browser supports it, which returns the result only to the calling app; raise a server-side fix with the maintainers (a verified https redirect or a one-time code exchanged for the key) |
| R7 | Users with both phones are signed out of one by the other | Certain under today's server | Q4; until then the sign-in screen can say so |
| R8 | API drift while the stack is in review. The mobile API changed in 31 commits during November (ios-tests-config.md section 4.6) and has no version header that I saw | Likely | Lenient decoding; shared fixtures; rebase the stack often; Q6 |
| R9 | Play policy items: payments wording, data safety form, account deletion link, target API deadlines, 16 KB page-size support for bundled native libraries | Certain to need doing, low technical risk | No upgrade link by default; test on the 16 KB system image; checklist in the README |
| R10 | Long uploads in the background: time limits on data-sync foreground services on recent Android, Doze, vendor task killers | Possible on big files | Resumable job state as on iOS; completion call is retryable work; evaluate user-initiated data transfer jobs on Android 14 and later |
| R11 | The work reads as generated filler | Fatal for acceptance if it happens | One commit per real step, no padding; every PR runs, has tests, screenshots and measured numbers; no narrating comments; no trailers |
| R12 | Secrets and private data leak through logs or screenshots: presigned upload URLs, API keys, real account data | Possible | Never log URLs or headers; fixture data for all PR screenshots; credentials excluded from backup |
| R13 | The fixture server cannot exercise recordings, folders, profile, report, password, organisation switch, revoke, deletion or blocks | Certain (ios-tests-config.md section 2.7) | Those flows are checked against a local Cap server; Q15 |
| R14 | Licence and distribution: the repo is AGPLv3; a Firebase dependency rules out F-Droid | Low | Firebase isolated in its own module so a build without it stays possible |
| R15 | Facts in this plan about recent Android APIs that were not checked against current documentation (Auth Tab, Live Update style, capture rules on the newest releases, Media3's fragmented muxer) | Possible | Each is marked "verify" where it is used and is checked against current documentation in the PR that depends on it |
| R16 | Camera2 without CameraX's device workarounds (2.5.1) | Possible on unusual devices | One conservative stream configuration; real-phone tests in PR 11; camera code confined to one file so CameraX Preview can replace it |

---

# Part 5. Emulator and toolchain needs

Checked on the development Mac on 30 November 2026 by reading only. Nothing was installed.

## 5.1 The machine

MacBook Pro, Apple M5 Max, 18 cores, 128 GB RAM (`hw.memsize` 137438953472), macOS 27.0.1, 1.9 TB free on the system volume, hypervisor support on (`kern.hv_support` 1), Xcode 27.2. This is far more than Android emulation needs; several emulators can run at once beside a local Cap server.

## 5.2 What is already there

| Item | State |
|---|---|
| JDK 17 | Installed: Homebrew openjdk@17 17.0.21.1 at /opt/homebrew/opt/openjdk@17. Keg-only, so `/usr/libexec/java_home` reports no runtime and `JAVA_HOME` is empty |
| JDK 27 | Installed: Homebrew openjdk 27.0.1.1 (what Homebrew's Gradle launches with) |
| Gradle | Homebrew 9.9.3, which satisfies AGP 9.5's minimum of 9.6.0. Only needed once, to generate the wrapper |
| Android SDK root | ~/Library/Android/sdk with build-tools 34.0.0 and 35.0.0, platform-tools 37.0.3, platforms android-35, and the licences folder |
| adb, sdkmanager, avdmanager | Homebrew copies on the PATH (adb 37.0.1). sdkmanager needs `--sdk_root` because there is no cmdline-tools inside the SDK root |
| ffmpeg, python3 | Installed, so the iOS fixture server runs as is |

So a correct JDK is already on disk and only needs pointing at.

## 5.3 What is missing

| Item | Needed for | Package or step (not run yet) |
|---|---|---|
| `JAVA_HOME` and `ANDROID_HOME` | Every Gradle and SDK command | Environment only, no install |
| Platform API 37.2 | compileSdk 37.2 | `platforms;android-37.2` |
| Build Tools 36.0.0 | AGP 9.5's minimum and default | `build-tools;36.0.0`, or let the plugin download it |
| Emulator | Running any AVD | `emulator` (37.3.10 listed) |
| Command-line tools in the SDK root | avdmanager and sdkmanager without the `--sdk_root` flag | `cmdline-tools;latest` |
| System image, primary | Daily testing on the target API | `system-images;android-37.0;google_apis_playstore;arm64-v8a` |
| System image, floor | Testing minSdk behaviour | `system-images;android-29;google_apis;arm64-v8a` |
| System image, 16 KB pages | Play's 16 KB check | `system-images;android-37.0;google_apis_ps16k;arm64-v8a` |
| AVDs | None exist (`~/.android/avd` is absent) | Four, below |
| Docker or OrbStack | Running the Cap web stack locally for upload and recording tests (CONTRIBUTING.md recommends OrbStack) | Not installed (A3) |
| Android Studio | Optional: Layout Inspector, profilers, the AVD camera and microphone settings UI | Not installed; the plan works from the command line without it |
| A physical Android phone | Real encoders, Picture in Picture, vendor battery behaviour, push | A2 |

Only arm64-v8a images run on Apple Silicon. All the images named above are listed as available by `sdkmanager --list`.

## 5.4 Commands, for when building starts

```sh
export JAVA_HOME=/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home
export ANDROID_HOME=$HOME/Library/Android/sdk

sdkmanager --sdk_root=$ANDROID_HOME \
  "cmdline-tools;latest" "emulator" "platform-tools" \
  "platforms;android-37.2" "build-tools;36.0.0" \
  "system-images;android-37.0;google_apis_playstore;arm64-v8a" \
  "system-images;android-29;google_apis;arm64-v8a" \
  "system-images;android-37.0;google_apis_ps16k;arm64-v8a"

avdmanager create avd -n cap_phone_37  -k "system-images;android-37.0;google_apis_playstore;arm64-v8a" -d pixel_9
avdmanager create avd -n cap_phone_29  -k "system-images;android-29;google_apis;arm64-v8a"             -d pixel_4
avdmanager create avd -n cap_tablet_37 -k "system-images;android-37.0;google_apis_playstore;arm64-v8a" -d pixel_tablet
avdmanager create avd -n cap_16k_37    -k "system-images;android-37.0;google_apis_ps16k;arm64-v8a"     -d pixel_9

$ANDROID_HOME/emulator/emulator -avd cap_phone_37 -no-snapshot -no-boot-anim
```

The device profile names (pixel_9, pixel_4, pixel_tablet) are to be checked with `avdmanager list device` once the tools are installed; a foldable profile is added the same way for PR 17. Licences are accepted with `sdkmanager --licenses`. If Android Studio is installed later it brings its own JDK and can manage the same SDK root.

## 5.5 What the emulator can and cannot prove

| Area | On the emulator | Needs a physical phone |
|---|---|---|
| UI, navigation, sign-in, library, settings, analytics | Yes, on all four AVDs | No |
| Playback, captions, fullscreen | Yes | Picture in Picture and media controls behave slightly differently per vendor |
| File upload and background transfer | Yes, including killing the app mid-upload | Vendor task killers |
| Camera recording | Yes: the AVD's front camera can be mapped to the Mac's webcam and the back camera to the virtual scene; the host microphone can be enabled in the emulator settings (macOS will ask for camera and microphone access for the emulator) | Real sensor orientation, real hardware encoder |
| Screen recording | Yes, including the consent dialog and the notification Stop. This is better than iOS, where it needs a device | Hardware encoder quality and bitrate, lock-screen stop on real builds |
| Segment acceptance by the server | Yes, against a local Cap server | Repeat once on a phone before calling PR 10 done |
| Push | Play services exist on the playstore image | Real delivery timing |
| Large screens and folding | Tablet and foldable AVDs | Optional |

Two practical points. The fixture server answers with http://localhost:<port> URLs and binds 127.0.0.1, so each session runs `adb reverse tcp:4310 tcp:4310`; the debug build allows cleartext to local hosts only, as the iOS debug build does ([C]/Info.plist:34-42). And screenshots or screen recordings for PR bodies come straight from adb (`adb exec-out screencap -p > shot.png`, `adb shell screenrecord`), so no extra tooling is needed to meet the crew rule that UI changes carry screenshots.
